use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::config::Config;
use rrouter_gateway::{app, AppState};
use rrouter_router::{Catalog, Planner};
use rrouter_store::{ApiKeyPatch, Store, UsageRecord};
use serde_json::{json, Value};
use tower::ServiceExt;
use tracing::field::{Field, Visit};
use tracing::Level;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry;

mod support;

use support::chaos::{Chaos, Fault};

const ADMIN_TOKEN: &str = "adm-test-snapshot";

fn config(access_log: bool) -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("snapshot"),
        master_key: None,
        require_api_key: true,
        request_timeout_secs: 30,
        stream_first_byte_timeout_secs: 60,
        stream_idle_timeout_secs: 120,
        max_response_bytes: 32 * 1024 * 1024,
        max_error_body_bytes: 64 * 1024,
        connect_timeout_secs: 5,
        log_filter: "rrouter=info".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: Some(ADMIN_TOKEN.into()),
        max_concurrency: 0,
        max_attempts: 2,
        retry_attempts: 0,
        retry_base_ms: 10,
        retry_max_ms: 20,
        shutdown_grace_secs: 20,
        strategy: rrouter_router::Strategy::Priority,
        cache: rrouter_gateway::config::CacheMode::Off,
        cache_ttl_secs: 300,
        cache_max_entries: 1000,
        usage_retention_days: 0,
        log_format: rrouter_gateway::config::LogFormat::Text,
        access_log,
        hedge_ms: 0,
        canary: None,
        subscription_reserve_percent: 90,
        semantic_cache: rrouter_gateway::config::CacheMode::Off,
        semantic_cache_threshold: 0.92,
        semantic_embedding_model: None,
        semantic_cache_ttl_secs: 3600,
        semantic_cache_max_entries: 1000,
        semantic_embedding_timeout_ms: 1500,
    }
}

struct H {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

fn harness(access_log: bool) -> H {
    let config = config(access_log);
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let state = Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client"),
        )),
        planner: Arc::new(Planner::new()),
        dispatcher: Arc::new(rrouter_gateway::state::dispatcher(&config)),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client"),
        config: rrouter_gateway::config::ConfigSnapshot::from(config),
        started: std::time::Instant::now(),
        oauth: rrouter_auth::OAuthFlows::new(),
        counters: Default::default(),
        envelope_drops: Default::default(),
        providers: Default::default(),
        concurrency: std::sync::RwLock::new(None),
        proxy_clients: Default::default(),
        rtk_watermarks: Default::default(),
        auth: rrouter_gateway::auth::Auth::load(&data_dir, false),
    });
    let router = app(Arc::clone(&state));
    H {
        state,
        router,
        _data_dir: data_dir,
    }
}

fn reply_body(model: &str) -> Value {
    json!({
        "id": "chatcmpl-snapshot",
        "object": "chat.completion",
        "created": 1,
        "model": model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop",
        }],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5},
    })
}

fn openai_body(model: &str) -> Value {
    json!({
        "model": model,
        "messages": [{"role": "user", "content": "hello"}],
    })
}

impl H {
    async fn key(&self) -> (String, rrouter_store::ApiKey) {
        self.state.store.create_api_key(None).await.expect("key")
    }

    async fn connect(&self, provider: &str, chaos: &Chaos, priority: i32) -> uuid::Uuid {
        let creds = Credentials {
            api_key: Some("mock-key".into()),
            base_url_override: Some(chaos.url()),
            ..Credentials::default()
        };
        let id = self
            .state
            .store
            .create_connection(provider, "api_key", creds, Some("snapshot"))
            .await
            .expect("connection")
            .id;
        self.state
            .store
            .set_connection_priority(id, priority)
            .await
            .expect("priority");
        id
    }

    async fn chat(&self, key: &str, model: &str) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::from(openai_body(model).to_string()))
            .expect("request");
        let response = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

fn models_sent(chaos: &Chaos) -> Vec<String> {
    chaos
        .requests()
        .into_iter()
        .filter_map(|seen| {
            let body: Value = serde_json::from_slice(&seen.body).ok()?;
            body.get("model")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn mock(model: &str) -> impl Future<Output = Chaos> {
    Chaos::repeating(Fault::json(200, reply_body(model)))
}

#[tokio::test]
async fn a_warm_request_serves_its_config_from_the_snapshot() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, _) = h.key().await;

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cold_loads = h.state.planner.config_loads();
    assert_eq!(cold_loads, 1, "the first request builds the snapshot once");
    let generation = h.state.store.config_generation();

    let hits_before = h.state.planner.config_hits();
    for _ in 0..3 {
        let (status, body) = h.chat(&key, "gpt-4.1").await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    assert_eq!(
        h.state.planner.config_loads(),
        cold_loads,
        "a warm request must not rebuild the config snapshot"
    );
    assert!(
        h.state.planner.config_hits() >= hits_before + 3,
        "every warm request reads the snapshot"
    );
    assert_eq!(
        h.state.store.config_generation(),
        generation,
        "nothing bumped the generation, so no store read was needed"
    );
    assert_eq!(chaos.hits(), 4);
}

#[tokio::test]
async fn a_deleted_connection_is_gone_from_the_next_request() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let first = mock("gpt-4.1").await;
    let second = mock("gpt-4.1").await;
    let dead = h.connect("openai", &first, 0).await;
    h.connect("openai", &second, 1).await;
    let (key, _) = h.key().await;

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((first.hits(), second.hits()), (1, 0));

    h.state.store.delete_connection(dead).await.expect("delete");

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (first.hits(), second.hits()),
        (1, 1),
        "the next request must see the deletion, not the cached connection"
    );
}

#[tokio::test]
async fn a_combo_retarget_is_visible_on_the_next_request() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, _) = h.key().await;

    h.state
        .store
        .upsert_combo("fast", &["openai/gpt-4.1".to_string()])
        .await
        .expect("combo");
    let (status, body) = h.chat(&key, "combo:fast").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(models_sent(&chaos), vec!["gpt-4.1".to_string()]);

    h.state
        .store
        .upsert_combo("fast", &["openai/gpt-4.1-mini".to_string()])
        .await
        .expect("combo retarget");
    let (status, body) = h.chat(&key, "combo:fast").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        models_sent(&chaos),
        vec!["gpt-4.1".to_string(), "gpt-4.1-mini".to_string()],
        "the next request must resolve the combo through its new target"
    );
}

#[tokio::test]
async fn an_alias_retarget_is_visible_on_the_next_request() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, _) = h.key().await;

    h.state
        .store
        .upsert_alias("fast-alias", "openai/gpt-4.1")
        .await
        .expect("alias");
    let (status, body) = h.chat(&key, "fast-alias").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(models_sent(&chaos), vec!["gpt-4.1".to_string()]);

    h.state
        .store
        .upsert_alias("fast-alias", "openai/gpt-4.1-mini")
        .await
        .expect("alias retarget");
    let (status, body) = h.chat(&key, "fast-alias").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        models_sent(&chaos),
        vec!["gpt-4.1".to_string(), "gpt-4.1-mini".to_string()],
        "the next request must resolve the alias through its new target"
    );
}

#[tokio::test]
async fn a_budget_is_still_enforced_from_live_spend() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, row) = h.key().await;
    h.state
        .store
        .update_api_key(
            row.id,
            &ApiKeyPatch {
                budget_tokens: Some(10),
                ..ApiKeyPatch::default()
            },
        )
        .await
        .expect("budget");

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    h.state
        .store
        .record_usage(&UsageRecord {
            ts: rrouter_gateway::now_unix(),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(row.id),
            input_tokens: 50,
            output_tokens: 0,
            status: 200,
            ..UsageRecord::default()
        })
        .await
        .expect("usage");

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "spend is read live, never from the snapshot: {body}"
    );
    assert_eq!(body["error"]["code"], json!("budget_exhausted"), "{body}");
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<(Level, String)>>>);

static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static SINK: OnceLock<Sink> = OnceLock::new();

fn capture() -> Sink {
    SINK.get_or_init(|| {
        let sink = Sink::default();
        let subscriber = registry().with(Capture(sink.clone()));
        tracing::subscriber::set_global_default(subscriber).expect("global subscriber");
        sink
    })
    .clone()
}

struct Capture(Sink);

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0
             .0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((*event.metadata().level(), fields.finish()));
    }
}

#[derive(Default)]
struct Fields {
    message: String,
    rest: Vec<String>,
}

impl Fields {
    fn finish(self) -> String {
        if self.rest.is_empty() {
            self.message
        } else if self.message.is_empty() {
            self.rest.join(" ")
        } else {
            format!("{} {}", self.message, self.rest.join(" "))
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.rest.push(format!("{}={value}", field.name()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.rest.push(format!("{}={value:?}", field.name()));
        }
    }
}

async fn attempt_levels(access_log: bool) -> Vec<Level> {
    let sink = capture();
    let h = harness(access_log);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, _) = h.key().await;

    let mark = sink
        .0
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .len();
    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(chaos.hits(), 1);
    let entries = sink
        .0
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    entries[mark..]
        .iter()
        .filter(|(_, text)| text.contains("attempt"))
        .map(|(level, _)| *level)
        .collect()
}

#[tokio::test]
async fn an_attempt_is_logged_at_info_only_with_the_access_log_on() {
    let _gate = GATE.lock().await;
    assert_eq!(
        attempt_levels(true).await,
        vec![Level::INFO],
        "access_log on: one INFO attempt line per attempt"
    );
    assert_eq!(
        attempt_levels(false).await,
        vec![Level::DEBUG],
        "access_log off: the attempt line drops to debug"
    );
}

#[tokio::test]
async fn a_non_streaming_chat_plans_once_skips_empty_quotas_and_caches_credentials() {
    let _gate = GATE.lock().await;
    let h = harness(false);
    let chaos = mock("gpt-4.1").await;
    h.connect("openai", &chaos, 0).await;
    let (key, _) = h.key().await;

    let (status, body) = h.chat(&key, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        h.state.planner.plan_calls(),
        1,
        "a non-streaming chat request must invoke plan_fitted exactly once"
    );
    assert_eq!(
        h.state.planner.quota_loads(),
        0,
        "empty account_quotas must skip quota SQLite reads"
    );
    assert_eq!(
        h.state.store.credential_cache_loads(),
        1,
        "first request loads credentials once"
    );
    let cold_loads = h.state.planner.config_loads();

    for _ in 0..3 {
        let (status, body) = h.chat(&key, "gpt-4.1").await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    assert_eq!(
        h.state.planner.plan_calls(),
        4,
        "each non-streaming chat request must invoke plan_fitted once"
    );
    assert_eq!(
        h.state.planner.config_loads(),
        cold_loads,
        "warm requests must reuse the config snapshot"
    );
    assert_eq!(
        h.state.planner.quota_loads(),
        0,
        "warm requests with no quotas must not read account_quotas"
    );
    assert_eq!(
        h.state.store.credential_cache_loads(),
        1,
        "warm requests must not reload credentials from SQLite"
    );
    assert_eq!(
        h.state.store.credential_cache_hits(),
        3,
        "warm requests must serve credentials from cache"
    );
}
