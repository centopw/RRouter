use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;

mod support;

static SWITCHES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn lock_switches() -> tokio::sync::MutexGuard<'static, ()> {
    SWITCHES.lock().await
}

#[derive(Clone)]
struct Mock {
    hits: Arc<AtomicUsize>,
    url: String,
    plan: Arc<Mutex<Vec<Reply>>>,
    seen: Arc<Mutex<Vec<Value>>>,
}

#[derive(Clone)]
enum Reply {
    Json(Value),
}

impl Mock {
    async fn start(plan: Vec<Reply>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let mock = Mock {
            hits: Arc::new(AtomicUsize::new(0)),
            url: format!("http://{addr}"),
            plan: Arc::new(Mutex::new(plan)),
            seen: Arc::new(Mutex::new(Vec::new())),
        };
        let router = Router::new()
            .route("/v1/chat/completions", post(handle))
            .with_state(mock.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        mock
    }

    fn url(&self) -> String {
        self.url.clone()
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().expect("seen").clone()
    }
}

async fn handle(State(mock): State<Mock>, req: Request<Body>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    let bytes = req.into_body().collect().await.expect("body").to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    mock.seen.lock().expect("seen").push(body);
    let reply = {
        let mut plan = mock.plan.lock().expect("plan");
        if plan.is_empty() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        plan.remove(0)
    };
    match reply {
        Reply::Json(value) => axum::Json(value).into_response(),
    }
}

fn openai_reply(content: &str) -> Reply {
    Reply::Json(json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    }))
}

struct Harness {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

fn config(admin_token: Option<&str>) -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("replay"),
        master_key: None,
        require_api_key: false,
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
        admin_token: admin_token.map(str::to_string),
        max_concurrency: 0,
        max_attempts: 2,
        retry_attempts: 0,
        retry_base_ms: 200,
        retry_max_ms: 5000,
        shutdown_grace_secs: 20,
        strategy: rrouter_router::Strategy::Priority,
        cache: rrouter_gateway::config::CacheMode::Off,
        cache_ttl_secs: 300,
        cache_max_entries: 1000,
        usage_retention_days: 0,
        log_format: rrouter_gateway::config::LogFormat::Text,
        access_log: true,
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

fn harness(admin_token: Option<&str>) -> Harness {
    let cfg = config(admin_token);
    let data_dir = support::TempDir::adopt(cfg.data_dir.clone());
    let state = Arc::new(build_state(cfg));
    let router = app(Arc::clone(&state));
    Harness {
        state,
        router,
        _data_dir: data_dir,
    }
}

fn build_state(config: Config) -> AppState {
    let concurrency = rrouter_gateway::state::concurrency_for(config.max_concurrency);
    let data_dir = config.data_dir.clone();
    AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("client"),
        )),
        planner: std::sync::Arc::new(Planner::new()),
        dispatcher: Arc::new(
            Dispatcher::new(Breaker::new())
                .with_max_attempts(config.max_attempts)
                .with_hedge((config.hedge_ms > 0).then(|| Duration::from_millis(config.hedge_ms))),
        ),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("client"),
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

impl Harness {
    async fn connect(&self, provider: &str, mock: &Mock) {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            base_url_override: Some(mock.url()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("mock"))
            .await
            .expect("connection");
    }

    async fn call(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
        let res = self.router.clone().oneshot(req).await.expect("oneshot");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn put(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, value) = self
            .call(
                Request::builder()
                    .method("PUT")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await;
        (status, value)
    }

    async fn post(&self, uri: &str, body: Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let (status, _, value) = self
            .call(builder.body(Body::from(body.to_string())).expect("request"))
            .await;
        (status, value)
    }

    async fn chat(&self, body: Value) -> (StatusCode, axum::http::HeaderMap) {
        let (status, headers, _) = self
            .call(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await;
        (status, headers)
    }

    async fn usage_for(&self, request_id: uuid::Uuid) -> rrouter_store::UsageRecord {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(row) = self
                .state
                .store
                .usage_by_request(request_id)
                .await
                .expect("usage lookup")
            {
                return row;
            }
            assert!(Instant::now() < deadline, "no usage row for {request_id}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn capture_ready_for(&self, request_id: uuid::Uuid) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let capture = self
                .state
                .store
                .capture_by_request(request_id)
                .await
                .expect("capture lookup");
            if capture.is_some_and(|capture| capture.response_body.is_some()) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "no captured request and response for {request_id}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn request_id_of(headers: &axum::http::HeaderMap) -> uuid::Uuid {
    headers
        .get("x-request-id")
        .expect("every response carries the request id")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("uuid")
}

fn chat_body() -> Value {
    json!({
        "model": "gpt-4.1",
        "messages": [
            {"role": "system", "content": "be terse"},
            {"role": "user", "content": "hello"}
        ]
    })
}

#[tokio::test]
async fn replay_swaps_the_model_and_tags_the_new_request() {
    let _guard = lock_switches().await;
    let mock = Mock::start(vec![openai_reply("original"), openai_reply("replayed")]).await;
    let h = harness(None);
    h.connect("openai", &mock).await;
    let (status, settings) = h
        .put("/api/settings", json!({"capture_bodies": true}))
        .await;
    assert_eq!(status, StatusCode::OK, "{settings}");

    let (status, headers) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK);
    let original = request_id_of(&headers);
    h.usage_for(original).await;
    h.capture_ready_for(original).await;

    let (status, body) = h
        .post(
            &format!("/api/usage/{original}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["replay_of"], original.to_string());
    assert_eq!(body["model"], "gpt-4.1-mini");
    assert_eq!(body["original_model"], "gpt-4.1");
    assert_eq!(body["status"], 200);
    assert_eq!(
        body["response"]["choices"][0]["message"]["content"],
        "replayed"
    );
    assert_eq!(
        body["original_response"]["choices"][0]["message"]["content"],
        "original"
    );
    let replay_id = body["request_id"]
        .as_str()
        .expect("new request id")
        .parse::<uuid::Uuid>()
        .expect("uuid");
    assert_ne!(replay_id, original);

    let seen = mock.seen();
    assert_eq!(seen.len(), 2, "one original plus one replay");
    assert_eq!(seen[1]["model"], "gpt-4.1-mini", "model swapped upstream");
    assert_eq!(seen[1]["messages"], seen[0]["messages"], "prompt kept");
    assert_eq!(mock.hits.load(Ordering::SeqCst), 2);

    let row = h.usage_for(replay_id).await;
    assert_eq!(
        row.tag.as_deref(),
        Some(format!("replay_of={original}").as_str())
    );
    assert_eq!(row.requested_model.as_deref(), Some("gpt-4.1-mini"));
    assert_eq!(row.status, 200);
    let (status, _) = h
        .put("/api/settings", json!({"capture_bodies": false}))
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn replay_refuses_missing_truncated_and_redacted_captures() {
    let _guard = lock_switches().await;
    let h = harness(None);

    let uncaptured = uuid::Uuid::new_v4();
    let (status, body) = h
        .post(
            &format!("/api/usage/{uncaptured}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "capture_missing");

    let (status, body) = h
        .post(
            &format!("/api/usage/requests/{uncaptured}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "alias route: {body}");
    assert_eq!(body["error"]["code"], "capture_missing");

    let (status, body) = h
        .post(
            &format!("/api/usage/{uncaptured}/replay"),
            json!({"model": "gpt-4.1-mini", "stream": true}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "stream_not_supported");

    let redacted_id = uuid::Uuid::new_v4();
    h.state
        .store
        .record_capture_request(
            redacted_id,
            1,
            None,
            r#"{"model":"gpt-4.1","messages":[{"role":"user","content":"[email]"}]}"#,
            80,
            false,
        )
        .await
        .expect("capture row");
    let (status, body) = h
        .post(
            &format!("/api/usage/{redacted_id}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "capture_redacted");

    let truncated_id = uuid::Uuid::new_v4();
    h.state
        .store
        .record_capture_request(
            truncated_id,
            1,
            None,
            r#"{"model":"gpt-4.1","messages":["#,
            70_000,
            true,
        )
        .await
        .expect("capture row");
    let (status, body) = h
        .post(
            &format!("/api/usage/{truncated_id}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "capture_truncated");

    let (status, body) = h
        .post(
            "/api/usage/not-a-uuid/replay",
            json!({"model": "gpt-4.1-mini"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = h
        .post(
            &format!("/api/usage/{uncaptured}/replay"),
            json!({"messages": []}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "model_required");
}

#[tokio::test]
async fn replay_requires_an_admin_caller() {
    let _guard = lock_switches().await;
    let h = harness(Some("adm-test"));
    let (plain, _) = h
        .state
        .store
        .create_api_key(Some("inference"))
        .await
        .expect("key");
    let id = uuid::Uuid::new_v4();
    h.state
        .store
        .record_capture_request(
            id,
            1,
            None,
            r#"{"model":"gpt-4.1","messages":[]}"#,
            37,
            false,
        )
        .await
        .expect("capture row");
    let auth = format!("Bearer {plain}");
    let (status, body) = h
        .post(
            &format!("/api/usage/{id}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "admin_required");

    let (status, body) = h
        .post(
            &format!("/api/usage/{id}/replay"),
            json!({"model": "gpt-4.1-mini"}),
            &[("authorization", "Bearer adm-test")],
        )
        .await;
    assert_ne!(status, StatusCode::FORBIDDEN, "{body}");
}
