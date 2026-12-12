use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Catalog, Planner};
use rrouter_store::{Store, UsageQuery, UsageRecord};
use serde_json::{json, Value};
use tower::ServiceExt;

use super::chaos::Chaos;
use super::TempDir;

const KEEP_BYTES: usize = 4 << 20;

pub struct Gateway {
    pub state: Arc<AppState>,
    pub router: Router,
    _data_dir: TempDir,
}

pub struct Exchange {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub body_len: usize,
    pub body_error: Option<String>,
    pub timed_out: bool,
    pub first_byte: Option<Duration>,
    pub elapsed: Duration,
}

impl Exchange {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    pub fn is_clean(&self) -> bool {
        self.body_error.is_none() && !self.timed_out
    }
}

pub fn config_with(tweak: impl FnOnce(&mut Config)) -> Config {
    let data_dir = super::temp_path("chaos");
    let dir = data_dir.display().to_string();
    let env = move |name: &str| -> Option<String> {
        match name {
            "RROUTER_DATA_DIR" => Some(dir.clone()),
            "RROUTER_REQUIRE_API_KEY" => Some("false".into()),
            "RROUTER_RETRY_BASE_MS" => Some("5".into()),
            "RROUTER_RETRY_MAX_MS" => Some("20".into()),
            "RROUTER_PORT" => Some("0".into()),
            _ => None,
        }
    };
    let mut config = Config::resolve(&env, None).expect("chaos config").config;
    tweak(&mut config);
    config
}

impl Gateway {
    pub fn new() -> Gateway {
        Gateway::with(|_| {})
    }

    pub fn with(tweak: impl FnOnce(&mut Config)) -> Gateway {
        Gateway::from_config(config_with(tweak))
    }

    pub fn from_config(config: Config) -> Gateway {
        let data_dir = TempDir::adopt(config.data_dir.clone());
        let state = Arc::new(build_state(config));
        let router = app(Arc::clone(&state));
        Gateway {
            state,
            router,
            _data_dir: data_dir,
        }
    }

    pub async fn connect(&self, provider: &str, chaos: &Chaos) -> uuid::Uuid {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            access_token: Some("test-token".into()),
            base_url_override: Some(chaos.url()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("chaos"))
            .await
            .expect("connection")
            .id
    }

    pub async fn connect_at(&self, provider: &str, chaos: &Chaos, priority: i32) -> uuid::Uuid {
        let id = self.connect(provider, chaos).await;
        self.state
            .store
            .set_connection_priority(id, priority)
            .await
            .expect("priority");
        id
    }

    pub async fn exchange(&self, path: &str, body: Value, limit: Duration) -> Exchange {
        let started = Instant::now();
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let response = match tokio::time::timeout(limit, self.router.clone().oneshot(request)).await
        {
            Ok(response) => response.expect("oneshot"),
            Err(_) => {
                return Exchange {
                    status: StatusCode::REQUEST_TIMEOUT,
                    headers: HeaderMap::new(),
                    body: Vec::new(),
                    body_len: 0,
                    body_error: None,
                    timed_out: true,
                    first_byte: None,
                    elapsed: started.elapsed(),
                }
            }
        };
        let status = response.status();
        let headers = response.headers().clone();
        let mut body = response.into_body();
        let mut kept = Vec::new();
        let mut body_len = 0;
        let mut body_error = None;
        let mut timed_out = false;
        let mut first_byte = None;
        loop {
            let left = limit.saturating_sub(started.elapsed());
            match tokio::time::timeout(left, body.frame()).await {
                Err(_) => {
                    timed_out = true;
                    break;
                }
                Ok(None) => break,
                Ok(Some(Err(e))) => {
                    body_error = Some(e.to_string());
                    break;
                }
                Ok(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        first_byte.get_or_insert_with(|| started.elapsed());
                        body_len += data.len();
                        let room = KEEP_BYTES.saturating_sub(kept.len());
                        kept.extend_from_slice(&data[..data.len().min(room)]);
                    }
                }
            }
        }
        Exchange {
            status,
            headers,
            body: kept,
            body_len,
            body_error,
            timed_out,
            first_byte,
            elapsed: started.elapsed(),
        }
    }

    pub async fn usage_rows(&self) -> Vec<UsageRecord> {
        self.state
            .store
            .recent_usage(&UsageQuery {
                limit: 10_000,
                ..UsageQuery::default()
            })
            .await
            .expect("usage")
    }

    pub async fn settled_usage(&self, expected: usize) -> Vec<UsageRecord> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let rows = self.usage_rows().await;
            if rows.len() >= expected || Instant::now() >= deadline {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn metrics(&self) -> String {
        let request = Request::builder()
            .method("GET")
            .uri("/metrics")
            .body(Body::empty())
            .expect("request");
        let response = self.router.clone().oneshot(request).await.expect("oneshot");
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        String::from_utf8_lossy(&bytes).to_string()
    }
}

fn build_state(config: Config) -> AppState {
    let concurrency = rrouter_gateway::state::concurrency_for(config.max_concurrency);
    let data_dir = config.data_dir.clone();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(config.request_timeout_secs))
        .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
        .build()
        .expect("client");
    AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(http.clone())),
        planner: std::sync::Arc::new(Planner::new()),
        dispatcher: Arc::new(rrouter_gateway::state::dispatcher(&config)),
        http,
        config: rrouter_gateway::config::ConfigSnapshot::from(config),
        started: Instant::now(),
        oauth: rrouter_auth::OAuthFlows::new(),
        counters: Default::default(),
        envelope_drops: Default::default(),
        providers: Default::default(),
        concurrency: std::sync::RwLock::new(concurrency),
        proxy_clients: Default::default(),
        rtk_watermarks: Default::default(),
        auth: rrouter_gateway::auth::Auth::load(&data_dir, false),
    }
}

pub fn openai_chat(model: &str, stream: bool) -> Value {
    json!({"model": model, "stream": stream, "messages": [{"role": "user", "content": "hello"}]})
}

pub fn anthropic_messages(model: &str, stream: bool) -> Value {
    json!({"model": model, "max_tokens": 16, "stream": stream,
        "messages": [{"role": "user", "content": "hello"}]})
}

pub fn responses(model: &str, stream: bool) -> Value {
    json!({"model": model, "stream": stream, "input": "hello"})
}

pub const CHAT_PATH: &str = "/v1/chat/completions";
pub const MESSAGES_PATH: &str = "/v1/messages";
pub const RESPONSES_PATH: &str = "/v1/responses";
