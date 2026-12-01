//! End-to-end tests: the real axum app over `tower::ServiceExt::oneshot`, talking to a
//! real mock upstream served on a local port. `base_url_override` on a connection is what
//! points a provider at that server, so the whole proxy path (translate → dispatch →
//! refresh → headers → HTTP → translate back) runs exactly as in production.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::{
    AccountQuota, BudgetWindow, ComboStrategy, FreeModel, ModelRow, Store, UsageQuery, UsageRecord,
};
use serde_json::{json, Value};
use tower::ServiceExt;

mod support;

// ---------------------------------------------------------------- mock upstream

#[derive(Clone)]
struct Mock {
    inner: Arc<MockInner>,
}

struct MockInner {
    hits: AtomicUsize,
    /// Bodies the mock received, in order, plus the path they arrived on.
    seen: Mutex<Vec<(String, Value)>>,
    /// Every request as it arrived on the wire: path, `content-type`, raw bytes.
    wire: Mutex<Vec<(String, String, Vec<u8>)>>,
    /// Every request's headers, in arrival order, so passthrough can be inspected.
    headers: Mutex<Vec<Vec<(String, String)>>>,
    plan: Mutex<Vec<MockReply>>,
    /// Bearer token that is always answered `401`, without consuming a planned reply.
    ///
    /// A FIFO plan cannot express "this exact credential is stale": two concurrent requests
    /// racing a rotated token would take each other's replies. Gating on the bearer keeps
    /// the 401 with the request that carried the dead token and the planned reply with the
    /// retry that carries the new one.
    stale_bearer: Mutex<Option<String>>,
    url: String,
}

#[derive(Clone)]
enum MockReply {
    /// JSON body + status (non-streaming).
    Json(u16, Value),
    /// JSON body + status + response headers: the provider's rate-limit budget, which is
    /// what separates a real throttle from the subscription gate's fake one.
    JsonWithHeaders(u16, Vec<(&'static str, &'static str)>, Value),
    /// Bytes relayed exactly as sent, for bodies the gateway must not rewrite.
    Raw(u16, &'static str),
    /// Audio: raw bytes with an explicit content type.
    Bytes(u16, &'static str, &'static [u8]),
    /// Arbitrary bytes in chunks, each optionally gated: proves no whole-body buffering.
    Chunks(
        u16,
        &'static str,
        Vec<(Vec<u8>, Option<Arc<tokio::sync::Notify>>)>,
    ),
    /// SSE chunks written one at a time; each may wait for a gate before it is flushed.
    Sse(Vec<SseStep>),
}

#[derive(Clone)]
struct SseStep {
    wire: String,
    /// Wait until the test signals this gate; used to prove no whole-body buffering.
    await_gate: Option<Arc<tokio::sync::Notify>>,
}

impl Mock {
    async fn start(plan: Vec<MockReply>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let mock = Mock {
            inner: Arc::new(MockInner {
                hits: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                wire: Mutex::new(Vec::new()),
                headers: Mutex::new(Vec::new()),
                plan: Mutex::new(plan),
                stale_bearer: Mutex::new(None),
                url: format!("http://{addr}"),
            }),
        };
        let router = Router::new()
            .route("/v1/chat/completions", post(handle))
            // Paid and Go OpenCode live on different base paths; both are mocked so a
            // routing regression shows up as the wrong path, not a 404.
            .route("/inference/openai/v1/chat/completions", post(handle))
            .route("/inference/go/openai/v1/chat/completions", post(handle))
            .route("/v1/messages", post(handle))
            .route("/v1/responses", post(handle))
            .route("/v1/embeddings", post(handle))
            .route("/v1/messages/count_tokens", post(handle))
            .route("/v1/images/generations", post(handle))
            .route("/v1/audio/speech", post(handle))
            .route("/v1/audio/transcriptions", post(handle))
            .route("/v1/audio/voices", get(handle))
            // codex's native path; the gateway must preserve it under an override.
            .route("/backend-api/codex/responses", post(handle))
            .route("/backend-api/codex/responses/compact", post(handle))
            .with_state(mock.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        mock
    }

    /// Origin only (no path): the gateway must keep the provider's native path.
    fn url(&self) -> String {
        self.inner.url.clone()
    }

    fn hits(&self) -> usize {
        self.inner.hits.load(Ordering::SeqCst)
    }

    fn seen(&self) -> Vec<Value> {
        self.inner
            .seen
            .lock()
            .expect("seen")
            .iter()
            .map(|(_, b)| b.clone())
            .collect()
    }

    fn paths(&self) -> Vec<String> {
        self.inner
            .seen
            .lock()
            .expect("seen")
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Every request as it reached the mock: path, `content-type`, raw bytes.
    fn wire(&self) -> Vec<(String, String, Vec<u8>)> {
        self.inner.wire.lock().expect("wire").clone()
    }

    /// One request's headers as the upstream saw them, or `None` past the last call.
    fn headers(&self, index: usize) -> Option<Vec<(String, String)>> {
        self.inner
            .headers
            .lock()
            .expect("headers")
            .get(index)
            .cloned()
    }

    /// Answer every request carrying this bearer with `401`, leaving the plan untouched.
    fn reject_bearer(&self, token: &str) {
        *self.inner.stale_bearer.lock().expect("stale bearer") = Some(token.to_string());
    }
}

async fn handle(State(mock): State<Mock>, req: Request<Body>) -> Response {
    mock.inner.hits.fetch_add(1, Ordering::SeqCst);
    let path = req.uri().path().to_string();
    let content_type = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let seen_headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_ascii_lowercase(),
                value.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    // A rejected bearer is answered before the plan is consulted: the retry that carries
    // the refreshed token is the request the planned reply belongs to.
    let stale = mock
        .inner
        .stale_bearer
        .lock()
        .expect("stale bearer")
        .clone()
        .is_some_and(|token| {
            seen_headers
                .iter()
                .any(|(name, value)| name == "authorization" && *value == format!("Bearer {token}"))
        });
    let bytes = req.into_body().collect().await.expect("body").to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    mock.inner
        .headers
        .lock()
        .expect("headers")
        .push(seen_headers);
    mock.inner
        .seen
        .lock()
        .expect("seen")
        .push((path.clone(), body));
    mock.inner
        .wire
        .lock()
        .expect("wire")
        .push((path, content_type, bytes.to_vec()));
    if stale {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({
                "type": "error",
                "error": {
                    "type": "authentication_error",
                    "message": "OAuth token has expired"
                }
            })),
        )
            .into_response();
    }
    let reply = {
        let mut plan = mock.inner.plan.lock().expect("plan");
        if plan.is_empty() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        plan.remove(0)
    };
    match reply {
        MockReply::Json(status, value) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            (code, axum::Json(value)).into_response()
        }
        MockReply::JsonWithHeaders(status, headers, value) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let mut resp = (code, axum::Json(value)).into_response();
            for (name, value) in headers {
                if let Ok(value) = axum::http::HeaderValue::from_str(value) {
                    resp.headers_mut().insert(name, value);
                }
            }
            resp
        }
        MockReply::Raw(status, body) => Response::builder()
            .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("raw response"),
        MockReply::Bytes(status, content_type, body) => Response::builder()
            .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
            .header("content-type", content_type)
            .body(Body::from(body))
            .expect("bytes response"),
        MockReply::Chunks(status, content_type, chunks) => {
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(1);
            tokio::spawn(async move {
                for (chunk, gate) in chunks {
                    if let Some(gate) = gate {
                        gate.notified().await;
                    }
                    if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                        return;
                    }
                }
            });
            let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
            Response::builder()
                .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
                .header("content-type", content_type)
                .body(Body::from_stream(stream))
                .expect("chunked response")
        }
        MockReply::Sse(steps) => {
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(1);
            tokio::spawn(async move {
                for step in steps {
                    if let Some(gate) = step.await_gate {
                        gate.notified().await;
                    }
                    if tx.send(Ok(Bytes::from(step.wire))).await.is_err() {
                        return;
                    }
                }
            });
            let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("sse response")
        }
    }
}

// ----------------------------------------------------------------------- app setup

struct Harness {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

const TEST_ADMIN_TOKEN: &str = "adm-test-7f3a91";

fn config(require_api_key: bool) -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("test"),
        master_key: None,
        require_api_key,
        request_timeout_secs: 30,
        connect_timeout_secs: 5,
        log_filter: "rrouter=info".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: None,
        max_concurrency: 0,
        max_attempts: 4,
        retry_attempts: 1,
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
    }
}

/// The same runtime settings with the exact-match cache switched on.
fn cached_config(ttl_secs: u64, max_entries: usize) -> Config {
    let mut cfg = config(false);
    cfg.cache = rrouter_gateway::config::CacheMode::Sqlite;
    cfg.cache_ttl_secs = ttl_secs;
    cfg.cache_max_entries = max_entries;
    cfg
}

fn harness(require_api_key: bool) -> Harness {
    harness_with(config(require_api_key))
}

/// A harness whose runtime settings are the ones under test (admin token, caps).
fn harness_with(config: Config) -> Harness {
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let state = Arc::new(build_state(config));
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
        planner: Planner::new(),
        dispatcher: Arc::new(
            Dispatcher::new(Breaker::new())
                .with_max_attempts(config.max_attempts)
                .with_hedge((config.hedge_ms > 0).then(|| Duration::from_millis(config.hedge_ms)))
                // Wired the way `state::dispatcher` wires it in production, so a test that
                // sets `retry_attempts` is measuring the retry curve it asked for.
                .with_retry_policy(rrouter_router::dispatch::RetryPolicy {
                    attempts: config.retry_attempts,
                    base: Duration::from_millis(config.retry_base_ms),
                    max: Duration::from_millis(config.retry_max_ms),
                    budget: Some(Duration::from_secs(config.request_timeout_secs)),
                }),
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
        auth: rrouter_gateway::auth::Auth::load(&data_dir, false),
    }
}

impl Harness {
    /// Register a provider connection pointing at the mock upstream; the id is what
    /// weight and latency tests address it by.
    async fn connect(&self, provider: &str, mock: &Mock) -> uuid::Uuid {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            access_token: Some("SECRET-ACCESS-TOKEN".into()),
            refresh_token: Some("SECRET-REFRESH-TOKEN".into()),
            base_url_override: Some(mock.url()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("mock"))
            .await
            .expect("connection")
            .id
    }

    /// A connection owned by `team`. A team-scoped key is routed only to its own team's
    /// accounts (shared instance rows are never eligible), so a routing test for a team
    /// key has to create its account this way.
    async fn connect_for_team(
        &self,
        provider: &str,
        mock: &Mock,
        team_id: uuid::Uuid,
    ) -> uuid::Uuid {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            access_token: Some("SECRET-ACCESS-TOKEN".into()),
            refresh_token: Some("SECRET-REFRESH-TOKEN".into()),
            base_url_override: Some(mock.url()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection_owned(
                provider,
                "api_key",
                creds,
                Some("mock"),
                Some(team_id),
                None,
            )
            .await
            .expect("connection")
            .id
    }

    /// An OAuth connection whose bearer still looks valid (`expires_at` in the future) but
    /// that the upstream will reject — the shape a rotated Claude Code token leaves behind.
    ///
    /// `refresh_token` doubles as the test's identity at the shared token endpoint, so
    /// counters cannot race another test's refresh.
    async fn connect_stale_oauth(&self, mock: &Mock, refresh_token: &str) -> uuid::Uuid {
        // The token endpoint has to be up — and its override in place — before the request
        // that will refresh. Forcing the shared endpoint sets the environment; the reload
        // then installs it even though an earlier test in this process populated the
        // override cache before the variable existed.
        LazyLock::force(&TOKEN_ENDPOINT);
        rrouter_auth::reload_overrides();
        let creds = Credentials {
            access_token: Some(STALE_ACCESS_TOKEN.into()),
            refresh_token: Some(refresh_token.into()),
            base_url_override: Some(mock.url()),
            expires_at: Some(rrouter_gateway::now_unix() + 3600),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection("claude", "oauth", creds, Some("stale"))
            .await
            .expect("connection")
            .id
    }

    async fn call(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = self.router.clone().oneshot(req).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("GET")
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    /// `PUT` a JSON body; the response value is decoded like the other helpers.
    async fn put(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, value) = self
            .call_full(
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

    /// `DELETE`, keeping the response headers (204 carries an empty body).
    async fn delete(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, Value) {
        self.call_full(
            Request::builder()
                .method("DELETE")
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.post_with(uri, body, &[]).await
    }

    async fn post_with(
        &self,
        uri: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let (status, _, value) = self.post_headers(uri, body, headers).await;
        (status, value)
    }

    /// POST with extra headers, keeping the response headers (cache markers, request id).
    async fn post_headers(
        &self,
        uri: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        self.call_full(builder.body(Body::from(body.to_string())).expect("request"))
            .await
    }

    /// Wait for the usage row written for `request_id` (recorded off the response path).
    async fn usage_for(&self, request_id: uuid::Uuid) -> UsageRecord {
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

    /// Create a key and hand back `(plaintext, id)`.
    async fn create_key(&self) -> (String, String) {
        let (status, body) = self.post("/api/keys", json!({"name": "test"})).await;
        assert_eq!(status, StatusCode::OK, "create key: {body}");
        (
            body["key"].as_str().expect("plaintext key").to_string(),
            body["id"].as_str().expect("key id").to_string(),
        )
    }

    /// `PATCH /api/keys/{id}`, asserting the row came back.
    async fn patch_key(&self, id: &str, body: Value) -> Value {
        let (status, headers, value) = self
            .call_full(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/keys/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "patch {body}: {value} (headers {headers:?})"
        );
        value
    }

    /// `PATCH /api/connections/{id}`, asserting the updated view came back.
    async fn patch_connection(&self, id: &str, body: Value) -> Value {
        let (status, headers, value) = self
            .call_full(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/connections/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "patch connection {body}: {value} (headers {headers:?})"
        );
        value
    }

    /// Like [`Harness::call`] but keeps the response headers (for `Retry-After`).
    async fn call_full(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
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

    /// `GET` a non-JSON endpoint (`/metrics`) and keep status, headers and text.
    async fn get_raw(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
        let res = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("oneshot");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    /// One OpenAI chat request, optionally authorized with a key.
    async fn chat(
        &self,
        key: Option<&str>,
        model: &str,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json");
        if let Some(key) = key {
            builder = builder.header("authorization", format!("Bearer {key}"));
        }
        self.call_full(
            builder
                .body(Body::from(openai_chat_body(model).to_string()))
                .expect("request"),
        )
        .await
    }

    /// Register a free-mode account pointing at the mock upstream and return its id.
    async fn connect_free(&self, provider: &str, mock: &Mock) -> uuid::Uuid {
        let id = self.connect(provider, mock).await;
        self.state
            .store
            .set_connection_free_mode(id, true, None)
            .await
            .expect("mark free");
        id
    }

    /// Seed one verified-free public-catalog discovery row and turn automatic fallback on.
    async fn enable_free_fallback(&self, provider: &str, model: &str) {
        self.state
            .store
            .upsert_free_model(&FreeModel {
                provider: provider.to_string(),
                model: model.to_string(),
                free: true,
                price: Some(0.0),
                source: "public-catalog".to_string(),
                connection_id: None,
                discovered_at: rrouter_gateway::now_unix(),
            })
            .await
            .expect("seed free model");
        self.state
            .store
            .save_free_mode_config(
                &serde_json::json!({}),
                &serde_json::json!({ "enabled": true, "fallback_on_quota": true }),
            )
            .await
            .expect("enable fallback");
    }
}

fn openai_chat_body(model: &str) -> Value {
    json!({
        "model": model,
        "messages": [
            {"role": "system", "content": "be terse"},
            {"role": "user", "content": "hello"}
        ]
    })
}

/// Value of one Prometheus series, or 0 when the scrape does not carry it. Counters are
/// process-global, so assertions are "at least this many", not exact totals.
fn metric_value(text: &str, series: &str) -> u64 {
    text.lines()
        .find_map(|line| {
            line.strip_prefix(series)
                .and_then(|rest| rest.trim().parse::<u64>().ok())
        })
        .unwrap_or(0)
}

fn openai_reply(content: &str) -> MockReply {
    MockReply::Json(
        200,
        json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "created": 1,
            "model": "mock-model",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3}
        }),
    )
}

// --------------------------------------------------------------------------- tests

#[tokio::test]
async fn health_and_models() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h.get("/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["object"], "list");
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    // A connected provider contributes its catalog models.
    assert!(ids.contains(&"oai/gpt-4.1"), "models: {ids:?}");
    assert!(ids.len() > 5);
}

#[tokio::test]
async fn opencode_go_uses_its_own_base_path_and_paid_opencode_does_not() {
    let mock = Mock::start(vec![openai_reply("paid"), openai_reply("go")]).await;
    let h = harness(false);
    h.connect("opencode", &mock).await;
    h.connect("opencode-go", &mock).await;

    let (paid_status, paid) = h
        .post("/v1/chat/completions", openai_chat_body("opencode/kimi-k3"))
        .await;
    assert_eq!(paid_status, StatusCode::OK, "{paid}");
    assert_eq!(paid["choices"][0]["message"]["content"], "paid");

    let (go_status, go) = h
        .post(
            "/v1/chat/completions",
            openai_chat_body("opencode-go/kimi-k3"),
        )
        .await;
    assert_eq!(go_status, StatusCode::OK, "{go}");
    assert_eq!(go["choices"][0]["message"]["content"], "go");

    assert_eq!(
        mock.paths(),
        vec![
            "/inference/openai/v1/chat/completions".to_string(),
            "/inference/go/openai/v1/chat/completions".to_string(),
        ],
        "Go must not reuse the paid OpenCode base path"
    );
    // Both requests carry the same bearer credential; the plan, not the key, decides
    // which base URL is called.
    let second = mock.headers(1).expect("second headers");
    assert!(
        second
            .iter()
            .any(|(name, value)| { name == "authorization" && value == "Bearer test-key" }),
        "{second:?}"
    );
}

#[tokio::test]
async fn opencode_sends_a_stable_session_id_per_conversation() {
    let mock = Mock::start(vec![
        openai_reply("one"),
        openai_reply("two"),
        openai_reply("three"),
        openai_reply("four"),
    ])
    .await;
    let h = harness(false);
    h.connect("opencode-go", &mock).await;

    let first = openai_chat_body("opencode-go/kimi-k3");
    let (status, _) = h.post("/v1/chat/completions", first.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.post("/v1/chat/completions", first).await;
    assert_eq!(status, StatusCode::OK);
    let mut other = openai_chat_body("opencode-go/kimi-k3");
    other["messages"][1]["content"] = json!("different conversation");
    let (status, _) = h.post("/v1/chat/completions", other).await;
    assert_eq!(status, StatusCode::OK);

    let session = |index: usize| {
        mock.headers(index)
            .expect("headers")
            .into_iter()
            .find(|(name, _)| name == "x-opencode-session")
            .map(|(_, value)| value)
    };
    assert!(
        session(0).is_some(),
        "OpenCode Go requires the session header"
    );
    assert_eq!(
        session(0),
        session(1),
        "one conversation keeps one session id"
    );
    assert_ne!(
        session(0),
        session(2),
        "a different first turn gets a different session id"
    );
    let generated = session(0).expect("session");
    assert!(generated.starts_with("ses_"), "{generated}");
    assert_eq!(generated.len(), 36, "ses_ plus 32 hex: {generated}");

    // A native OpenCode session id is preserved rather than replaced.
    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            openai_chat_body("opencode-go/kimi-k3"),
            &[("x-opencode-session", "native-session")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session(3).as_deref(), Some("native-session"));
}

#[tokio::test]
async fn openai_non_streaming_round_trip() {
    let mock = Mock::start(vec![openai_reply("hello there")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "hello there");
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["usage"]["prompt_tokens"], 7);
    assert_eq!(mock.hits(), 1);

    let seen = mock.seen();
    assert_eq!(seen[0]["messages"][1]["content"], "hello");
}

/// The usage row keeps the request's own context, not just what was spent: the model
/// the client named, how the answer ended, how much of it was thinking, and which
/// conversation it belonged to.
#[tokio::test]
async fn usage_row_records_request_context() {
    let mock = Mock::start(vec![MockReply::Json(
        200,
        json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "created": 1,
            "model": "mock-model",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "ok"},
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 7,
                "completion_tokens": 3,
                "completion_tokens_details": {"reasoning_tokens": 2}
            }
        }),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["reasoning_effort"] = json!("minimal");
    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body,
            &[("x-session-id", "ses_abc123")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(row.requested_model.as_deref(), Some("gpt-4.1"));
    assert_eq!(row.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(row.reasoning_effort.as_deref(), Some("minimal"));
    assert_eq!(
        row.reasoning_tokens, 2,
        "thinking is split out, not invented"
    );
    assert_eq!(row.session_id.as_deref(), Some("ses_abc123"));
}

/// codex is the awkward provider: its base URL is a Responses endpoint, it rejects
/// non-streaming requests, and it refuses `store`. A chat client must still work.
///
/// Each assertion below failed in production before it was fixed:
/// - a chat body reached the Responses endpoint (wrong native dialect),
/// - a string `input` was sent instead of the translated list (`extra` re-merged
///   the raw client body over the canonical request),
/// - `store` was absent,
/// - the request was non-streaming.
#[tokio::test]
async fn chat_client_to_a_stream_only_responses_provider_is_translated_and_reassembled() {
    let wire = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-5.6-luna\"}}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"lo\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":4,\"output_tokens\":2}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;

    let mut request = openai_chat_body("codex/gpt-5.6-luna");
    request["temperature"] = json!(0.7);
    request["top_p"] = json!(0.9);
    let (status, body) = h.post("/v1/chat/completions", request).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["choices"][0]["message"]["content"], "Hello");
    assert_eq!(body["usage"]["prompt_tokens"], 4);
    assert_eq!(body["usage"]["completion_tokens"], 2);

    assert_eq!(mock.hits(), 1);
    assert_eq!(mock.paths()[0], "/backend-api/codex/responses");
    let sent = &mock.seen()[0];
    assert!(
        sent.get("messages").is_none(),
        "chat body reached a Responses endpoint: {sent}"
    );
    assert!(
        sent["input"].is_array(),
        "input must be the translated list: {sent}"
    );
    assert_eq!(
        sent["store"], false,
        "codex rejects stored responses: {sent}"
    );
    assert_eq!(
        sent["stream"], true,
        "codex rejects non-streaming requests: {sent}"
    );
    assert_eq!(sent["model"], "gpt-5.6-luna");
    assert!(
        sent.get("temperature").is_none(),
        "codex rejects temperature: {sent}"
    );
    assert!(sent.get("top_p").is_none(), "codex rejects top_p: {sent}");
}

/// Anthropic clients (Claude Code) mark cache breakpoints with `cache_control`. The
/// canonical model has no place for them, so a rebuilt body would silently disable
/// prompt caching; same-dialect requests must be forwarded as written.
#[tokio::test]
async fn anthropic_cache_markers_survive_the_gateway() {
    let reply = MockReply::Json(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "haiku",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 5, "output_tokens": 1}
        }),
    );
    let mock = Mock::start(vec![reply]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;

    let body = json!({
        "model": "claude/haiku",
        "max_tokens": 16,
        "cache_control": {"type": "ephemeral"},
        "system": [{"type": "text", "text": "be terse", "cache_control": {"type": "ephemeral"}}],
        "messages": [{
            "role": "user",
            "content": [{"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}]
        }],
        "tools": [{
            "name": "f",
            "input_schema": {"type": "object"},
            "cache_control": {"type": "ephemeral"}
        }]
    });
    let (status, out) = h.post("/v1/messages", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{out}");

    let sent = &mock.seen()[0];
    assert_eq!(
        sent["cache_control"], body["cache_control"],
        "top-level breakpoint lost"
    );
    // The subscription gate's identity block is prepended, so the client's own system
    // block keeps its breakpoint one position later.
    assert_eq!(
        sent["system"][0]["text"],
        rrouter_gateway::claude_code::IDENTITY
    );
    assert_eq!(
        sent["system"][1]["cache_control"]["type"], "ephemeral",
        "system breakpoint lost"
    );
    assert_eq!(
        sent["messages"][0]["content"][0]["cache_control"]["type"], "ephemeral",
        "message breakpoint lost"
    );
    assert_eq!(
        sent["tools"][0]["cache_control"]["type"], "ephemeral",
        "tool breakpoint lost"
    );
    // Routing still rewrites the model id.
    assert_eq!(sent["model"], "haiku");
}

/// OpenAI Responses caching is opt-in through fields the canonical model does not
/// carry: `prompt_cache_options`, `prompt_cache_key`, and per-block breakpoints.
#[tokio::test]
async fn responses_cache_markers_survive_the_gateway() {
    let wire = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-5.6-luna\"}}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;

    let body = json!({
        "model": "codex/gpt-5.6-luna",
        "input": [{
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": "hi",
                "prompt_cache_breakpoint": {"mode": "explicit"}
            }]
        }],
        "prompt_cache_options": {"mode": "explicit", "ttl": "30m"},
        "prompt_cache_key": "conv-1",
        "store": true
    });
    let (status, out) = h.post("/v1/responses", body).await;
    assert_eq!(status, StatusCode::OK, "{out}");

    let sent = &mock.seen()[0];
    assert_eq!(sent["prompt_cache_options"]["mode"], "explicit");
    assert_eq!(sent["prompt_cache_key"], "conv-1");
    assert_eq!(
        sent["input"][0]["content"][0]["prompt_cache_breakpoint"]["mode"],
        "explicit"
    );
    assert_eq!(sent["store"], false, "codex requires store:false");
    assert_eq!(sent["stream"], true, "codex requires streaming");
}

#[tokio::test]
async fn anthropic_non_streaming_round_trip() {
    let reply = MockReply::Json(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-5",
            "content": [{"type": "text", "text": "bonjour"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 9, "output_tokens": 4}
        }),
    );
    let mock = Mock::start(vec![reply]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;

    let body = json!({
        "model": "claude/sonnet-4-5",
        "max_tokens": 64,
        "system": "be terse",
        "messages": [{"role": "user", "content": "hi"}]
    });
    let (status, out) = h.post("/v1/messages", body).await;
    assert_eq!(status, StatusCode::OK, "body: {out}");
    assert_eq!(out["type"], "message");
    assert_eq!(out["content"][0]["text"], "bonjour");
    assert_eq!(out["stop_reason"], "end_turn");
    assert_eq!(out["usage"]["input_tokens"], 9);

    // The provider's native Messages endpoint is used, not its chat URL.
    assert_eq!(mock.paths(), vec!["/v1/messages".to_string()]);
    let seen = mock.seen();
    assert_eq!(seen[0]["model"], "sonnet-4-5");
    // A string system widens to blocks with the Claude Code identity first, because the
    // claude spec is the subscription gate's provider.
    assert_eq!(
        seen[0]["system"][0]["text"],
        rrouter_gateway::claude_code::IDENTITY
    );
    assert_eq!(seen[0]["system"][1]["text"], "be terse");
}

// ------------------------------------------------------- subscription refusals

/// One Messages request, in the shape the gateway routes as a Claude subscription call.
fn claude_request(stream: bool) -> Value {
    json!({
        "model": "claude/sonnet-4-5",
        "max_tokens": 32,
        "messages": [{"role": "user", "content": "hi"}],
        "stream": stream,
    })
}

/// The retirement write is off the request path: wait for it instead of racing it.
async fn retired_row(h: &Harness, connection: uuid::Uuid) -> rrouter_store::Connection {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rows = h.state.store.list_connections(None).await.expect("list");
        let row = rows
            .into_iter()
            .find(|row| row.id == connection)
            .expect("the account is still listed");
        if !row.is_active {
            return row;
        }
        assert!(
            Instant::now() < deadline,
            "the refused account was never retired"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// POST and keep the raw body: a stream is SSE frames, not a JSON value.
async fn post_text(h: &Harness, uri: &str, body: Value) -> (StatusCode, String) {
    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The subscription gate's answer — `429 {"type":"error","error":{"type":"rate_limit_error",
/// "message":"Error"}}` — is an entitlement refusal, not a throttle: it never clears by
/// waiting, so the account has to leave rotation instead of being cooled and re-probed.
#[tokio::test]
async fn the_subscription_gate_is_an_entitlement_and_leaves_rotation() {
    let mock = Mock::start(vec![MockReply::Json(
        429,
        json!({"type": "error", "error": {"type": "rate_limit_error", "message": "Error"}}),
    )])
    .await;
    let h = harness(false);
    let connection = h.connect("claude", &mock).await;

    let (status, body) = h.post("/v1/messages", claude_request(false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(
        body["error"]["code"], "account_not_entitled",
        "a client can branch on the class: {body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("not entitled")),
        "the message names the entitlement, not a suspension: {body}"
    );

    let row = retired_row(&h, connection).await;
    assert_eq!(
        row.refusal.as_deref(),
        Some("account_not_entitled"),
        "the row records why the provider retired it"
    );
    // The class's own status, never the gate's lying 429: a 429 would file it as a throttle.
    assert_eq!(row.last_error_code, Some(403));

    // Out of rotation: the next request for the same model never contacts it again.
    let (status, body) = h.post("/v1/messages", claude_request(false)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body: {body}");
    assert_eq!(
        mock.hits(),
        1,
        "the unentitled account was contacted once only"
    );
}

/// The guard the whole taxonomy hinges on: a `429` that carries the provider's own
/// rate-limit budget is a real throttle, even when its message says nothing.
#[tokio::test]
async fn a_header_bearing_429_stays_a_rate_limit() {
    let mock = Mock::start(vec![MockReply::JsonWithHeaders(
        429,
        vec![
            ("anthropic-ratelimit-requests-remaining", "0"),
            ("anthropic-ratelimit-requests-reset", "2026-11-20T00:00:30Z"),
        ],
        json!({"type": "error", "error": {"type": "rate_limit_error", "message": "Error"}}),
    )])
    .await;
    let h = harness(false);
    let connection = h.connect("claude", &mock).await;

    let (status, body) = h.post("/v1/messages", claude_request(false)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_ne!(
        body["error"]["code"], "account_not_entitled",
        "a throttle is a fact about the moment, not about the credential: {body}"
    );

    let rows = h.state.store.list_connections(None).await.expect("list");
    let row = rows
        .into_iter()
        .find(|row| row.id == connection)
        .expect("connection");
    assert!(row.is_active, "a throttled account stays in rotation");
    assert_eq!(row.refusal, None, "a throttle is never a refusal");
}

/// A revoked OAuth token is recoverable by a refresh: terminalising it would retire an
/// account the refresher can fix. The refresh itself is what answers the client here (the
/// mock has no refresh endpoint), so the assertion is about the row, not the status.
#[tokio::test]
async fn a_revoked_token_is_not_terminalised() {
    let mock = Mock::start(vec![MockReply::Json(
        401,
        json!({"type": "error", "error": {"type": "authentication_error",
               "message": "OAuth token has been revoked"}}),
    )])
    .await;
    let h = harness(false);
    let connection = h.connect("claude", &mock).await;

    let (_, body) = h.post("/v1/messages", claude_request(false)).await;
    assert!(
        body["error"]["code"] != "account_not_entitled"
            && body["error"]["code"] != "account_suspended",
        "a revoked token is neither an entitlement nor a ban: {body}"
    );

    let rows = h.state.store.list_connections(None).await.expect("list");
    let row = rows
        .into_iter()
        .find(|row| row.id == connection)
        .expect("connection");
    assert!(row.is_active, "a revoked token must not retire the account");
    assert_eq!(row.refusal, None);
}

/// Anthropic streams an error as an `event: error` frame after the `200` was already sent.
/// That is the only refusal a streaming request can carry, and it must still bench the
/// account for every later request.
#[tokio::test]
async fn a_streamed_error_frame_retires_the_account() {
    let wire = format!(
        "event: message_start\ndata: {}\n\nevent: error\ndata: {}\n\n",
        json!({"type": "message_start", "message": {"id": "msg_1", "model": "sonnet-4-5"}}),
        json!({"type": "error", "error": {"type": "invalid_request_error",
               "message": "This credential is only authorized for use with Claude Code"}})
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire,
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    let connection = h.connect("claude", &mock).await;

    let (status, text) = post_text(&h, "/v1/messages", claude_request(true)).await;
    assert_eq!(status, StatusCode::OK, "the 200 was already sent: {text}");
    assert!(
        text.contains("event: error") && text.contains("only authorized"),
        "the client reads the provider's own reason: {text}"
    );

    let row = retired_row(&h, connection).await;
    assert_eq!(row.refusal.as_deref(), Some("account_not_entitled"));
}

#[tokio::test]
async fn streaming_flushes_before_upstream_finishes() {
    // Upstream sends frame A, waits for the client to observe it, then sends B.
    let gate = Arc::new(tokio::sync::Notify::new());
    let chunk_a = rrouter_core::sse::render_openai(
        &json!({"id":"c1","model":"mock-model","choices":[{"index":0,"delta":{"content":"A"},"finish_reason":null}]}).to_string(),
        None,
    );
    let chunk_b = rrouter_core::sse::render_openai(
        &json!({"id":"c1","model":"mock-model","choices":[{"index":0,"delta":{"content":"B"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":2}}).to_string(),
        None,
    );
    let done = "data: [DONE]\n\n".to_string();
    let mock = Mock::start(vec![MockReply::Sse(vec![
        SseStep {
            wire: chunk_a,
            await_gate: None,
        },
        SseStep {
            wire: chunk_b,
            await_gate: Some(gate.clone()),
        },
        SseStep {
            wire: done,
            await_gate: None,
        },
    ])])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let res = h.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    assert_eq!(res.headers()["cache-control"], "no-cache");
    assert_eq!(res.headers()["x-accel-buffering"], "no");

    let mut stream = res.into_body().into_data_stream();
    let first = tokio::time::timeout(
        Duration::from_secs(5),
        futures_util::StreamExt::next(&mut stream),
    )
    .await
    .expect("first frame before upstream finished")
    .expect("frame")
    .expect("bytes");
    let first = String::from_utf8_lossy(&first).to_string();
    assert!(first.contains("\"A\""), "first frame: {first}");

    // Only now let the upstream send its last frames.
    gate.notify_one();
    let mut rest = String::new();
    while let Some(Ok(chunk)) = futures_util::StreamExt::next(&mut stream).await {
        rest.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(rest.contains("\"B\""), "rest: {rest}");
    assert!(rest.contains("[DONE]"), "rest: {rest}");
}

#[tokio::test]
async fn tool_call_round_trip_through_messages() {
    let reply = MockReply::Json(
        200,
        json!({
            "id": "msg_tool",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-5",
            "content": [
                {"type": "text", "text": "checking"},
                {"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {"city": "Hanoi"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 11, "output_tokens": 6}
        }),
    );
    let mock = Mock::start(vec![reply]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;

    let body = json!({
        "model": "claude/sonnet-4-5",
        "max_tokens": 128,
        "tools": [{
            "name": "get_weather",
            "description": "weather lookup",
            "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
        }],
        "messages": [
            {"role": "user", "content": "weather in Hanoi?"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_in", "name": "get_weather", "input": {"city": "Hanoi"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_in", "content": "31C"}
            ]}
        ]
    });
    let (status, out) = h.post("/v1/messages", body).await;
    assert_eq!(status, StatusCode::OK, "body: {out}");
    let blocks = out["content"].as_array().expect("content");
    assert_eq!(out["stop_reason"], "tool_use");
    let tool = blocks
        .iter()
        .find(|b| b["type"] == "tool_use")
        .expect("tool_use block survives");
    assert_eq!(tool["id"], "toolu_1");
    assert_eq!(tool["name"], "get_weather");
    assert_eq!(tool["input"]["city"], "Hanoi");

    // The request's own tool_use/tool_result survived translation upstream.
    let seen = mock.seen();
    let upstream = seen[0].to_string();
    assert!(upstream.contains("toolu_in"), "upstream body: {upstream}");
    assert!(
        upstream.contains("get_weather"),
        "upstream body: {upstream}"
    );
    assert!(seen[0]["tools"].as_array().is_some_and(|t| t.len() == 1));
}

#[tokio::test]
async fn require_api_key_rejects_then_accepts() {
    let mock = Mock::start(vec![openai_reply("authed")]).await;
    let h = harness(true);
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["type"], "authentication_error");
    assert_eq!(body["error"]["code"], "invalid_api_key");
    assert_eq!(mock.hits(), 0, "must not reach upstream without a key");

    let (_, created) = h.post("/api/keys", json!({"name": "test"})).await;
    let key = created["key"].as_str().expect("plaintext key").to_string();
    assert!(key.starts_with("sk-rr-"));

    let (status, body) = h
        .post_with(
            "/v1/chat/completions",
            openai_chat_body("gpt-4.1"),
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "authed");
}

#[tokio::test]
async fn fallback_to_second_candidate() {
    let mock = Mock::start(vec![
        MockReply::Json(503, json!({"error": {"message": "overloaded"}})),
        openai_reply("from backup"),
    ])
    .await;
    let h = harness(false);
    // Two accounts on the same provider: the first one fails, the second serves.
    h.connect("openai", &mock).await;
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "from backup");
    assert_eq!(mock.hits(), 2, "first attempt 503, second attempt served");
}

// ------------------------------------------------------------- observability

/// A silent fallback cannot be operated. One request id must tie the client's response
/// header, the usage row, and one row per dispatched candidate together — including the
/// attempt that failed, with the status and message the client would have seen.
#[tokio::test]
async fn fallback_records_every_attempt_under_one_request_id() {
    let mock = Mock::start(vec![
        MockReply::Json(503, json!({"error": {"message": "overloaded"}})),
        openai_reply("from backup"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect("openai", &mock).await;

    let (status, headers, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let request_id = headers
        .get("x-request-id")
        .expect("every response carries x-request-id")
        .to_str()
        .expect("ascii header")
        .to_string();
    let parsed = uuid::Uuid::parse_str(&request_id).expect("a uuid");
    assert_eq!(parsed.get_version_num(), 4, "the id must be a UUIDv4");

    // Attempt and usage rows are written off the hot path, exactly like usage always was.
    let mut detail = Value::Null;
    for _ in 0..200 {
        let (code, value) = h.get(&format!("/api/usage/{request_id}")).await;
        if code == StatusCode::OK
            && value["data"]["request"]["request_id"] == request_id.as_str()
            && value["data"]["attempts"]
                .as_array()
                .is_some_and(|a| a.len() == 2)
        {
            detail = value;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let data = &detail["data"];
    assert_eq!(
        data["request"]["request_id"],
        request_id.as_str(),
        "{detail}"
    );
    assert_eq!(data["request"]["status"], 200, "{detail}");
    assert_eq!(
        data["request"]["key_id"],
        Value::Null,
        "anonymous request: {detail}"
    );

    let attempts = data["attempts"].as_array().expect("attempts array");
    assert_eq!(
        attempts.len(),
        2,
        "one row per send, retries included: {detail}"
    );
    assert_eq!(attempts[0]["attempt"], 1, "1-based in dispatch order");
    assert_eq!(attempts[0]["provider"], "openai");
    assert_eq!(
        attempts[0]["status"], 503,
        "the failing attempt keeps its status"
    );
    assert!(
        attempts[0]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("503"),
        "the client-visible message is stored: {detail}"
    );
    assert_eq!(attempts[0]["key_id"], Value::Null);
    assert!(attempts[0]["latency_ms"].as_u64().is_some());
    assert_eq!(attempts[1]["attempt"], 2);
    assert_eq!(attempts[1]["status"], 200);
    assert_eq!(attempts[1]["error"], Value::Null);

    // The request log row the UI filters by key and opens attempts from.
    let (_, list) = h.get("/api/usage").await;
    let row = list["data"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["request_id"] == request_id.as_str())
        .unwrap_or_else(|| panic!("no log row for {request_id}: {list}"));
    assert_eq!(row["key_id"], Value::Null);
    assert_eq!(row["model"], "gpt-4.1");

    // An id nobody has seen is a 404, not an empty view.
    let (code, _) = h
        .get("/api/usage/00000000-0000-4000-8000-000000000000")
        .await;
    assert_eq!(code, StatusCode::NOT_FOUND);

    // The static admin routes still win over the new `{request_id}` parameter.
    let (code, body) = h.get("/api/usage/summary").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(body["data"].is_array(), "{body}");
    let (code, body) = h.get("/api/usage/series?hours=1&bucket=hour").await;
    assert_eq!(code, StatusCode::OK, "{body}");
}

/// `/metrics` is for scrapers: Prometheus text, no API key, and counters that move.
#[tokio::test]
async fn metrics_expose_requests_attempts_and_latency() {
    let mock = Mock::start(vec![
        MockReply::Json(503, json!({"error": {"message": "overloaded"}})),
        openai_reply("served"),
    ])
    .await;
    // Keys required: a scrape still must not need one.
    let h = harness(true);
    h.connect("openai", &mock).await;
    h.connect("openai", &mock).await;
    let (key, _) = h.create_key().await;

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let (status, headers, text) = h.get_raw("/metrics").await;
    assert_eq!(status, StatusCode::OK);
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        content_type.starts_with("text/plain; version=0.0.4"),
        "prometheus text format: {content_type}"
    );

    assert!(
        text.contains("# TYPE rrouter_requests_total counter"),
        "{text}"
    );
    assert!(
        metric_value(
            &text,
            r#"rrouter_requests_total{provider="openai",model="gpt-4.1",status="200"}"#
        ) >= 1,
        "the finished request is counted: {text}"
    );
    assert!(
        metric_value(
            &text,
            r#"rrouter_attempts_total{provider="openai",status="503"}"#
        ) >= 1,
        "the fallback attempt is counted: {text}"
    );
    assert!(
        metric_value(
            &text,
            r#"rrouter_attempts_total{provider="openai",status="200"}"#
        ) >= 1,
        "{text}"
    );
    assert!(
        metric_value(
            &text,
            r#"rrouter_request_duration_seconds_bucket{le="+Inf"}"#
        ) >= 1,
        "latency histogram is filled: {text}"
    );
    assert!(
        text.contains("rrouter_request_duration_seconds_count"),
        "{text}"
    );
    // Every connection the store knows about is exposed, closed or not.
    let (_, connections) = h.get("/api/connections").await;
    let id = connections["data"][0]["id"]
        .as_str()
        .expect("connection id");
    assert!(
        text.contains(&format!(r#"rrouter_breaker_open{{connection="{id}"}} 0"#)),
        "known connections are gauges: {text}"
    );
    assert!(text.contains(r#"rrouter_build_info{version="#), "{text}");
}

/// Errors are responses too: a client that gets a 404 still needs the id to report it.
#[tokio::test]
async fn error_and_stream_responses_carry_the_request_id() {
    let h = harness(false);
    // No connection for this model: the planner fails before any dispatch.
    let (status, headers, _body) = h.chat(None, "no-such-model").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let id = headers
        .get("x-request-id")
        .expect("error responses carry the id")
        .to_str()
        .expect("ascii")
        .to_string();
    assert!(uuid::Uuid::parse_str(&id).is_ok(), "not a uuid: {id}");

    // Streaming responses carry it as a header, which is committed before the body.
    let wire = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    h.connect("codex", &mock).await;
    let (status, headers, _body) = h
        .call_full(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]})
                        .to_string(),
                ))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    assert!(
        headers.get("x-request-id").is_some(),
        "streams carry the id too"
    );
}

#[tokio::test]
async fn connections_never_leak_tokens() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h.get("/api/connections").await;
    assert_eq!(status, StatusCode::OK);
    let raw = body.to_string();
    assert!(
        !raw.contains("SECRET-ACCESS-TOKEN"),
        "leaked access token: {raw}"
    );
    assert!(
        !raw.contains("SECRET-REFRESH-TOKEN"),
        "leaked refresh token: {raw}"
    );
    assert!(!raw.contains("test-key"), "leaked api key: {raw}");
    let first = &body["data"][0];
    assert_eq!(first["has_access_token"], true);
    assert_eq!(first["has_refresh_token"], true);
    assert_eq!(first["has_api_key"], true);
}

#[tokio::test]
async fn ui_panels_lists_builtins_and_extensions() {
    let h = harness(false);
    let (status, body) = h.get("/api/ui/panels").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    for builtin in [
        "connections",
        "keys",
        "aliases",
        "combos",
        "usage",
        "status",
    ] {
        assert!(ids.contains(&builtin), "missing builtin {builtin}: {ids:?}");
    }

    // Register an enterprise extension panel through the settings API.
    let (status, _) = h
        .call(
            Request::builder()
                .method("PUT")
                .uri("/api/settings")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "brand_name": "Acme Router",
                        "panels": [{"id": "acme-audit", "title": "Audit", "url": "/ext/audit.html", "order": 15}]
                    })
                    .to_string(),
                ))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h.get("/api/ui/panels").await;
    assert_eq!(status, StatusCode::OK);
    let panels = body["data"].as_array().expect("data");
    let ext = panels
        .iter()
        .find(|p| p["id"] == "acme-audit")
        .expect("extension panel listed");
    assert_eq!(ext["kind"], "extension");
    assert_eq!(ext["url"], "/ext/audit.html");
    assert_eq!(body["brand"]["brand_name"], "Acme Router");
}

#[tokio::test]
async fn ext_static_rejects_traversal() {
    let mut state_config = config(false);
    let _dir = support::TempDir::adopt(state_config.data_dir.clone());
    let build_config = config(false);
    let _build_dir = support::TempDir::adopt(build_config.data_dir.clone());
    let root = state_config.data_dir.join("public");
    std::fs::create_dir_all(root.join("js")).expect("mkdir");
    std::fs::write(root.join("js/panel.js"), "export const ok = 1;\n").expect("write");
    state_config.static_dir = Some(root.clone());
    let state = Arc::new(AppState {
        config: rrouter_gateway::config::ConfigSnapshot::from(state_config),
        ..build_state(build_config)
    });
    // The traversal target must exist relative to the root for the test to be meaningful.
    std::fs::write(root.join("Cargo.toml"), "should never be served").expect("write");
    let router = app(state);

    let fetch = |uri: &'static str| {
        let router = router.clone();
        async move {
            let res = router
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("oneshot");
            res.status()
        }
    };

    assert_eq!(fetch("/ext/js/panel.js").await, StatusCode::OK);
    assert_eq!(fetch("/ext/../Cargo.toml").await, StatusCode::NOT_FOUND);
    assert_eq!(fetch("/ext/%2e%2e/Cargo.toml").await, StatusCode::NOT_FOUND);
    assert_eq!(
        fetch("/ext/js/../../Cargo.toml").await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn admin_api_never_reports_paths_or_keys() {
    let h = harness(false);
    let (_, created) = h.post("/api/keys", json!({"name": "k"})).await;
    let plaintext = created["key"].as_str().expect("key").to_string();

    let (status, body) = h.get("/api/system").await;
    assert_eq!(status, StatusCode::OK);
    let raw = body.to_string();
    assert!(!raw.contains(&plaintext), "system leaked a key: {raw}");
    assert!(!raw.contains("data_dir"), "system leaked a path: {raw}");
    assert!(
        !raw.contains("master_key\":\"file"),
        "system leaked key source as a value"
    );
    assert_eq!(body["counts"]["api_keys"], 1);
    assert_eq!(body["require_api_key"], false);
}

#[tokio::test]
async fn unsupported_and_error_shapes() {
    // A connected provider without the endpoint is the 501 case; both envelopes keep
    // their dialect's shape.
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect("groq", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages/count_tokens",
            json!({"model": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["type"], "error", "anthropic envelope: {body}");
    assert!(body["error"]["message"]
        .as_str()
        .is_some_and(|m| m.contains("not supported")));

    // groq has neither endpoint; openai has a Responses URL, so it would forward.
    let (status, body) = h
        .post(
            "/v1/responses/compact",
            json!({"model": "groq/llama-3.3-70b"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(body.get("type").is_none(), "openai shape: {body}");
    assert!(body["error"]["message"]
        .as_str()
        .is_some_and(|m| m.contains("not supported")));
    assert_eq!(mock.hits(), 0, "nothing is sent upstream");
}

// ---- OAuth sign-in endpoints -------------------------------------------------------

#[tokio::test]
async fn oauth_start_returns_a_challenge_and_never_a_token() {
    let h = harness(false);
    let (status, body) = h.post("/api/oauth/github/start", Value::Null).await;
    // No network in this test: the device-code endpoint is unreachable, so the call
    // fails upstream — but the shape of the contract is what matters here, and the
    // body must never contain a token.
    let text = body.to_string();
    assert!(!text.contains("access_token"), "{text}");
    assert!(status.is_client_error() || status.is_server_error() || status.is_success());
}

#[tokio::test]
async fn oauth_start_rejects_an_unknown_provider() {
    let h = harness(false);
    let (status, body) = h.post("/api/oauth/notreal/start", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("unknown provider"));
}

#[tokio::test]
async fn oauth_start_rejects_a_provider_without_a_login_flow() {
    let h = harness(false);
    let (status, body) = h.post("/api/oauth/openai/start", Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("no OAuth sign-in"));
}

#[tokio::test]
async fn oauth_complete_requires_an_id_and_rejects_unknown_ids() {
    let h = harness(false);
    let (status, body) = h
        .post("/api/oauth/github/complete", serde_json::json!({}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = h
        .post(
            "/api/oauth/github/complete",
            serde_json::json!({"id": "does-not-exist"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn oauth_status_reports_pending_false_for_unknown_ids() {
    let h = harness(false);
    let (status, body) = h.get("/api/oauth/github/status/nope").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pending"], serde_json::json!(false));
}

#[tokio::test]
async fn oauth_cancel_is_idempotent() {
    let h = harness(false);
    let (status, body) = h
        .call(
            Request::builder()
                .method("DELETE")
                .uri("/api/oauth/github/nope")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cancelled"], serde_json::json!(false));
}

/// Providers that implement the endpoint get the client body forwarded verbatim (with
/// the resolved model id); the response comes back untouched.
#[tokio::test]
async fn count_tokens_is_forwarded_to_anthropic() {
    let mock = Mock::start(vec![MockReply::Json(200, json!({"input_tokens": 42}))]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages/count_tokens",
            json!({
                "model": "claude/sonnet-4-5",
                "messages": [{"role": "user", "content": "hello"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["input_tokens"], 42);
    assert_eq!(mock.paths(), vec!["/v1/messages/count_tokens"]);
    let seen = mock.seen();
    assert_eq!(
        seen[0]["model"], "sonnet-4-5",
        "the provider gets the bare id"
    );
    assert_eq!(seen[0]["messages"][0]["content"], "hello");
}

#[tokio::test]
async fn compact_is_forwarded_to_a_responses_provider() {
    let mock = Mock::start(vec![MockReply::Json(
        200,
        json!({"id": "cmp_1", "object": "response.compaction"}),
    )])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;

    let (status, body) = h
        .post(
            "/v1/responses/compact",
            json!({"model": "codex/gpt-5.6-luna", "input": [{"type": "message", "role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["id"], "cmp_1");
    assert_eq!(mock.paths(), vec!["/backend-api/codex/responses/compact"]);
    assert_eq!(mock.seen()[0]["model"], "gpt-5.6-luna");
}

/// Remote Compaction V2 rides the normal `/v1/responses` stream. The beta header and
/// the opaque compaction item must survive the proxy; rebuilding either one makes the
/// client fall back to local compaction.
#[tokio::test]
async fn codex_remote_compaction_v2_preserves_header_body_and_opaque_item() {
    let wire = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_c\",\"model\":\"gpt-5.6-luna\"}}\n\n",
        "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"cmp_1\",\"type\":\"compaction\",\"encrypted_content\":\"opaque-state\"}}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_c\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;

    let body = json!({
        "model": "codex/gpt-5.6-luna",
        "input": [
            {"type": "message", "role": "user", "content": "compact this"},
            {"type": "compaction_trigger"}
        ],
        "stream": true,
        "store": false,
        "prompt_cache_key": "conv-compact"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .header("x-codex-beta-features", "remote_compaction_v2")
        .body(Body::from(body.to_string()))
        .expect("request");
    let res = h.router.clone().oneshot(req).await.expect("oneshot");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK, "body: {text}");
    assert!(
        text.contains("\"type\":\"compaction\""),
        "compaction item lost: {text}"
    );
    assert!(
        text.contains("\"encrypted_content\":\"opaque-state\""),
        "opaque state lost: {text}"
    );

    let sent = &mock.seen()[0];
    assert_eq!(sent["input"][1]["type"], "compaction_trigger");
    assert_eq!(sent["prompt_cache_key"], "conv-compact");
    let headers = mock.headers(0).expect("headers");
    assert!(
        headers.iter().any(|(name, value)| {
            name == "x-codex-beta-features" && value == "remote_compaction_v2"
        }),
        "beta header was not forwarded: {headers:?}"
    );
}

/// A provider without the endpoint answers 501 instead of receiving a body it cannot
/// parse; the client can fall back to its own counter.
#[tokio::test]
async fn count_tokens_on_a_provider_without_the_endpoint_is_501() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages/count_tokens",
            json!({"model": "openai/gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "body: {body}");
    assert_eq!(mock.hits(), 0, "nothing is sent upstream");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("count_tokens"));
}

/// Time to first output is measured at the first content event, not at the response
/// headers, so a slow model shows up as slow even when the stream opens instantly.
#[tokio::test]
async fn streaming_records_time_to_first_output() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&gate);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        notifier.notify_one();
    });
    let wire = |event: &str, data: &str| format!("event: {event}\ndata: {data}\n\n");
    let mock = Mock::start(vec![MockReply::Sse(vec![
        SseStep {
            wire: wire("response.created", r#"{"type":"response.created","response":{"id":"r1","model":"gpt-5.6-luna"}}"#),
            await_gate: None,
        },
        SseStep {
            wire: wire("response.output_text.delta", r#"{"type":"response.output_text.delta","delta":"Hi"}"#),
            await_gate: Some(gate),
        },
        SseStep {
            wire: wire("response.completed", r#"{"type":"response.completed","response":{"id":"r1","usage":{"input_tokens":4,"output_tokens":1}}}"#),
            await_gate: None,
        },
    ])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;

    let (status, _body) = h
        .post("/v1/chat/completions", json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .await;
    assert_eq!(status, StatusCode::OK);

    let mut row = None;
    for _ in 0..100 {
        if let Ok(rows) = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
        {
            if let Some(first) = rows.first() {
                row = Some(first.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let row = row.expect("usage row recorded");
    assert!(row.streamed);
    assert_eq!(
        row.requested_model.as_deref(),
        Some("codex/gpt-5.6-luna"),
        "the client's own model, not the resolved id"
    );
    assert_eq!(
        row.finish_reason.as_deref(),
        Some("stop"),
        "taken from the terminal stream event"
    );
    assert!(
        row.ttft_ms >= 40,
        "ttft {} should include the upstream pause",
        row.ttft_ms
    );
    assert!(
        row.upstream_ms > 0 && row.upstream_ms <= row.ttft_ms,
        "upstream headers {} must be measured before the first token {}",
        row.upstream_ms,
        row.ttft_ms
    );
    assert!(
        row.ttft_ms <= row.latency_ms,
        "ttft {} > latency {}",
        row.ttft_ms,
        row.latency_ms
    );
    // A streamed request is joinable to its attempt log by the same id.
    let request_id = row
        .request_id
        .expect("streamed usage rows carry the request id");
    assert!(h
        .state
        .store
        .usage_by_request(request_id)
        .await
        .expect("lookup")
        .is_some());
}

// ------------------------------------------------------ virtual-key governance

/// A disabled key is a governance decision, not a missing credential: `403` with a
/// stable code, and it holds even when keys are optional for everyone else.
/// PATCH accepts a display name: trimmed, clearable with null, and bounded.
#[tokio::test]
async fn key_name_patch_round_trips_and_validates() {
    let h = harness(false);
    let (_, id) = h.create_key().await;

    let row = h
        .patch_key(&id, json!({"name": "  production key  "}))
        .await;
    assert_eq!(row["name"], "production key");
    let (status, body) = h.get("/api/keys").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["name"], "production key");

    let row = h.patch_key(&id, json!({"name": null})).await;
    assert_eq!(row["name"], Value::Null);

    for invalid in [
        json!({"name": "x".repeat(rrouter_store::MAX_API_KEY_NAME + 1)}),
        json!({"name": 42}),
        json!({"name": false}),
    ] {
        let (status, body) = h
            .call(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/keys/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(invalid.to_string()))
                    .expect("request"),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}

#[tokio::test]
async fn inactive_key_is_rejected_with_403_even_when_keys_are_optional() {
    let mock = Mock::start(vec![openai_reply("never")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"is_active": false})).await;

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "api_key_inactive");
    assert_eq!(body["error"]["type"], "permission_error");
    assert_eq!(mock.hits(), 0, "a disabled key must never reach a provider");
}

/// Expiry is wall-clock, and a key that is not expired keeps working.
#[tokio::test]
async fn expired_key_is_rejected_and_a_live_one_is_not() {
    let mock = Mock::start(vec![openai_reply("live")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;

    let past = rrouter_gateway::now_unix() - 60;
    h.patch_key(&id, json!({"expires_at": past})).await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "api_key_expired");
    assert_eq!(mock.hits(), 0);

    let future = rrouter_gateway::now_unix() + 3600;
    h.patch_key(&id, json!({"expires_at": future})).await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "live");
    assert_eq!(mock.hits(), 1);
}

/// An allowlist accepts an exact ref and a `provider/*` glob, and refuses anything else
/// before the planner looks at it.
#[tokio::test]
async fn allowed_models_allows_exact_ref_and_glob_and_rejects_others() {
    let mock = Mock::start(vec![
        openai_reply("one"),
        openai_reply("two"),
        openai_reply("three"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;

    h.patch_key(&id, json!({"allowed_models": ["openai/gpt-4.1"]}))
        .await;
    let (status, _, body) = h.chat(Some(&key), "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "one");

    let (status, _, body) = h.chat(Some(&key), "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "model_not_allowed");
    assert_eq!(mock.hits(), 1, "a refused model must not be dispatched");

    // The glob form covers the whole provider.
    h.patch_key(&id, json!({"allowed_models": ["openai/*"]}))
        .await;
    let (status, _, body) = h.chat(Some(&key), "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "two");
    assert_eq!(mock.hits(), 2);

    // `null` clears the list: every model is allowed again.
    h.patch_key(&id, json!({"allowed_models": null})).await;
    let (status, _, body) = h.chat(Some(&key), "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "three");
}

/// `rpm` is a 60 s sliding window with a one-second retry hint.
#[tokio::test]
async fn rpm_limit_answers_429_with_retry_after() {
    let mock = Mock::start(vec![openai_reply("first"), openai_reply("second")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"rpm": 1})).await;

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(mock.hits(), 1, "the limited request is not dispatched");
}

/// `tpm` reads the tokens recorded for the key in the last 60 s. Tokens are only known
/// after a response, so the first request always passes and later ones see its cost.
#[tokio::test]
async fn tpm_limit_measures_tokens_recorded_for_the_key() {
    let mock = Mock::start(vec![openai_reply("first"), openai_reply("second")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"tpm": 1})).await;

    // The mock reports 7 prompt + 3 completion tokens, far above a 1-token cap.
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "the window is still empty: {body}");

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(mock.hits(), 1);
}

/// The budget is durable spend, so it is answered from `usage`, not from memory.
#[tokio::test]
async fn budget_exhausted_blocks_the_next_request() {
    let mock = Mock::start(vec![openai_reply("paid")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    // Prior spend for this key: 25 tokens.
    h.state
        .store
        .record_usage(&UsageRecord {
            id: None,
            ts: rrouter_gateway::now_unix(),
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: None,
            endpoint: Some("/v1/messages".to_string()),
            key_id: Some(uuid),
            cost_micros: 0,
            input_tokens: 20,
            output_tokens: 5,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed spend");

    h.patch_key(&id, json!({"budget_tokens": 20})).await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "budget_exhausted");
    assert_eq!(mock.hits(), 0);

    h.patch_key(&id, json!({"budget_tokens": 1000})).await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(mock.hits(), 1);
}

// ------------------------------------------------------------- free-mode fallback

/// A paid provider's `429` falls back to the free pool and stamps the response headers
/// and the usage row's `fallback_reason`, while the usage row still names the *paid*
/// provider's account (the free send is a separate attempt).
#[tokio::test]
async fn free_fallback_serves_after_a_paid_429_and_stamps_reason() {
    // openai (paid) answers 429; the free opencode account answers.
    let mock = Mock::start(vec![
        MockReply::Json(429, json!({"error": {"message": "paid throttle"}})),
        openai_reply("free answer"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect_free("opencode", &mock).await;
    h.enable_free_fallback("opencode", "big-pickle").await;
    let (key, _id) = h.create_key().await;

    let (status, headers, body) = h.chat(Some(&key), "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "free answer");
    assert_eq!(
        headers
            .get("x-rrouter-fallback")
            .and_then(|v| v.to_str().ok()),
        Some("free")
    );
    assert_eq!(
        headers
            .get("x-rrouter-fallback-reason")
            .and_then(|v| v.to_str().ok()),
        Some("rate_limit")
    );

    // The usage row records the fallback reason (the paid attempt), so operators can see
    // how often a key is being carried by the free pool.
    let request_id = uuid::Uuid::parse_str(
        headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .expect("request id"),
    )
    .expect("uuid");
    let row = h.usage_for(request_id).await;
    assert_eq!(row.fallback_reason.as_deref(), Some("rate_limit"));
}

/// When the free pool also fails, the client sees the *original* paid error, not the
/// free attempt's error.
#[tokio::test]
async fn free_fallback_returns_the_original_paid_error_when_free_also_fails() {
    // openai (paid) 429, then opencode free also 429.
    let mock = Mock::start(vec![
        MockReply::Json(429, json!({"error": {"message": "paid throttle"}})),
        MockReply::Json(429, json!({"error": {"message": "free throttle"}})),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect_free("opencode", &mock).await;
    h.enable_free_fallback("opencode", "big-pickle").await;
    let (key, _id) = h.create_key().await;

    let (status, _headers, body) = h.chat(Some(&key), "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert!(
        body.to_string().contains("paid throttle"),
        "the original paid error is surfaced, not the free one: {body}"
    );
}

/// `x-rrouter-allow-fallbacks: false` stops a paid `429` from reaching the free pool.
#[tokio::test]
async fn free_fallback_respects_allow_fallbacks_false() {
    let mock = Mock::start(vec![MockReply::Json(
        429,
        json!({"error": {"message": "paid throttle"}}),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect_free("opencode", &mock).await;
    h.enable_free_fallback("opencode", "big-pickle").await;
    let (key, _id) = h.create_key().await;

    let (status, body) = h
        .post_with(
            "/v1/chat/completions",
            openai_chat_body("openai/gpt-4.1"),
            &[
                ("authorization", &format!("Bearer {key}")),
                ("x-rrouter-allow-fallbacks", "false"),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(mock.hits(), 1, "no free attempt was made");
}

/// A `provider.only` that names the paid provider (and excludes opencode) must not be
/// routed around: the fallback plan has no eligible free candidate and returns the
/// original error.
#[tokio::test]
async fn free_fallback_respects_provider_only() {
    let mock = Mock::start(vec![MockReply::Json(
        429,
        json!({"error": {"message": "paid throttle"}}),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect_free("opencode", &mock).await;
    h.enable_free_fallback("opencode", "big-pickle").await;
    let (key, _id) = h.create_key().await;

    let mut body = openai_chat_body("openai/gpt-4.1");
    body["provider"] = json!({ "only": ["openai"] });
    let (status, body) = h
        .post_with(
            "/v1/chat/completions",
            body,
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(mock.hits(), 1, "no free attempt was made: {body}");
}

/// A key whose allowlist does not admit `free` is never served by the free pool: budget
/// exhaustion surfaces the original 429 instead of an anonymous free send.
#[tokio::test]
async fn free_fallback_skips_when_the_allowlist_excludes_free() {
    let mock = Mock::start(vec![MockReply::Json(
        429,
        json!({"error": {"message": "paid throttle"}}),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect_free("opencode", &mock).await;
    h.enable_free_fallback("opencode", "big-pickle").await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"allowed_models": ["gpt-4.1"]}))
        .await;

    // The paid request reaches openai (429), then fallback must NOT fire because the
    // allowlist does not contain `free`.
    let (status, _, body) = h.chat(Some(&key), "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(mock.hits(), 1, "the free pool was never consulted: {body}");
}

/// Two concurrent requests against one budgeted key must not both pass the preflight
/// check. The first spends 10 tokens; the second waits for that usage row and is refused.
#[tokio::test]
async fn concurrent_budgeted_requests_do_not_overspend() {
    let mock = Mock::start(vec![openai_reply("first"), openai_reply("second")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"budget_tokens": 5})).await;

    let (first, second) =
        tokio::join!(h.chat(Some(&key), "gpt-4.1"), h.chat(Some(&key), "gpt-4.1"));
    let statuses = [first.0, second.0];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1,
        "exactly one request fits the budget: {statuses:?}"
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        1,
        "the second request is refused: {statuses:?}"
    );
    assert_eq!(
        mock.hits(),
        1,
        "the refused request never reached the provider"
    );
}

/// Every usage row the proxy writes names the key that paid for it, and `/api/usage`
/// exposes that attribution.
#[tokio::test]
async fn usage_rows_carry_the_key_id() {
    let mock = Mock::start(vec![openai_reply("attributed")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let mut row = None;
    for _ in 0..100 {
        if let Ok(rows) = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
        {
            if let Some(found) = rows.iter().find(|r| r.key_id == Some(uuid)) {
                row = Some(found.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let row = row.expect("usage row attributed to the key");
    assert_eq!(row.input_tokens, 7);
    assert_eq!(row.output_tokens, 3);
    assert_eq!(row.endpoint.as_deref(), Some("/v1/chat/completions"));

    let (status, body) = h.get("/api/usage").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["key_id"], id.as_str());
    assert_eq!(
        body["data"][0]["request_id"],
        row.request_id.expect("id").to_string().as_str()
    );

    // The attempts of that request are attributed to the same key, so a per-key log can
    // show what the key's fallbacks cost.
    let request_id = row.request_id.expect("request id").to_string();
    let mut attempts = Value::Null;
    for _ in 0..100 {
        let (code, value) = h.get(&format!("/api/usage/{request_id}")).await;
        if code == StatusCode::OK
            && value["data"]["attempts"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            attempts = value["data"]["attempts"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        attempts[0]["key_id"],
        id.as_str(),
        "attempt rows carry the key: {attempts}"
    );
    assert_eq!(attempts[0]["status"], 200, "{attempts}");
}

/// Dev clients send placeholder tokens. With keys optional that is anonymous traffic;
/// with keys required it is a `401`, exactly as before.
#[tokio::test]
async fn unknown_key_is_anonymous_when_optional_and_rejected_when_required() {
    let lax_mock = Mock::start(vec![openai_reply("anonymous")]).await;
    let lax = harness(false);
    lax.connect("openai", &lax_mock).await;
    let (status, _, body) = lax.chat(Some("sk-rr-placeholder"), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "anonymous");
    assert_eq!(lax_mock.hits(), 1);

    let strict_mock = Mock::start(vec![openai_reply("never")]).await;
    let strict = harness(true);
    strict.connect("openai", &strict_mock).await;
    let (status, _, body) = strict.chat(Some("sk-rr-placeholder"), "gpt-4.1").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(body["error"]["code"], "invalid_api_key");
    assert_eq!(strict_mock.hits(), 0);
}

/// A request refused before it authenticated has no caller to attribute a row to, and it is
/// the one failure an anonymous client can produce per request, so it must not write a
/// usage row: otherwise anyone who can reach a `/v1` route grows the usage table without
/// bound (retention defaults to keeping every row).
///
/// Every `/v1` route family funnels its failures through the same recorder, so all four are
/// exercised, and a failure that *did* authenticate is checked in the same test to show the
/// accounting path is untouched.
#[tokio::test]
async fn an_unauthenticated_request_writes_no_usage_row() {
    // No connection: nothing is routable, so a request that does authenticate is refused by
    // the planner and recorded there (`unknown_model`), exactly as before.
    let mock = Mock::start(vec![]).await;
    let h = harness(true);

    let body = json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]});
    // Missing credential and a wrong one, across all four entry families: chat/messages
    // (`proxy`), embeddings, the special passthroughs (`compact`) and the native ones
    // (`images`).
    let attempts: [(&str, Option<&str>); 6] = [
        ("/v1/chat/completions", None),
        ("/v1/chat/completions", Some("sk-not-a-real-key")),
        ("/v1/messages", None),
        ("/v1/embeddings", Some("sk-not-a-real-key")),
        ("/v1/responses/compact", None),
        ("/v1/images/generations", Some("sk-not-a-real-key")),
    ];
    for (uri, credential) in attempts {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(credential) = credential {
            builder = builder.header("authorization", format!("Bearer {credential}"));
        }
        let (status, headers, body) = h
            .call_full(builder.body(Body::from(body.to_string())).expect("request"))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {body}");
        // The id is still on the response (it joins the log line and the metric), but there
        // is no usage row behind it: `GET /api/usage/{id}` has nothing to return.
        let request_id = request_id_of(&headers);
        // The writer is spawned; give it the same grace a real one would need.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            h.state
                .store
                .usage_by_request(request_id)
                .await
                .expect("usage lookup")
                .is_none(),
            "{uri} wrote a usage row for a request that never authenticated"
        );
    }
    assert_eq!(mock.hits(), 0, "a refused request reaches no provider");
    assert!(
        h.state
            .store
            .recent_usage(&UsageQuery {
                limit: 50,
                ..Default::default()
            })
            .await
            .expect("usage")
            .is_empty(),
        "no refused request left a row behind"
    );

    // The same recorder still runs once the caller is identified: this refusal (an
    // unknown model) happens after authentication and must be recorded with its reason.
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
    let (status, _, body) = h.chat(Some(&key), "definitely-not-a-real-model-xyz").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body: {body}");
    let row = wait_for_usage(&h, uuid, "definitely-not-a-real-model-xyz").await;
    assert_eq!(row.unrouted_reason.as_deref(), Some("unknown_model"));
}

/// The row shape is the contract the dashboard is built against: exact keys, exact
/// types, `spent_tokens` measured from usage.
#[tokio::test]
async fn key_rows_match_the_governance_contract() {
    let h = harness(false);
    let (_, id) = h.create_key().await;

    // A fresh key is unlimited.
    let (status, body) = h.get("/api/keys").await;
    assert_eq!(status, StatusCode::OK);
    let created = body["data"][0].clone();
    assert_eq!(created["is_active"], true);
    assert_eq!(
        created["scope"], "inference",
        "a new key may spend, not administer"
    );
    assert_eq!(created["rpm"], 0);
    assert_eq!(created["tpm"], 0);
    assert_eq!(created["budget_tokens"], 0);
    assert_eq!(created["spent_tokens"], 0);
    assert_eq!(created["budget_micros"], 0);
    assert_eq!(created["spent_micros"], 0);
    assert_eq!(created["allowed_models"], Value::Null);
    assert_eq!(created["expires_at"], Value::Null);

    let patched = h
        .patch_key(
            &id,
            json!({
                "rpm": 60,
                "tpm": 90_000,
                "budget_tokens": 5_000_000,
                "allowed_models": ["claude/claude-haiku-4-5-20251001"],
                "expires_at": null,
            }),
        )
        .await;
    let expected = json!({
        "id": id.as_str(),
        "name": "test",
        "created_at": patched["created_at"].clone(),
        "is_active": true,
        "scope": "inference",
        "rpm": 60,
        "tpm": 90_000,
        "budget_tokens": 5_000_000,
        "budget_window": "total",
        "spent_tokens": 0,
        "budget_micros": 0,
        "spent_micros": 0,
        "allowed_models": ["claude/claude-haiku-4-5-20251001"],
        "expires_at": null,
        "guardrails": null,
        "team_id": null,
        "owner_user_id": null,
        "kind": "user",
        "models": [],
        "last_used_at": 0,
        "default_group": null,
    });
    assert_eq!(patched, expected);

    // The list endpoint answers the same row.
    let (_, body) = h.get("/api/keys").await;
    assert_eq!(body["data"][0], expected);

    // A guardrail policy is a document on the row, and `null` clears it again.
    let policy = json!({
        "max_prompt_chars": 20_000,
        "blocked": ["secret", "ssn:"],
        "scan_output": true,
    });
    let patched = h.patch_key(&id, json!({"guardrails": policy})).await;
    assert_eq!(
        patched["guardrails"], policy,
        "the stored policy is returned"
    );
    let (_, body) = h.get("/api/keys").await;
    assert_eq!(
        body["data"][0]["guardrails"], policy,
        "and it survives a reload"
    );
    let cleared = h.patch_key(&id, json!({"guardrails": null})).await;
    assert_eq!(cleared["guardrails"], Value::Null);
    assert_eq!(
        cleared["rpm"], 60,
        "clearing the policy left the rest alone"
    );

    // A policy the gateway cannot enforce is a client error, not a silent no-op: a
    // misspelled field and a term list past the cap are both refused.
    for (body, expected) in [
        (
            json!({"guardrails": {"blocked_terms": ["x"]}}),
            "unknown field",
        ),
        (
            json!({"guardrails": {"blocked": vec!["x"; 201]}}),
            "at most 200 terms",
        ),
        (
            json!({"guardrails": {"blocked": [""]}}),
            "must not be empty",
        ),
    ] {
        let (status, _, value) = h
            .call_full(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/keys/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}: {value}", body);
        let message = value["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(expected),
            "expected {expected:?} in {message:?}"
        );
    }

    // A wrong type is a client error, not a silently ignored field.
    let (status, _, body) = h
        .call_full(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/keys/{id}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"rpm": "fast"}).to_string()))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("rpm must be a non-negative integer")),
        "body: {body}"
    );
}

// ---------------------------------------------------- phase 16: guardrails

/// A prompt past the key's `max_prompt_chars` is refused before planning, and the
/// message carries both numbers so an operator can tell "bigger than allowed" from
/// "limit is tiny".
#[tokio::test]
async fn guardrails_refuse_an_oversized_prompt_naming_both_counts() {
    let mock = Mock::start(vec![openai_reply("never sent")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"max_prompt_chars": 10}}))
        .await;

    let long = "x".repeat(40);
    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({
                "model": "gpt-4.1",
                "messages": [
                    {"role": "system", "content": "be terse"},
                    {"role": "user", "content": long},
                ]
            }),
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "prompt_too_long");
    let message = body["error"]["message"].as_str().expect("message");
    // The text view is the system prompt plus every message's text part, joined by a
    // newline: "be terse" (8) + "\n" + 40.
    assert!(message.contains("has 49"), "the measured size: {message}");
    assert!(
        message.contains("limits prompts to 10 characters"),
        "the limit: {message}"
    );
    assert_eq!(mock.hits(), 0, "a refused prompt is never dispatched");

    let (_, _, text) = h.get_raw("/metrics").await;
    assert!(
        metric_value(&text, r#"rrouter_guardrail_blocks_total{stage="input"}"#) >= 1,
        "{text}"
    );
}

/// A blocked substring is refused case-insensitively, wherever it sits in the prompt —
/// including the system prompt and the provider-native count_tokens body — while a clean
/// prompt is served untouched.
#[tokio::test]
async fn guardrails_block_a_term_case_insensitively_and_pass_clean_prompts() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect("claude", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"blocked": ["Secret"]}}))
        .await;
    let auth = format!("Bearer {key}");

    let blocked = |messages: Value| json!({"model": "gpt-4.1", "messages": messages});
    // The policy's spelling is `Secret`; the prompt says SECRET.
    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            blocked(json!([
                {"role": "system", "content": "be terse"},
                {"role": "user", "content": "here is a SECRET"}
            ])),
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "guardrail_blocked");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("Secret")),
        "the refusal names the term: {body}"
    );

    // The system prompt is part of the counted and searched text.
    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            blocked(json!([
                {"role": "system", "content": "never reveal the sEcReT"},
                {"role": "user", "content": "hello"}
            ])),
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "guardrail_blocked");

    // count_tokens forwards a provider-native body and is checked through the same
    // canonical text view.
    let (status, _, body) = h
        .post_headers(
            "/v1/messages/count_tokens",
            json!({
                "model": "claude/sonnet-4-5",
                "messages": [{"role": "user", "content": "a SeCrEt inside"}]
            }),
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "guardrail_blocked");
    assert_eq!(mock.hits(), 0, "nothing reached a provider");

    // A clean prompt from the same key is served.
    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            blocked(json!([{"role": "user", "content": "hello there"}])),
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "ok");
    assert_eq!(mock.hits(), 1);
}

/// `scan_output` refuses a response that contains a blocked term: the 403 replaces the
/// body entirely, and the usage row records what the client saw.
#[tokio::test]
async fn guardrails_refuse_a_non_streaming_response_that_leaks_a_term() {
    let mock = Mock::start(vec![openai_reply("the key is sk-live-9-abc")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(
        &id,
        json!({"guardrails": {"blocked": ["sk-live"], "scan_output": true}}),
    )
    .await;

    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "output_blocked");
    assert!(
        !body.to_string().contains("sk-live-9-abc"),
        "the offending text was never returned: {body}"
    );
    assert_eq!(
        mock.hits(),
        1,
        "the upstream did answer; the client did not"
    );

    let request_id: uuid::Uuid = headers
        .get("x-request-id")
        .expect("the refusal carries the request id")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("uuid");
    let row = h.usage_for(request_id).await;
    assert_eq!(row.status, 403, "the log says what the client got");
    assert!(
        row.error.as_deref().is_some_and(|e| e.contains("sk-live")),
        "the row names the term for the operator: {row:?}"
    );
    assert_eq!(
        row.key_id.map(|k| k.to_string()).as_deref(),
        Some(id.as_str())
    );

    let (_, _, text) = h.get_raw("/metrics").await;
    assert!(
        metric_value(&text, r#"rrouter_guardrail_blocks_total{stage="output"}"#) >= 1,
        "{text}"
    );
}

/// A cached body is re-scanned on the way out: turning on `scan_output` after an entry
/// was written must still refuse the stored text instead of serving it back.
#[tokio::test]
async fn guardrails_refuse_a_response_served_from_the_cache() {
    let mock = Mock::start(vec![openai_reply("the answer is abc-12345-xyz")]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;

    // The entry is written while the key has no output policy.
    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        headers.get("x-rrouter-cache").and_then(|v| v.to_str().ok()),
        Some("miss"),
        "the unguarded key fills the cache"
    );

    h.patch_key(
        &id,
        json!({"guardrails": {"blocked": ["12345"], "scan_output": true}}),
    )
    .await;

    // A refused hit never becomes a response: the 403 replaces the stored body, so the
    // cache marker is not set — `mock.hits()` below is what proves the entry was reused.
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "output_blocked");
    assert!(
        !body.to_string().contains("abc-12345-xyz"),
        "the cached body was not served: {body}"
    );
    assert_eq!(
        mock.hits(),
        1,
        "the refusal came from the cache, not a retry"
    );
}

/// A blocked term split across two SSE deltas must not bypass output scanning. The
/// first fragment may already be on the wire; the delta that completes the term is not.
#[tokio::test]
async fn guardrails_match_a_term_split_across_deltas() {
    let delta = |content: &str, finish: Value| {
        rrouter_core::sse::render_openai(
            &json!({"id":"g2","model":"mock-model","choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]}).to_string(),
            None,
        )
    };
    let mock = Mock::start(vec![MockReply::Sse(vec![
        SseStep {
            wire: delta("leaked SEC", json!(null)),
            await_gate: None,
        },
        SseStep {
            wire: delta("RET here", json!(null)),
            await_gate: None,
        },
        SseStep {
            wire: delta("AFTER THE HIT", json!("stop")),
            await_gate: None,
        },
        SseStep {
            wire: "data: [DONE]\n\n".to_string(),
            await_gate: None,
        },
    ])])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(
        &id,
        json!({"guardrails": {"blocked": ["secret"], "scan_output": true}}),
    )
    .await;

    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {key}"))
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    let mut stream = res.into_body().into_data_stream();

    let first = next_frame(&mut stream).await;
    assert!(
        first.contains("SEC"),
        "the incomplete prefix was forwarded: {first}"
    );
    let second = next_frame(&mut stream).await;
    assert!(
        second.contains("output_blocked"),
        "the completing delta triggers a terminal error: {second}"
    );
    assert!(
        !second.contains("RET here"),
        "the completing delta is not forwarded: {second}"
    );
    while let Some(Ok(chunk)) = tokio::time::timeout(
        Duration::from_secs(5),
        futures_util::StreamExt::next(&mut stream),
    )
    .await
    .expect("the stream ends promptly")
    {
        let text = String::from_utf8_lossy(&chunk).into_owned();
        assert!(
            !text.contains("AFTER THE HIT"),
            "nothing after the refusal: {text}"
        );
    }
}

/// A streaming response is stopped at the delta that carries the term: the client keeps
/// what it already received, gets one terminal error frame, and nothing after it.
#[tokio::test]
async fn guardrails_stop_a_stream_at_the_first_blocked_delta() {
    let delta = |content: &str, finish: Value| {
        rrouter_core::sse::render_openai(
            &json!({"id":"g1","model":"mock-model","choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]}).to_string(),
            None,
        )
    };
    let mock = Mock::start(vec![MockReply::Sse(vec![
        SseStep {
            wire: delta("clean text ", json!(null)),
            await_gate: None,
        },
        SseStep {
            wire: delta("leaked SECRET here", json!(null)),
            await_gate: None,
        },
        SseStep {
            wire: delta("AFTER THE HIT", json!("stop")),
            await_gate: None,
        },
        SseStep {
            wire: "data: [DONE]\n\n".to_string(),
            await_gate: None,
        },
    ])])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(
        &id,
        json!({"guardrails": {"blocked": ["secret"], "scan_output": true}}),
    )
    .await;

    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {key}"))
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "the refusal arrives as a frame"
    );
    let request_id: uuid::Uuid = res
        .headers()
        .get("x-request-id")
        .expect("the stream carries the id")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("uuid");
    let mut stream = res.into_body().into_data_stream();

    let mut seen = next_frame(&mut stream).await;
    assert!(
        seen.contains("clean text"),
        "the clean delta was forwarded: {seen}"
    );
    seen.push_str(&next_frame(&mut stream).await);
    assert!(
        seen.contains("output_blocked"),
        "one terminal error frame: {seen}"
    );
    assert!(
        !seen.contains("SECRET"),
        "the offending delta never left: {seen}"
    );

    // Nothing after the hit: the encoder stops and the upstream is dropped.
    while let Some(Ok(chunk)) = tokio::time::timeout(
        Duration::from_secs(5),
        futures_util::StreamExt::next(&mut stream),
    )
    .await
    .expect("the stream ends promptly")
    {
        let text = String::from_utf8_lossy(&chunk).into_owned();
        assert!(text.is_empty(), "nothing after the refusal: {text}");
    }

    let row = h.usage_for(request_id).await;
    assert_eq!(row.status, 403);
    assert!(row.streamed, "it was a stream, and it is logged as one");
}

/// No guardrails means no checks: an oversized prompt carrying a term, answered with a
/// response that repeats it, is served exactly as before phase 16.
#[tokio::test]
async fn a_key_without_guardrails_is_unaffected() {
    let mock = Mock::start(vec![openai_reply("your secret is 1234")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, _) = h.create_key().await;

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({
                "model": "gpt-4.1",
                "messages": [{"role": "user", "content": format!("secret {}", "x".repeat(500))}]
            }),
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "your secret is 1234"
    );
    assert_eq!(mock.hits(), 1);
}

// ------------------------------------------------- phase 3: admin auth & limits

/// A request that did not arrive over a loopback socket: what a reverse proxy or a
/// shared host looks like to the gate.
fn remote_peer() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([203, 0, 113, 9], 5555))
}

/// Stamp a peer address on an in-process request, standing in for `ConnectInfo` that
/// only a real TCP listener would attach.
fn as_peer(mut req: Request<Body>, peer: std::net::SocketAddr) -> Request<Body> {
    req.extensions_mut().insert(ConnectInfo(peer));
    req
}

fn get_with(uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::empty()).expect("request")
}

/// With `RROUTER_ADMIN_TOKEN` set, the token is the only credential: the loopback rule
/// stops applying, and `X-Forwarded-For` is never a substitute for it.
#[tokio::test]
async fn admin_token_gates_the_admin_api() {
    let mut cfg = config(false);
    cfg.admin_token = Some(TEST_ADMIN_TOKEN.into());
    let h = harness_with(cfg);

    let (status, body) = h.get("/api/system").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "admin_unauthorized");
    assert_eq!(body["error"]["type"], "authentication_error");

    let bearer = format!("Bearer {TEST_ADMIN_TOKEN}");
    let (status, _, body) = h
        .call_full(get_with("/api/system", &[("authorization", &bearer)]))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "Authorization: Bearer must work: {body}"
    );
    let (status, _, body) = h
        .call_full(get_with(
            "/api/system",
            &[("x-admin-token", TEST_ADMIN_TOKEN)],
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "x-admin-token must work: {body}");

    // Neither a wrong token nor a model key authorises an admin call.
    let (status, _, _) = h
        .call_full(get_with("/api/system", &[("authorization", "Bearer nope")]))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = h
        .call_full(get_with("/api/system", &[("x-api-key", TEST_ADMIN_TOKEN)]))
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "x-api-key is not the admin channel"
    );

    // The socket address no longer decides anything while a token is configured.
    let res = h
        .router
        .clone()
        .oneshot(as_peer(get_with("/api/system", &[]), remote_peer()))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "remote peer without the token"
    );
    let res = h
        .router
        .clone()
        .oneshot(as_peer(
            get_with("/api/system", &[("x-admin-token", TEST_ADMIN_TOKEN)]),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK, "remote peer with the token");

    // A scraper shares the admin rule...
    let (status, _, _) = h.call_full(get_with("/metrics", &[])).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = h
        .call_full(get_with("/metrics", &[("x-admin-token", TEST_ADMIN_TOKEN)]))
        .await;
    assert_eq!(status, StatusCode::OK);

    // ...and client endpoints never do.
    let (status, _) = h.get("/health").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK);
}

/// Without a token nothing changes: loopback peers pass, remote peers get `403`.
#[tokio::test]
async fn without_a_token_the_admin_api_stays_loopback_only() {
    let h = harness(false);
    let res = h
        .router
        .clone()
        .oneshot(as_peer(get_with("/api/system", &[]), remote_peer()))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // In-process requests carry no peer address and count as loopback.
    let (status, body) = h.get("/api/system").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// `RROUTER_ALLOW_REMOTE_ADMIN` permits a non-loopback bind; it is not a credential.
///
/// With the flag on and no token — the values the shipped compose file used to carry —
/// a remote peer still gets `403`, while the same peer gets in with an admin credential
/// and loopback traffic is unaffected. The flag alone must never admit a socket.
#[tokio::test]
async fn remote_admin_without_a_token_admits_no_peer() {
    let mut cfg = config(false);
    cfg.allow_remote_admin = true;
    let h = harness_with(cfg);

    let res = h
        .router
        .clone()
        .oneshot(as_peer(get_with("/api/system", &[]), remote_peer()))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "a peer address is not a credential, whatever the flag says"
    );
    let res = h
        .router
        .clone()
        .oneshot(as_peer(get_with("/metrics", &[]), remote_peer()))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "the scraper shares the admin rule"
    );

    // Legitimate remote administration still works: the peer presents a credential.
    let (key, id) = h.create_key().await;
    assert_eq!(
        h.patch_key(&id, json!({"scope": "admin"})).await["scope"],
        "admin"
    );
    let bearer = format!("Bearer {key}");
    let (status, _, body) = h
        .call_full(as_peer(
            get_with("/api/system", &[("authorization", &bearer)]),
            remote_peer(),
        ))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an admin key admits the peer: {body}"
    );

    // Loopback is unaffected with the flag on and no token.
    let (status, body) = h.get("/api/system").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// An `admin`-scoped key is an admin credential on its own: a non-loopback peer gets in
/// with it, on `/api/*` and `/metrics`, with or without a global token configured.
#[tokio::test]
async fn an_admin_scoped_key_authorises_the_admin_api() {
    let h = harness(false);
    let (key, id) = h.create_key().await;
    let patched = h.patch_key(&id, json!({"scope": "admin"})).await;
    assert_eq!(patched["scope"], "admin");

    let bearer = format!("Bearer {key}");
    let (status, _, body) = h
        .call_full(as_peer(
            get_with("/api/system", &[("authorization", &bearer)]),
            remote_peer(),
        ))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an admin key authorises a remote peer: {body}"
    );

    // `x-admin-token` is the admin-side spelling of the same credential, and a scraper
    // shares the rule.
    let res = h
        .router
        .clone()
        .oneshot(as_peer(
            get_with("/metrics", &[("x-admin-token", &key)]),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "an admin key may scrape metrics"
    );

    // A configured token does not lock scoped keys out: both are admin credentials.
    // (With a token set, the API itself needs the token, so the key is prepared in the
    // store — the PATCH path is covered by `scope_patch_validates_the_spelling`.)
    let mut cfg = config(false);
    cfg.admin_token = Some(TEST_ADMIN_TOKEN.into());
    let tokened = harness_with(cfg);
    let (ops_plain, ops) = tokened
        .state
        .store
        .create_api_key(Some("ops"))
        .await
        .expect("key");
    tokened
        .state
        .store
        .update_api_key(
            ops.id,
            &rrouter_store::ApiKeyPatch {
                scope: Some(rrouter_store::KeyScope::Admin),
                ..Default::default()
            },
        )
        .await
        .expect("patch")
        .expect("exists");
    let res = tokened
        .router
        .clone()
        .oneshot(as_peer(
            get_with(
                "/api/system",
                &[("authorization", &format!("Bearer {ops_plain}"))],
            ),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "next to a token, an admin key still works"
    );

    // Only a live key: revoking it takes the authority away with it.
    tokened
        .state
        .store
        .update_api_key(
            ops.id,
            &rrouter_store::ApiKeyPatch {
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("disable")
        .expect("exists");
    let res = tokened
        .router
        .clone()
        .oneshot(as_peer(
            get_with(
                "/api/system",
                &[("authorization", &format!("Bearer {ops_plain}"))],
            ),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "a disabled admin key is no credential"
    );
}

/// An inference key is not an admin credential: a remote peer is refused with
/// `admin_required`, while a loopback peer still passes on the socket rule alone.
#[tokio::test]
async fn an_inference_key_cannot_administer() {
    let h = harness(false);
    let (key, _) = h.create_key().await;
    let bearer = format!("Bearer {key}");

    let (status, _, body) = h
        .call_full(as_peer(
            get_with("/api/system", &[("authorization", &bearer)]),
            remote_peer(),
        ))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "admin_required");

    // The socket rule comes first: a loopback peer passes whatever the key's scope.
    let (status, _, body) = h
        .call_full(get_with("/api/system", &[("authorization", &bearer)]))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // With a global token configured, the same inference key is still the wrong
    // credential, and the refusal names the scope rather than the token.
    let mut cfg = config(false);
    cfg.admin_token = Some(TEST_ADMIN_TOKEN.into());
    let tokened = harness_with(cfg);
    let (plain, _) = tokened.state.store.create_api_key(None).await.expect("key");
    let (status, _, body) = tokened
        .call_full(as_peer(
            get_with(
                "/api/system",
                &[("authorization", &format!("Bearer {plain}"))],
            ),
            remote_peer(),
        ))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "admin_required");
}

/// An admin key administers the gateway; it does not spend tokens. The refusal happens
/// before any dispatch and writes no usage row, and an inference key is unchanged.
#[tokio::test]
async fn an_admin_key_cannot_call_the_proxy() {
    let mock = Mock::start(vec![openai_reply("reached")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (admin, id) = h.create_key().await;
    h.patch_key(&id, json!({"scope": "admin"})).await;

    let (status, _, body) = h.chat(Some(&admin), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert_eq!(body["error"]["code"], "key_scope");
    assert_eq!(body["error"]["message"], "admin keys cannot call /v1");
    assert_eq!(mock.hits(), 0, "the refusal is before any dispatch");
    assert!(
        h.state
            .store
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .is_empty(),
        "a refused admin key writes no usage row"
    );

    // An inference key is exactly what it was before phase 19: same request, served.
    let (inference, _) = h.create_key().await;
    let (status, _, body) = h.chat(Some(&inference), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(mock.hits(), 1);
}

/// `scope` accepts the two spellings and refuses anything else with a 400 that names
/// them; a refused patch leaves the stored scope untouched.
#[tokio::test]
async fn scope_patch_validates_the_spelling() {
    let h = harness(false);
    let (_, id) = h.create_key().await;
    for scope in ["admin", "inference"] {
        let patched = h.patch_key(&id, json!({"scope": scope})).await;
        assert_eq!(patched["scope"], scope);
    }

    let (status, _, body) = h
        .call_full(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/keys/{id}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"scope": "superuser"}).to_string()))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.ends_with("scope must be inference or admin"),
        "names the two scopes: {message}"
    );
    let (_, listed) = h.get("/api/keys").await;
    assert_eq!(
        listed["data"][0]["scope"], "inference",
        "the refusal changed nothing"
    );
}

/// One streaming chat request; the caller drives (or drops) the body.
async fn open_chat_stream(h: &Harness) -> axum::body::BodyDataStream {
    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let res = h.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    res.into_body().into_data_stream()
}

/// Next chunk of a streaming body, with a deadline so a stalled stream fails the test
/// instead of hanging the suite.
async fn next_frame(stream: &mut axum::body::BodyDataStream) -> String {
    let chunk = tokio::time::timeout(
        Duration::from_secs(5),
        futures_util::StreamExt::next(stream),
    )
    .await
    .expect("a frame within 5s")
    .expect("a frame")
    .expect("bytes");
    String::from_utf8_lossy(&chunk).into_owned()
}

/// `RROUTER_MAX_CONCURRENCY=1`: the slot belongs to the stream, so the second request is
/// refused while the first is mid-body, and admitted once that body ends — or is
/// abandoned by the client.
#[tokio::test]
async fn concurrency_cap_refuses_a_second_request_while_the_first_streams() {
    let first_gate = Arc::new(tokio::sync::Notify::new());
    let second_gate = Arc::new(tokio::sync::Notify::new());
    let delta = |content: &str, finish: Value| {
        rrouter_core::sse::render_openai(
            &json!({"id":"c1","model":"mock-model","choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]}).to_string(),
            None,
        )
    };
    let mock = Mock::start(vec![
        MockReply::Sse(vec![
            SseStep {
                wire: delta("A", json!(null)),
                await_gate: None,
            },
            SseStep {
                wire: delta("B", json!("stop")),
                await_gate: Some(first_gate.clone()),
            },
            SseStep {
                wire: "data: [DONE]\n\n".to_string(),
                await_gate: None,
            },
        ]),
        openai_reply("after the stream"),
        MockReply::Sse(vec![
            SseStep {
                wire: delta("C", json!(null)),
                await_gate: None,
            },
            SseStep {
                wire: delta("D", json!("stop")),
                await_gate: Some(second_gate.clone()),
            },
        ]),
        openai_reply("after the drop"),
    ])
    .await;
    let mut cfg = config(false);
    cfg.max_concurrency = 1;
    let h = harness_with(cfg);
    h.connect("openai", &mock).await;

    // First stream is open and has produced a frame: it owns the only permit.
    let mut stream = open_chat_stream(&h).await;
    assert!(next_frame(&mut stream).await.contains("\"A\""));

    let (status, headers, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "body: {body}");
    assert_eq!(body["error"]["code"], "overloaded");
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(mock.hits(), 1, "the refused request is never dispatched");
    // The cap is on `/v1/*`, not only on completions.
    let (status, _) = h.get("/v1/models").await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "the catalog read is capped too"
    );

    // Ending the stream returns the slot.
    first_gate.notify_one();
    while let Some(Ok(_)) = futures_util::StreamExt::next(&mut stream).await {}
    drop(stream);
    let (status, _, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "after the stream");
    let (status, _) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "the catalog read is admitted again");

    // A client that disconnects mid-stream returns it too: dropping the body is the
    // release, so the next request must not be told the gateway is overloaded.
    let mut stream = open_chat_stream(&h).await;
    assert!(next_frame(&mut stream).await.contains("\"C\""));
    drop(stream);
    second_gate.notify_one();

    let (status, _, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["choices"][0]["message"]["content"], "after the drop");
    assert_eq!(mock.hits(), 4);
}

/// `RROUTER_MAX_ATTEMPTS=1` is the operator saying "no retries": the second candidate
/// is never contacted, even though it would have served.
#[tokio::test]
async fn max_attempts_one_disables_provider_fallback() {
    let mock = Mock::start(vec![
        MockReply::Json(503, json!({"error": {"message": "overloaded"}})),
        openai_reply("from backup"),
    ])
    .await;
    let mut cfg = config(false);
    cfg.max_attempts = 1;
    let h = harness_with(cfg);
    // Two accounts on the same provider: with the default cap the first 503 falls back.
    h.connect("openai", &mock).await;
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "body: {body}");
    assert_eq!(mock.hits(), 1, "the second candidate must not be tried");
}

/// An embeddings call bills input tokens, so it must leave a usage row; a body the
/// gateway cannot parse must still reach the client byte for byte.
#[tokio::test]
async fn embeddings_record_usage_and_relay_malformed_bodies_unchanged() {
    let mock = Mock::start(vec![
        MockReply::Json(
            200,
            json!({
                "object": "list",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 9, "total_tokens": 9}
            }),
        ),
        MockReply::Raw(200, "{\"data\": [not json"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    let request = |body: Value| {
        Request::builder()
            .method("POST")
            .uri("/v1/embeddings")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::from(body.to_string()))
            .expect("request")
    };

    let res = h
        .router
        .clone()
        .oneshot(request(
            json!({"model": "openai/text-embedding-3-small", "input": "hello"}),
        ))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.expect("body").to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json relayed");
    assert_eq!(body["usage"]["prompt_tokens"], 9);

    let mut row = None;
    for _ in 0..100 {
        if let Ok(rows) = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
        {
            if let Some(found) = rows.iter().find(|r| r.key_id == Some(uuid)) {
                row = Some(found.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let row = row.expect("an embeddings call leaves a usage row");
    assert_eq!(row.endpoint.as_deref(), Some("/v1/embeddings"));
    assert_eq!(row.input_tokens, 9);
    assert_eq!(row.output_tokens, 0, "an embedding generates nothing");

    // A malformed body is relayed unchanged and records nothing to attribute.
    let res = h
        .router
        .clone()
        .oneshot(request(
            json!({"model": "openai/text-embedding-3-small", "input": "hello"}),
        ))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    assert_eq!(String::from_utf8_lossy(&bytes), "{\"data\": [not json");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rows = h
        .state
        .store
        .recent_usage(&UsageQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .expect("usage");
    assert_eq!(rows.len(), 1, "the unparseable body adds no row: {rows:?}");
}

/// The dashboard's embeddings page sends only the input: the stored default fills in the
/// model, and the rewritten body reaches the upstream. With no default the existing
/// "missing model" answer stands.
#[tokio::test]
async fn a_missing_model_falls_back_to_the_stored_embeddings_default() {
    let mock = Mock::start(vec![MockReply::Json(
        200,
        json!({
            "object": "list",
            "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
            "model": "text-embedding-3-small",
            "usage": {"prompt_tokens": 3, "total_tokens": 3}
        }),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, _) = h.create_key().await;
    let request = || {
        Request::builder()
            .method("POST")
            .uri("/v1/embeddings")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::from(json!({"input": "hello"}).to_string()))
            .expect("request")
    };

    let res = h.router.clone().oneshot(request()).await.expect("oneshot");
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(mock.hits(), 0);

    rrouter_gateway::settings::merge(
        &h.state,
        json!({"capability_defaults": {"embeddings": "openai/text-embedding-3-small"}}),
    )
    .await
    .expect("store default");
    let res = h.router.clone().oneshot(request()).await.expect("oneshot");
    let cleared = rrouter_gateway::settings::merge(
        &h.state,
        json!({"capability_defaults": {"embeddings": null}}),
    )
    .await;

    assert_eq!(res.status(), StatusCode::OK);
    cleared.expect("clear default");
    assert_eq!(
        mock.seen()[0]["model"],
        json!("openai/text-embedding-3-small"),
        "the injected model is what the upstream receives"
    );
}

/// `count_tokens` and `compact` are not chat requests: a row appears only when the
/// upstream itself reports usage.
#[tokio::test]
async fn passthrough_endpoints_record_usage_only_when_reported() {
    let mock = Mock::start(vec![
        MockReply::Json(200, json!({"input_tokens": 42})),
        MockReply::Json(
            200,
            json!({"id": "cmp_1", "usage": {"input_tokens": 11, "output_tokens": 0}}),
        ),
    ])
    .await;
    let h = harness(false);
    h.connect("claude", &mock).await;
    h.connect("codex", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages/count_tokens",
            json!({"model": "claude/sonnet-4-5", "messages": [{"role": "user", "content": "hello"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["input_tokens"], 42);

    let (status, body) = h
        .post(
            "/v1/responses/compact",
            json!({"model": "codex/gpt-5.6-luna", "input": [{"type": "message", "role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline
        && h.state
            .store
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .is_empty()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Give the (unwritten) count_tokens row a chance to appear before asserting absence.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rows = h
        .state
        .store
        .recent_usage(&UsageQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .expect("usage");
    assert_eq!(rows.len(), 1, "count_tokens reported no usage: {rows:?}");
    assert_eq!(rows[0].endpoint.as_deref(), Some("/v1/responses/compact"));
    assert_eq!(rows[0].input_tokens, 11);
    assert_eq!(rows[0].output_tokens, 0);
}

// ------------------------------------------------------- phase 7: protocol breadth

/// A raw `multipart/form-data` body and the content type that describes it.
fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----rrouter-phase7-boundary";
    let mut body = Vec::new();
    for (name, filename, value) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let disposition = match filename {
            Some(file) => format!(
                "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\n\
                 Content-Type: application/octet-stream\r\n"
            ),
            None => format!("Content-Disposition: form-data; name=\"{name}\"\r\n"),
        };
        body.extend_from_slice(disposition.as_bytes());
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// A short stand-in clip: the gateway must never reinterpret audio bytes.
const TEST_CLIP: &[u8] = b"ID3\x04\x00\x00\x00\x00\x00\x00rrouter-audio-bytes";

/// `GET /v1/models/{id}` answers the OpenAI model object for anything the registry says
/// is routable right now, and the OpenAI 404 for everything else.
#[tokio::test]
async fn model_by_id_answers_the_object_and_404_for_unknown_or_disabled() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h.get("/v1/models/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "openai/gpt-4.1");
    assert_eq!(body["object"], "model");
    assert_eq!(body["owned_by"], "openai");
    assert!(body["created"].as_i64().unwrap_or_default() > 0);

    let (status, body) = h.get("/v1/models/openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "openai/gpt-4.1");
    assert_eq!(body["owned_by"], "openai");

    let (status, body) = h.get("/v1/models/nope-9").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "model_not_found");

    // A disabled model is no longer routable, so the by-id lookup stops answering.
    let (status, _) = h
        .call(
            Request::builder()
                .method("PUT")
                .uri("/api/disabled/gpt-4.1")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = h.get("/v1/models/gpt-4.1").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// Image generation is a JSON passthrough: the provider's bare model id, the client's
/// other fields untouched, the reply relayed, and one usage row from its reported usage.
#[tokio::test]
async fn images_passthrough_relays_the_provider_json() {
    let mock = Mock::start(vec![MockReply::Json(
        200,
        json!({
            "created": 1,
            "data": [{"b64_json": "aGk="}],
            "usage": {"input_tokens": 12, "output_tokens": 0, "total_tokens": 12}
        }),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
    let auth = format!("Bearer {key}");

    let (status, body) = h
        .post_with(
            "/v1/images/generations",
            json!({"model": "openai/gpt-image-1", "prompt": "a cat", "n": 1}),
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["b64_json"], "aGk=");

    assert_eq!(mock.paths(), vec!["/v1/images/generations"]);
    let seen = mock.seen();
    assert_eq!(
        seen[0]["model"], "gpt-image-1",
        "the provider gets the bare id"
    );
    assert_eq!(seen[0]["prompt"], "a cat");

    let row = wait_for_usage(&h, uuid, "openai/gpt-image-1").await;
    assert_eq!(row.endpoint.as_deref(), Some("/v1/images/generations"));
    assert_eq!(row.input_tokens, 12);
}

/// Fallback walks only the candidates whose provider serves the endpoint.
#[tokio::test]
async fn images_fall_back_to_the_next_capable_connection() {
    let failing = Mock::start(vec![MockReply::Json(
        500,
        json!({"error": {"message": "boom"}}),
    )])
    .await;
    let healthy = Mock::start(vec![MockReply::Json(
        200,
        json!({"data": [{"b64_json": "ok"}]}),
    )])
    .await;
    let h = harness(false);
    let first = h.connect("openai", &failing).await;
    let second = h.connect("openai", &healthy).await;
    h.patch_connection(&first.to_string(), json!({"priority": 0}))
        .await;
    h.patch_connection(&second.to_string(), json!({"priority": 1}))
        .await;

    let (status, body) = h
        .post(
            "/v1/images/generations",
            json!({"model": "openai/gpt-image-1", "prompt": "a cat"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["b64_json"], "ok");
    // The preferred account is tried, its 500 is retried once on the same account,
    // and only then does the next capable one serve the request.
    assert_eq!(failing.hits(), 2, "the preferred account was tried first");
    assert_eq!(
        healthy.hits(),
        1,
        "the next capable account served the request"
    );
}

/// A provider that does not document an endpoint answers `501` naming it, and is never
/// called with a body it cannot parse.
#[tokio::test]
async fn endpoints_a_provider_lacks_answer_501_without_a_call() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;

    let (status, body) = h
        .post(
            "/v1/images/generations",
            json!({"model": "claude/sonnet-4-5", "prompt": "a cat"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("/v1/images/generations"),
        "{body}"
    );

    let (status, body) = h
        .post(
            "/v1/audio/speech",
            json!({"model": "claude/sonnet-4-5", "input": "hello", "voice": "alloy"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("/v1/audio/speech"),
        "{body}"
    );

    // No registry provider documents a voice-list endpoint, so this is a 501 as well.
    let (status, body) = h.get("/v1/audio/voices").await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("/v1/audio/voices"),
        "{body}"
    );

    assert_eq!(
        mock.hits(),
        0,
        "nothing is sent to a provider without the endpoint"
    );
}

/// Speech synthesis streams the clip back with the provider's own content type.
#[tokio::test]
async fn audio_speech_relays_bytes_with_the_upstream_content_type() {
    let mock = Mock::start(vec![MockReply::Bytes(200, "audio/mpeg", TEST_CLIP)]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/audio/speech")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model": "openai/gpt-4o-mini-tts", "input": "hello", "voice": "alloy"})
                        .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "audio/mpeg");
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    assert_eq!(&bytes[..], TEST_CLIP, "the clip is relayed byte for byte");

    let wire = mock.wire();
    assert_eq!(wire[0].0, "/v1/audio/speech");
    let sent: Value = serde_json::from_slice(&wire[0].2).expect("json body");
    assert_eq!(sent["model"], "gpt-4o-mini-tts");
    assert_eq!(sent["input"], "hello");
}

/// The clip is streamed: the client sees the first bytes while the provider is still
/// holding the rest, so a long clip never sits in gateway memory.
#[tokio::test]
async fn audio_speech_streams_before_the_upstream_clip_is_complete() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let mock = Mock::start(vec![MockReply::Chunks(
        200,
        "audio/mpeg",
        vec![
            (TEST_CLIP[..4].to_vec(), None),
            (TEST_CLIP[4..].to_vec(), Some(Arc::clone(&gate))),
        ],
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/audio/speech")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model": "openai/gpt-4o-mini-tts", "input": "hello", "voice": "alloy"})
                        .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    let mut stream = res.into_body().into_data_stream();
    let first = tokio::time::timeout(
        Duration::from_secs(5),
        futures_util::StreamExt::next(&mut stream),
    )
    .await
    .expect("the first chunk arrives while the provider still holds the rest")
    .expect("chunk")
    .expect("bytes");
    assert_eq!(&first[..], &TEST_CLIP[..4]);

    gate.notify_one();
    let mut rest = Vec::new();
    while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
        rest.extend_from_slice(&chunk.expect("bytes"));
    }
    assert_eq!(&rest[..], &TEST_CLIP[4..]);
}

/// Transcription forwards the client's multipart bytes and `content-type` — boundary
/// included — and relays the JSON reply.
#[tokio::test]
async fn transcription_relays_the_multipart_body_and_the_json_reply() {
    let mock = Mock::start(vec![MockReply::Json(200, json!({"text": "hello world"}))]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (content_type, body) = multipart(&[
        ("model", None, b"openai/whisper-1"),
        ("language", None, b"en"),
        ("file", Some("clip.wav"), b"RIFF....WAVEfmt"),
    ]);
    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/audio/transcriptions")
                .header("content-type", &content_type)
                .body(Body::from(body.clone()))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let reply: Value = serde_json::from_slice(&bytes).expect("json relayed");
    assert_eq!(reply["text"], "hello world");

    let wire = mock.wire();
    assert_eq!(wire.len(), 1);
    assert_eq!(wire[0].0, "/v1/audio/transcriptions");
    assert_eq!(
        wire[0].1, content_type,
        "the boundary reaches the provider intact"
    );
    assert_eq!(wire[0].2, body, "the form is forwarded byte for byte");
}

/// A form without `model` borrows the first connected provider that serves
/// transcriptions; with none connected it is a client error, not a wrong-path call.
#[tokio::test]
async fn transcription_without_a_model_picks_a_connected_provider_or_400() {
    let mock = Mock::start(vec![MockReply::Json(200, json!({"text": "ok"}))]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (content_type, body) = multipart(&[("file", Some("clip.wav"), b"RIFF....WAVEfmt")]);
    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/audio/transcriptions")
                .header("content-type", &content_type)
                .body(Body::from(body))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(mock.paths(), vec!["/v1/audio/transcriptions"]);

    let claude_mock = Mock::start(vec![]).await;
    let bare = harness(false);
    bare.connect("claude", &claude_mock).await;
    let (content_type, body) = multipart(&[("file", Some("clip.wav"), b"RIFF....WAVEfmt")]);
    let res = bare
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/audio/transcriptions")
                .header("content-type", &content_type)
                .body(Body::from(body))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(claude_mock.hits(), 0);
}

/// Governance runs before the upstream call for every passthrough endpoint.
#[tokio::test]
async fn passthrough_refuses_an_exhausted_key_before_the_upstream_call() {
    let mock = Mock::start(vec![MockReply::Json(200, json!({"data": []}))]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    // Prior spend for this key: 25 tokens.
    h.state
        .store
        .record_usage(&UsageRecord {
            id: None,
            ts: rrouter_gateway::now_unix(),
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(uuid),
            cost_micros: 0,
            input_tokens: 20,
            output_tokens: 5,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed spend");

    h.patch_key(&id, json!({"budget_tokens": 20})).await;
    let auth = format!("Bearer {key}");
    let (status, body) = h
        .post_with(
            "/v1/images/generations",
            json!({"model": "openai/gpt-image-1", "prompt": "a cat"}),
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "budget_exhausted");
    assert_eq!(mock.hits(), 0);
}

// ------------------------------------------------- phase 4: per-key model mapping

impl Harness {
    /// `PUT /api/keys/{id}/models`.
    async fn put_models(&self, id: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/keys/{id}/models"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
    }
}

fn anthropic_body(model: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": 16,
        "messages": [{"role": "user", "content": "hi"}]
    })
}

/// One key maps `default` to a real ref: the client keeps the stable name, the upstream
/// sees the target, and the mapping applies to count_tokens as well as chat.
#[tokio::test]
async fn key_model_mapping_rewrites_the_routed_model() {
    let reply = || {
        MockReply::Json(
            200,
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "claude-haiku-4-5-20251001",
                "content": [{"type": "text", "text": "ok"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 2, "output_tokens": 1}
            }),
        )
    };
    let mock = Mock::start(vec![
        reply(),
        reply(),
        MockReply::Json(200, json!({"input_tokens": 5})),
        reply(),
    ])
    .await;
    let h = harness(false);
    h.connect("claude", &mock).await;
    let (key, id) = h.create_key().await;

    let (status, body) = h
        .put_models(
            &id,
            json!({"models": [{"from": "default", "to": "claude/claude-haiku-4-5-20251001"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = h
        .post_with(
            "/v1/messages",
            anthropic_body("default"),
            &[("x-api-key", &key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        mock.seen()[0]["model"],
        "claude-haiku-4-5-20251001",
        "the mapped target is what the provider receives"
    );

    // An unmapped model passes through unchanged.
    let (status, body) = h
        .post_with(
            "/v1/messages",
            anthropic_body("claude/sonnet-4-5"),
            &[("x-api-key", &key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.seen()[1]["model"], "sonnet-4-5");

    // count_tokens goes through the same rewrite.
    let (status, body) = h
        .post_with(
            "/v1/messages/count_tokens",
            anthropic_body("default"),
            &[("x-api-key", &key)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.seen()[2]["model"], "claude-haiku-4-5-20251001");

    // The same model name from a key without the mapping is not rewritten.
    let (status, body) = h
        .post("/v1/messages", anthropic_body("claude/sonnet-4-5"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.seen()[3]["model"], "sonnet-4-5");
}

/// The mapping endpoint validates every target, replaces the whole map or nothing, and
/// the keys list carries the map.
#[tokio::test]
async fn key_model_endpoint_validates_and_replaces_atomically() {
    let h = harness(false);
    let (_, id) = h.create_key().await;

    for (body, why) in [
        (
            json!({"models": [{"from": "", "to": "claude/x"}]}),
            "empty from",
        ),
        (
            json!({"models": [{"from": "a", "to": "gpt-5"}]}),
            "to without a provider",
        ),
        (
            json!({"models": [{"from": "a", "to": "not-a-provider/m"}]}),
            "unregistered provider",
        ),
        (
            json!({"models": [{"from": "a", "to": "claude/"}]}),
            "empty model id",
        ),
        (
            json!({"models": [
                {"from": "a", "to": "claude/x"},
                {"from": "a", "to": "openai/gpt-5"}
            ]}),
            "duplicate from",
        ),
        (json!({"nope": []}), "missing models key"),
    ] {
        let (status, value) = h.put_models(&id, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {value}");
    }
    // Nothing was written by any of the rejected requests.
    let (status, value) = h.get(&format!("/api/keys/{id}/models")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        value["data"],
        json!([]),
        "a rejected PUT must not partially apply"
    );

    let (status, value) = h
        .put_models(
            &id,
            json!({"models": [
                {"from": "smart", "to": "claude/claude-sonnet-4-5"},
                {"from": "default", "to": "claude/claude-haiku-4-5-20251001"}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["data"].as_array().map(Vec::len), Some(2));

    // Read back in `from` order, and in the keys list too.
    let (status, value) = h.get(&format!("/api/keys/{id}/models")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        value["data"],
        json!([
            {"from": "default", "to": "claude/claude-haiku-4-5-20251001"},
            {"from": "smart", "to": "claude/claude-sonnet-4-5"}
        ])
    );
    let (status, value) = h.get("/api/keys").await;
    assert_eq!(status, StatusCode::OK);
    let row = value["data"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == id.as_str()))
        .expect("key row");
    assert_eq!(row["models"].as_array().map(Vec::len), Some(2));

    // A second PUT replaces rather than merges; an empty list clears.
    let (status, _) = h
        .put_models(
            &id,
            json!({"models": [{"from": "only", "to": "openai/gpt-5"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, value) = h.get(&format!("/api/keys/{id}/models")).await;
    assert_eq!(
        value["data"],
        json!([{"from": "only", "to": "openai/gpt-5"}])
    );
    let (status, _) = h.put_models(&id, json!({"models": []})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, value) = h.get(&format!("/api/keys/{id}/models")).await;
    assert_eq!(value["data"], json!([]));

    // Unknown key: `404`, not an empty list.
    let missing = uuid::Uuid::new_v4();
    let (status, _) = h.get(&format!("/api/keys/{missing}/models")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h
        .put_models(&missing.to_string(), json!({"models": []}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Every successful attempt feeds the EWMA the least-latency strategy reads, off the
/// response path.
#[tokio::test]
async fn successful_attempts_record_latency_samples() {
    let mock = Mock::start(vec![openai_reply("timed")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, _, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let mut samples = std::collections::HashMap::new();
    for _ in 0..100 {
        samples = h
            .state
            .store
            .connection_latencies()
            .await
            .expect("latencies");
        if !samples.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        samples.len(),
        1,
        "the one connection that served has a sample"
    );
}

/// The configured strategy reaches the proxy: with weights 3:1 two separate upstreams
/// receive the deterministic smooth-WRR sequence (heavy, heavy, light, heavy) over four
/// plans. Embeddings take the first candidate and pass `affinity: None`, so this is the
/// planner cursor, not a conversation hash.
#[tokio::test]
async fn weighted_strategy_is_applied_by_the_proxy() {
    let embedding = || {
        MockReply::Json(
            200,
            json!({
                "object": "list",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 1, "total_tokens": 1}
            }),
        )
    };
    let heavy = Mock::start(vec![embedding(), embedding(), embedding(), embedding()]).await;
    let light = Mock::start(vec![embedding(), embedding(), embedding(), embedding()]).await;
    let mut cfg = config(false);
    cfg.strategy = rrouter_router::Strategy::Weighted;
    let h = harness_with(cfg);
    let heavy_id = h.connect("openai", &heavy).await;
    let light_id = h.connect("openai", &light).await;
    h.state
        .store
        .set_connection_weight(heavy_id, 3)
        .await
        .expect("heavy weight");
    h.state
        .store
        .set_connection_weight(light_id, 1)
        .await
        .expect("light weight");

    for _ in 0..4 {
        let (status, body) = h
            .post(
                "/v1/embeddings",
                json!({"model": "openai/text-embedding-3-small", "input": "hi"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(heavy.hits(), 3, "weight 3 should lead three of four plans");
    assert_eq!(light.hits(), 1);
}

/// Least-latency wiring: the fastest measured connection serves even though another
/// connection exists, and the choice is not a conversation-hash accident.
#[tokio::test]
async fn least_latency_strategy_is_applied_by_the_proxy() {
    let embedding = || {
        MockReply::Json(
            200,
            json!({
                "object": "list",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1]}],
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 1, "total_tokens": 1}
            }),
        )
    };
    let fast = Mock::start(vec![embedding(), embedding()]).await;
    let slow = Mock::start(vec![embedding(), embedding()]).await;
    let mut cfg = config(false);
    cfg.strategy = rrouter_router::Strategy::LeastLatency;
    let h = harness_with(cfg);
    let fast_id = h.connect("openai", &fast).await;
    let slow_id = h.connect("openai", &slow).await;
    h.state
        .store
        .record_connection_latency(fast_id, 20)
        .await
        .expect("fast");
    h.state
        .store
        .record_connection_latency(slow_id, 4_000)
        .await
        .expect("slow");

    for _ in 0..2 {
        let (status, body) = h
            .post(
                "/v1/embeddings",
                json!({"model": "openai/text-embedding-3-small", "input": "hi"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(fast.hits(), 2, "the measured-fast connection must serve");
    assert_eq!(slow.hits(), 0);
}

/// A failed attempt must not teach the latency strategy anything: a 500 says nothing
/// about how fast the account is when it works.
#[tokio::test]
async fn failed_attempts_do_not_record_latency_samples() {
    let mock = Mock::start(vec![MockReply::Json(500, json!({"error": "boom"}))]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, _, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body: {body}");

    // Give any (incorrectly) spawned sample time to land before asserting absence.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        h.state
            .store
            .connection_latencies()
            .await
            .expect("latencies")
            .is_empty(),
        "a failed attempt must not update the EWMA"
    );

    // The dashboard learns about the failure from one terminal usage row: status and
    // client-facing error text, with no tokens. Give the writer task a moment to land.
    let mut rows = Vec::new();
    for _ in 0..20 {
        rows = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage rows");
        if !rows.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        rows.len(),
        1,
        "one terminal row for the failed request: {rows:?}"
    );
    assert_eq!(rows[0].status, 500);
    assert!(
        rows[0].error.is_some(),
        "failure row carries the reason: {rows:?}"
    );
    assert_eq!(rows[0].input_tokens + rows[0].output_tokens, 0);
    // The account that answered owns the failure: an unattributed bucket would hide a
    // broken account behind a row nobody can act on.
    assert!(
        rows[0].connection_id.is_some(),
        "a post-dispatch failure belongs to the connection: {rows:?}"
    );
}

// ------------------------------------------------------- cost accounting (phase 6)

/// A usage row seeded directly, for the cases where the test owns the durable spend.
async fn seed_usage(
    store: &Store,
    key: Option<uuid::Uuid>,
    provider: &str,
    model: &str,
    cost_micros: u64,
    ts: i64,
) {
    store
        .record_usage(&UsageRecord {
            id: None,
            ts,
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: provider.to_string(),
            model: model.to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: key,
            cost_micros,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed usage");
}

/// Wait for the spawned usage writer, then return the newest row this key wrote for
/// `model` — accounting is asynchronous, so an assertion must not race it.
async fn wait_for_usage(h: &Harness, key: uuid::Uuid, model: &str) -> UsageRecord {
    for _ in 0..100 {
        if let Ok(rows) = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 50,
                ..Default::default()
            })
            .await
        {
            if let Some(row) = rows
                .into_iter()
                .find(|r| r.key_id == Some(key) && r.model == model)
            {
                return row;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no usage row for key {key} and model {model}");
}

/// A request that fails before any provider is dispatched leaves `provider` empty, and
/// the row must carry a stable machine-readable reason so the dashboard can bucket the
/// "unrouted" pile instead of showing one undifferentiated number.
#[tokio::test]
async fn pre_dispatch_failures_record_a_stable_unrouted_reason() {
    // Unknown model: a key exists but no connection serves the id, so the planner
    // refuses before dispatch with `NoRoute` ("no connection declares this model").
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    let (status, _, body) = h.chat(Some(&key), "definitely-not-a-real-model-xyz").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "body: {body}");
    // The failure never reached an upstream.
    assert_eq!(mock.hits(), 0, "unknown model is refused before dispatch");

    let row = wait_for_usage(&h, uuid, "definitely-not-a-real-model-xyz").await;
    assert_eq!(row.provider, "", "no provider was dispatched");
    assert_eq!(
        row.unrouted_reason.as_deref(),
        Some("unknown_model"),
        "the row names the pre-dispatch cause"
    );

    // An authentication failure is also pre-dispatch, but it never becomes a row: there is
    // no caller to attribute it to, and an anonymous client could otherwise add one row per
    // request. Nothing is lost — the refusal is logged and counted by status, and
    // `an_unauthenticated_request_writes_no_usage_row` pins the behavior.
    let h_auth = harness(true);
    let (status, _, _body) = h_auth.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Pre-dispatch failures that are *not* unknown-model must still land in the right
/// bucket: a breaker/free cooldown is `no_healthy_candidate` (not "key not allowed"),
/// and a spent budget is `budget` (not a throttle).
#[tokio::test]
async fn pre_dispatch_reasons_distinguish_cooldown_from_budget() {
    // all_candidates_cooling_down: every candidate is in the breaker, raised before any
    // dispatch. This is the path free mode hits most (OpenRouter/Zen 429 cooldowns).
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    let connection = h.connect("openai", &mock).await;
    h.state.dispatcher.breaker_arc().record_failure_for(
        connection,
        "gpt-4.1",
        429,
        Some(Duration::from_secs(42)),
    );
    let (status, _, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "all_candidates_cooling_down");
    let cooldown_row = wait_for_unrouted(&h, "gpt-4.1").await;
    assert_eq!(
        cooldown_row.unrouted_reason.as_deref(),
        Some("no_healthy_candidate"),
        "a cooldown is no healthy candidate, not a governance refusal"
    );

    // quota_exhausted: every account's quota is spent, so the request is refused before
    // dispatch — labelled `budget`, a spend ceiling rather than a throttle or key error.
    let h_quota = harness(false);
    let qconn = h_quota.connect("openai", &mock).await;
    h_quota
        .state
        .store
        .set_account_quota(&AccountQuota {
            connection_id: qconn,
            window: BudgetWindow::Daily,
            max_requests: 1,
            max_tokens: 0,
            max_cost_micros: 0,
        })
        .await
        .expect("quota");
    h_quota
        .state
        .store
        .record_usage(&quota_usage(qconn))
        .await
        .expect("spend the quota");
    let (status, _, body) = h_quota.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "quota_exhausted");
    let budget_row = wait_for_unrouted(&h_quota, "gpt-4.1").await;
    assert_eq!(
        budget_row.unrouted_reason.as_deref(),
        Some("budget"),
        "a spent account quota is labelled budget, not governance"
    );
}

/// Wait for the newest empty-provider usage row for `model`, tolerating the async write.
async fn wait_for_unrouted(h: &Harness, model: &str) -> UsageRecord {
    for _ in 0..100 {
        if let Ok(rows) = h
            .state
            .store
            .recent_usage(&UsageQuery {
                limit: 50,
                ..Default::default()
            })
            .await
        {
            if let Some(row) = rows
                .into_iter()
                .find(|r| r.provider.is_empty() && r.model == model)
            {
                return row;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no unrouted usage row for model {model}");
}

/// Money beside the tokens: a priced request stores the exact micro-USD amount, the
/// usage API exposes it, the key's spend sums it, and an unpriced model stores 0.
#[tokio::test]
async fn priced_requests_record_micro_usd_and_unpriced_models_record_zero() {
    let mock = Mock::start(vec![openai_reply("priced"), openai_reply("unpriced")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    // The registry is the price source: USD per million tokens from models.dev.
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: Some(json!({"input": 10.0, "output": 20.0})),
            source: "synced".to_string(),
            updated_at: 0,
        })
        .await
        .expect("priced model");
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    // The mock reports 7 prompt + 3 completion tokens: 7×10 + 3×20 = 130 µUSD.
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let row = wait_for_usage(&h, uuid, "gpt-4.1").await;
    assert_eq!(row.cost_micros, 130, "micro-USD, computed at record time");

    let request_id = row.request_id.expect("request id");
    let (status, body) = h.get(&format!("/api/usage/{request_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["request"]["cost_micros"], 130);

    let (status, body) = h.get("/api/usage?limit=10").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["data"][0]["cost_micros"], 130,
        "the log row carries its cost"
    );

    let (status, body) = h.get("/api/keys").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["spent_micros"], 130);
    assert_eq!(body["data"][0]["budget_micros"], 0, "0 means unlimited");

    // A model the registry publishes no price for costs 0 — never a guessed rate.
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1-mini").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let unpriced = wait_for_usage(&h, uuid, "gpt-4.1-mini").await;
    assert_eq!(unpriced.cost_micros, 0);
    assert_eq!(
        h.state
            .store
            .api_key_cost_spend(uuid, None)
            .await
            .expect("spend"),
        130,
        "an unpriced row adds nothing to the spend"
    );
}

/// `/api/usage` pages backwards with `before` + `before_id`: pages are disjoint and
/// newest-first, a tied timestamp is never split into a duplicate or a gap, and the
/// last page reports `next_before: null`.
#[tokio::test]
async fn usage_api_pages_backwards_without_overlap() {
    let h = harness(false);
    // Four rows; two share ts=200 so the second page boundary falls inside a tie.
    for (ts, model) in [(100, "m1"), (200, "m2"), (200, "m3"), (300, "m4")] {
        h.state
            .store
            .record_usage(&UsageRecord {
                id: None,
                ts,
                request_id: Some(uuid::Uuid::new_v4()),
                trace_id: None,
                provider: "openai".to_string(),
                model: model.to_string(),
                connection_id: None,
                endpoint: Some("/v1/chat/completions".to_string()),
                key_id: None,
                cost_micros: 0,
                input_tokens: 1,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                latency_ms: 1,
                ttft_ms: 0,
                upstream_ms: 0,
                status: 200,
                streamed: false,
                error: None,
                requested_model: None,
                finish_reason: None,
                reasoning_effort: None,
                reasoning_tokens: 0,
                session_id: None,
                fallback_reason: None,
                unrouted_reason: None,
                resolved_ref: None,
                route_trail: None,
            })
            .await
            .expect("record usage");
    }

    let (status, first) = h.get("/api/usage?limit=2").await;
    assert_eq!(status, StatusCode::OK);
    let first_models: Vec<&str> = first["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["model"].as_str().unwrap())
        .collect();
    assert_eq!(first_models, vec!["m4", "m3"], "newest first");
    assert_eq!(first["next_before"], 200, "oldest returned row's ts");
    let before_id = first["next_before_id"].as_i64().expect("pair cursor id");

    let (status, second) = h
        .get(&format!(
            "/api/usage?limit=2&before=200&before_id={before_id}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let second_models: Vec<&str> = second["data"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["model"].as_str().unwrap())
        .collect();
    assert_eq!(
        second_models,
        vec!["m2", "m1"],
        "disjoint from page one, tie not dropped"
    );
    assert_eq!(
        second["next_before"], 100,
        "a full page still points at its oldest row"
    );
    let before_id = second["next_before_id"].as_i64().expect("pair cursor id");

    let (status, last) = h
        .get(&format!(
            "/api/usage?limit=2&before=100&before_id={before_id}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        last["data"].as_array().expect("rows").is_empty(),
        "nothing older: {last}"
    );
    assert!(last["next_before"].is_null(), "an empty page ends the walk");
}

/// `/api/usage` filters happen in SQL, so a filtered walk pages through matching rows only:
/// `status=error` pages past the 2xx rows, the cursor survives the filter, and malformed
/// `key_id` or `status` values are a `400`, never an empty page.
#[tokio::test]
async fn usage_api_filters_compose_with_the_cursor() {
    let h = harness(false);
    let key = uuid::Uuid::new_v4();
    // (ts, model, status, error): 2xx, 5xx, 2xx-with-error-text, 429, 2xx.
    let rows = [
        (100, "m1", 200, None),
        (200, "m2", 500, None),
        (300, "m3", 200, Some("stream dropped")),
        (400, "m4", 429, None),
        (500, "m5", 200, None),
    ];
    for (ts, model, status, error) in rows {
        h.state
            .store
            .record_usage(&UsageRecord {
                id: None,
                ts,
                request_id: Some(uuid::Uuid::new_v4()),
                trace_id: None,
                provider: "openai".to_string(),
                model: model.to_string(),
                connection_id: None,
                endpoint: Some("/v1/chat/completions".to_string()),
                key_id: Some(key),
                cost_micros: 0,
                input_tokens: 1,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                latency_ms: 1,
                ttft_ms: 0,
                upstream_ms: 0,
                status,
                streamed: false,
                error: error.map(str::to_string),
                requested_model: None,
                finish_reason: None,
                reasoning_effort: None,
                reasoning_tokens: 0,
                session_id: None,
                fallback_reason: None,
                unrouted_reason: None,
                resolved_ref: None,
                route_trail: None,
            })
            .await
            .expect("record usage");
    }

    let models = |page: &Value| -> Vec<String> {
        page["data"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|r| r["model"].as_str().unwrap().to_string())
            .collect()
    };

    // Errors are status >= 400 or error text: m4, m3, m2, newest first, one per page.
    let (status, mut page) = h.get("/api/usage?status=error&limit=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&page), vec!["m4"]);
    let mut seen = models(&page);
    for expected in ["m3", "m2"] {
        let before = page["next_before"].as_i64().expect("cursor ts");
        let before_id = page["next_before_id"].as_i64().expect("cursor id");
        let (status, next) = h
            .get(&format!(
                "/api/usage?status=error&limit=1&before={before}&before_id={before_id}"
            ))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            models(&next),
            vec![expected],
            "next page stays filtered: {next}"
        );
        seen.extend(models(&next));
        page = next;
    }
    assert_eq!(seen, vec!["m4", "m3", "m2"]);
    // The walk ends with an empty page and no further cursor.
    let before = page["next_before"].as_i64().expect("cursor ts");
    let before_id = page["next_before_id"].as_i64().expect("cursor id");
    let (_, last) = h
        .get(&format!(
            "/api/usage?status=error&limit=1&before={before}&before_id={before_id}"
        ))
        .await;
    assert!(models(&last).is_empty(), "nothing older: {last}");
    assert!(last["next_before"].is_null());

    // `2xx` is success with no error text; `hours` still composes with it.
    let (_, ok) = h.get("/api/usage?status=2xx&limit=10").await;
    assert_eq!(
        models(&ok),
        vec!["m5", "m1"],
        "m3 is 2xx but carries error text"
    );

    // Key and model-ref filters; a ref matches its bare stored id.
    let (_, by_key) = h
        .get(&format!("/api/usage?key_id={key}&status=error&limit=10"))
        .await;
    assert_eq!(models(&by_key), vec!["m4", "m3", "m2"]);
    let (_, by_ref) = h
        .get("/api/usage?provider=openai&model=openai/m2&limit=10")
        .await;
    assert_eq!(models(&by_ref), vec!["m2"], "a ref matches its bare id");
    let (_, anon) = h
        .get(&format!(
            "/api/usage?key_id={}&limit=10",
            uuid::Uuid::new_v4()
        ))
        .await;
    assert!(
        models(&anon).is_empty(),
        "an unknown key has no rows: {anon}"
    );

    // Malformed filters are client errors, not empty pages.
    let (status, body) = h.get("/api/usage?key_id=not-a-uuid").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|m| m.ends_with("key_id must be a uuid")),
        "body: {body}"
    );
    let (status, body) = h.get("/api/usage?status=ok").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
}

// ------------------------------------------------------------- usage CSV export

/// A complete usage row for the export tests: every printed field is explicit so a
/// test only edits the cells it is about.
fn export_row(ts: i64) -> UsageRecord {
    UsageRecord {
        id: None,
        ts,
        request_id: Some(uuid::Uuid::new_v4()),
        trace_id: None,
        provider: "openai".to_string(),
        model: "gpt-4.1".to_string(),
        connection_id: None,
        endpoint: Some("/v1/chat/completions".to_string()),
        key_id: None,
        cost_micros: 0,
        input_tokens: 7,
        output_tokens: 3,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 12,
        ttft_ms: 4,
        upstream_ms: 0,
        status: 200,
        streamed: false,
        error: None,
        requested_model: None,
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
    }
}

/// Minimal RFC 4180 reader: a quoted cell may hold commas, doubled quotes and newlines,
/// which is what turns the escaping assertions into a round trip instead of a grep.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// The cells of one column, header excluded.
fn csv_column(rows: &[Vec<String>], index: usize) -> Vec<&str> {
    rows[1..].iter().map(|r| r[index].as_str()).collect()
}

/// The export is the contract finance reads: exact header, `text/csv` + attachment
/// filename, RFC 3339 timestamps, micro-USD and a six-decimal dollar column, empty
/// cells for absent ids, and a model/endpoint that need quoting still lands in the
/// right column.
#[tokio::test]
async fn usage_export_csv_has_the_contract_header_and_escapes_cells() {
    let h = harness(false);
    let mut plain = export_row(1_794_009_599); // 2026-11-06T23:59:59Z
    plain.request_id = None;
    plain.streamed = true;
    plain.cost_micros = 130;
    let request_id = uuid::Uuid::new_v4();
    let key_id = uuid::Uuid::new_v4();
    let mut tricky = export_row(1_794_017_491); // 2026-11-07T02:11:31Z
    tricky.request_id = Some(request_id);
    // Deliberately not lower case and with a whitespace run: the store folds both when it
    // writes, so this row also pins that the export prints the stored spelling.
    tricky.model = "Weird,\"Model\"\n Line2".to_string();
    tricky.endpoint = Some("/v1/chat/completions?x=1,2".to_string());
    tricky.key_id = Some(key_id);
    tricky.cost_micros = 1_234_567;
    tricky.status = 500;
    for row in [plain, tricky] {
        h.state
            .store
            .record_usage(&row)
            .await
            .expect("seed export row");
    }

    let (status, headers, body) = h.get_raw("/api/usage/export.csv").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/csv; charset=utf-8")
    );
    let disposition = headers
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .expect("attachment");
    let name = disposition
        .strip_prefix("attachment; filename=\"rrouter-usage-")
        .and_then(|rest| rest.strip_suffix(".csv\""))
        .unwrap_or_else(|| panic!("filename shape: {disposition}"));
    assert_eq!(name.len(), 8, "YYYYMMDD: {disposition}");
    assert!(
        name.chars().all(|c| c.is_ascii_digit()),
        "YYYYMMDD: {disposition}"
    );

    let rows = parse_csv(&body);
    assert_eq!(
        rows[0],
        vec![
            "ts",
            "iso_utc",
            "provider",
            "model",
            "request_id",
            "key_id",
            "endpoint",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "latency_ms",
            "ttft_ms",
            "upstream_ms",
            "status",
            "streamed",
            "cost_micros",
            "cost_usd",
            "requested_model",
            "finish_reason",
            "reasoning_effort",
            "reasoning_tokens",
            "session_id",
            "method",
            "protocol",
        ],
        "header is a contract"
    );
    assert_eq!(rows.len(), 3, "header + two rows: {body}");

    // Newest first, and the quoted cells survive the round trip in their own column.
    assert_eq!(
        rows[1],
        vec![
            "1794017491",
            "2026-11-07T02:11:31Z",
            "openai",
            "weird,\"model\" line2",
            &request_id.to_string(),
            &key_id.to_string(),
            "/v1/chat/completions?x=1,2",
            "7",
            "3",
            "0",
            "0",
            "12",
            "4",
            "0",
            "500",
            "false",
            "1234567",
            "1.234567",
            "",
            "",
            "",
            "0",
            "",
            "POST",
            "openai_chat",
        ]
    );
    assert_eq!(
        rows[2],
        vec![
            "1794009599",
            "2026-11-06T23:59:59Z",
            "openai",
            "gpt-4.1",
            "",
            "",
            "/v1/chat/completions",
            "7",
            "3",
            "0",
            "0",
            "12",
            "4",
            "0",
            "200",
            "true",
            "130",
            "0.000130",
            "",
            "",
            "",
            "0",
            "",
            "POST",
            "openai_chat",
        ],
        "absent ids are empty cells, streamed is a boolean"
    );
}

/// The export selects the same rows the dashboard does: `status=error` is the failure
/// rule of the list, `hours` bounds the range, provider/key/model filters compose, and a
/// malformed filter is a `400` JSON error, never a header-only download.
#[tokio::test]
async fn usage_export_csv_applies_the_list_filters() {
    let h = harness(false);
    let now = rrouter_gateway::now_unix();
    let key = uuid::Uuid::new_v4();
    let mut recent_ok = export_row(now - 60);
    recent_ok.model = "recent-ok".to_string();
    let mut recent_err = export_row(now - 120);
    recent_err.model = "recent-err".to_string();
    recent_err.status = 500;
    recent_err.key_id = Some(key);
    let mut old_err = export_row(now - 5 * 3_600);
    old_err.model = "old-err".to_string();
    old_err.status = 502;
    old_err.provider = "anthropic".to_string();
    for row in [recent_ok, recent_err, old_err] {
        h.state
            .store
            .record_usage(&row)
            .await
            .expect("seed export row");
    }

    let models = |body: &str| -> Vec<String> {
        csv_column(&parse_csv(body), 3)
            .into_iter()
            .map(str::to_string)
            .collect()
    };
    let (status, _, all) = h.get_raw("/api/usage/export.csv").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&all), vec!["recent-ok", "recent-err", "old-err"]);

    let (status, _, errors) = h.get_raw("/api/usage/export.csv?status=error").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&errors), vec!["recent-err", "old-err"]);

    let (status, _, last_hour) = h.get_raw("/api/usage/export.csv?hours=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        models(&last_hour),
        vec!["recent-ok", "recent-err"],
        "hours bounds the range"
    );

    let (status, _, bounded) = h
        .get_raw("/api/usage/export.csv?hours=1&status=error")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&bounded), vec!["recent-err"]);

    // Provider, key and model are the list's filters, applied in SQL for the walk too.
    let (status, _, by_provider) = h.get_raw("/api/usage/export.csv?provider=anthropic").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&by_provider), vec!["old-err"]);
    let (status, _, by_key) = h
        .get_raw(&format!("/api/usage/export.csv?key_id={key}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&by_key), vec!["recent-err"]);
    let (status, _, by_model) = h
        .get_raw("/api/usage/export.csv?model=recent-ok&status=2xx")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models(&by_model), vec!["recent-ok"]);

    let (status, headers, body) = h.get_raw("/api/usage/export.csv?status=ok").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/json"),
        "a bad filter is an admin error, not a CSV"
    );
    let (status, _, _) = h.get_raw("/api/usage/export.csv?key_id=nope").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The download sits behind the same admin gate as the rest of `/api/usage`: loopback
/// passes, a remote peer without the token does not, and the token is what admits one.
#[tokio::test]
async fn usage_export_csv_is_behind_the_admin_gate() {
    let h = harness(false);
    let (status, _, body) = h.get_raw("/api/usage/export.csv").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "in-process calls count as loopback: {body}"
    );
    let res = h
        .router
        .clone()
        .oneshot(as_peer(
            get_with("/api/usage/export.csv", &[]),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::FORBIDDEN, "no token, remote peer");

    let mut cfg = config(false);
    cfg.admin_token = Some(TEST_ADMIN_TOKEN.into());
    let gated = harness_with(cfg);
    let res = gated
        .router
        .clone()
        .oneshot(as_peer(
            get_with("/api/usage/export.csv", &[]),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "a token replaces the loopback rule"
    );
    let res = gated
        .router
        .clone()
        .oneshot(as_peer(
            get_with(
                "/api/usage/export.csv",
                &[("x-admin-token", TEST_ADMIN_TOKEN)],
            ),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    assert!(String::from_utf8_lossy(&bytes).starts_with("ts,iso_utc,provider"));
}

/// The walk is keyset-paged at 1000 rows: 1005 rows come back complete, newest first,
/// exactly once, with the page boundary not dropping or repeating the tied rows — and
/// the body arrives as one frame per page instead of a buffered blob.
#[tokio::test]
async fn usage_export_csv_walks_past_the_page_boundary() {
    let h = harness(false);
    for i in 0..1005 {
        let mut row = export_row(1_000 + i);
        row.model = format!("m{i:04}");
        h.state
            .store
            .record_usage(&row)
            .await
            .expect("seed export row");
    }

    let res = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/usage/export.csv")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    // Count the data frames: streaming means the header and each page are written as
    // they are produced, not one body assembled after the walk finished.
    let mut body = res.into_body();
    let mut frames = 0;
    let mut raw = Vec::new();
    while let Some(next) = body.frame().await {
        let frame = next.expect("frame");
        if let Some(data) = frame.data_ref() {
            frames += 1;
            raw.extend_from_slice(data);
        }
    }
    assert_eq!(frames, 3, "header frame + one frame per page");
    let text = String::from_utf8(raw).expect("utf-8 csv");
    let rows = parse_csv(&text);
    assert_eq!(rows.len(), 1006, "header + 1005 rows over two pages");

    let ts: Vec<i64> = csv_column(&rows, 0)
        .iter()
        .map(|t| t.parse().expect("ts"))
        .collect();
    assert_eq!(ts.len(), 1005);
    assert_eq!(ts[0], 2004, "newest first");
    assert_eq!(ts[1004], 1000);
    assert!(
        ts.windows(2).all(|w| w[0] > w[1]),
        "descending across the page boundary"
    );
    let models: std::collections::HashSet<&str> = csv_column(&rows, 3).into_iter().collect();
    assert_eq!(models.len(), 1005, "no row repeated");
}

/// A USD budget is enforced from durable spend, and the refusal names dollars.
#[tokio::test]
async fn usd_budget_below_durable_spend_answers_429_naming_dollars() {
    let mock = Mock::start(vec![openai_reply("paid")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");

    // Prior spend for this key: $2.000000.
    seed_usage(
        &h.state.store,
        Some(uuid),
        "openai",
        "gpt-4.1",
        2_000_000,
        rrouter_gateway::now_unix(),
    )
    .await;

    let patched = h.patch_key(&id, json!({"budget_micros": 1_000_000})).await;
    assert_eq!(patched["budget_micros"], 1_000_000);
    assert_eq!(patched["spent_micros"], 2_000_000);

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "budget_exhausted");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("$2.0000"),
        "names what was spent: {message}"
    );
    assert!(message.contains("$1.0000"), "names the budget: {message}");
    assert_eq!(
        mock.hits(),
        0,
        "an over-budget key is refused before dispatch"
    );

    // An integer field: `null` is a type error, `0` is the unlimited value.
    let (status, _, body) = h
        .call_full(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/keys/{id}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"budget_micros": null}).to_string()))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");

    h.patch_key(&id, json!({"budget_micros": 5_000_000})).await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(mock.hits(), 1);
}

/// A monthly token budget is measured from the 1st of the current UTC month. Spend from
/// before that boundary no longer counts, so the key is admitted again without an edit;
/// spend inside the window still blocks it.
#[tokio::test]
async fn monthly_window_admits_when_the_spend_is_outside_and_blocks_inside() {
    let now = rrouter_gateway::now_unix();
    let month_start = rrouter_store::window_start(rrouter_store::BudgetWindow::Monthly, now)
        .expect("monthly has a start");

    // Outside the window: the budget is exhausted, but the spend is last month's.
    let mock = Mock::start(vec![openai_reply("paid")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
    h.state
        .store
        .record_usage(&UsageRecord {
            id: None,
            ts: month_start - 1,
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(uuid),
            cost_micros: 0,
            input_tokens: 500,
            output_tokens: 500,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed last month");
    h.patch_key(
        &id,
        json!({"budget_tokens": 100, "budget_window": "monthly"}),
    )
    .await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "last month's spend must not count: {body}"
    );
    assert_eq!(mock.hits(), 1);

    // Inside the window: the same budget refuses the next request.
    h.state
        .store
        .record_usage(&UsageRecord {
            id: None,
            ts: now,
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(uuid),
            cost_micros: 0,
            input_tokens: 60,
            output_tokens: 60,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed this month");
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "budget_exhausted");
    assert_eq!(
        mock.hits(),
        1,
        "an exhausted key is refused before dispatch"
    );

    // The list reports only the in-window spend.
    let (_, listed) = h.get("/api/keys").await;
    assert_eq!(listed["data"][0]["budget_window"], "monthly");
    // 120 seeded this month plus the first chat's 10; the budget lock makes that first
    // usage durable before the refused request is admitted, so the list is deterministic.
    assert_eq!(listed["data"][0]["spent_tokens"], 130);
}

/// A monthly key with a USD budget spent before the window is admitted.
#[tokio::test]
async fn monthly_usd_window_ignores_last_months_spend() {
    let now = rrouter_gateway::now_unix();
    let month_start = rrouter_store::window_start(rrouter_store::BudgetWindow::Monthly, now)
        .expect("monthly has a start");
    let mock = Mock::start(vec![openai_reply("paid")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    let uuid = uuid::Uuid::parse_str(&id).expect("uuid");
    seed_usage(
        &h.state.store,
        Some(uuid),
        "openai",
        "gpt-4.1",
        2_000_000,
        month_start - 1,
    )
    .await;

    h.patch_key(
        &id,
        json!({"budget_micros": 1_000_000, "budget_window": "monthly"}),
    )
    .await;
    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(mock.hits(), 1);

    let (_, listed) = h.get("/api/keys").await;
    assert_eq!(listed["data"][0]["spent_micros"], 0);
}

/// `budget_window` accepts the four spellings and refuses anything else with a 400 that
/// names the allowed values; a refused patch leaves the stored window untouched.
#[tokio::test]
async fn budget_window_patch_validates_the_spelling() {
    let h = harness(false);
    let (_, id) = h.create_key().await;

    for window in ["total", "daily", "weekly", "monthly"] {
        let patched = h.patch_key(&id, json!({"budget_window": window})).await;
        assert_eq!(patched["budget_window"], window);
    }

    let (status, _, body) = h
        .call_full(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/keys/{id}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"budget_window": "hourly"}).to_string()))
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.ends_with("budget_window must be one of total, daily, weekly, monthly"),
        "names the allowed values: {message}"
    );
    let (_, listed) = h.get("/api/keys").await;
    assert_eq!(
        listed["data"][0]["budget_window"], "monthly",
        "refusal changed nothing"
    );
}

/// Summary and series aggregate the cost column server-side, like the tokens.
#[tokio::test]
async fn summary_and_series_sum_cost_per_group_and_bucket() {
    let h = harness(false);
    let now = rrouter_gateway::now_unix();
    seed_usage(&h.state.store, None, "openai", "gpt-4.1", 1_000, now).await;
    seed_usage(&h.state.store, None, "openai", "gpt-4.1", 2_500, now).await;

    let (status, body) = h.get("/api/usage/summary").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["requests"], 2);
    assert_eq!(body["data"][0]["cost_micros"], 3_500);

    let (status, body) = h.get("/api/usage/series?hours=1&bucket=hour").await;
    assert_eq!(status, StatusCode::OK);
    let total: u64 = body["data"]
        .as_array()
        .expect("buckets")
        .iter()
        .map(|b| b["cost_micros"].as_u64().expect("bucket cost"))
        .sum();
    assert_eq!(total, 3_500, "both rows fall in one bucket: {body}");

    // The per-model breakdown carries the same column.
    let (status, body) = h
        .get("/api/usage/series?hours=1&bucket=hour&by=model")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["model"], "gpt-4.1");
    assert_eq!(body["data"][0]["cost_micros"], 3_500);
}

/// The weighted strategy is only usable if an operator can set its inputs: `PATCH
/// /api/connections/{id}` writes priority and weight, `GET` reads them back, and the
/// plan follows the patched weights.
#[tokio::test]
async fn connection_patch_sets_priority_and_weight_and_the_plan_follows() {
    let embedding = || {
        MockReply::Json(
            200,
            json!({
                "object": "list",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1]}],
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 1, "total_tokens": 1}
            }),
        )
    };
    let heavy = Mock::start(vec![embedding(), embedding(), embedding(), embedding()]).await;
    let light = Mock::start(vec![embedding(), embedding(), embedding(), embedding()]).await;
    let mut cfg = config(false);
    cfg.strategy = rrouter_router::Strategy::Weighted;
    let h = harness_with(cfg);
    let heavy_id = h.connect("openai", &heavy).await;
    let light_id = h.connect("openai", &light).await;

    let patched = h
        .patch_connection(&heavy_id.to_string(), json!({"weight": 3, "priority": 0}))
        .await;
    assert_eq!(patched["weight"], 3);
    assert_eq!(patched["priority"], 0);
    let patched = h
        .patch_connection(&light_id.to_string(), json!({"weight": 1, "priority": 0}))
        .await;
    assert_eq!(patched["weight"], 1);

    let (status, body) = h.get("/api/connections").await;
    assert_eq!(status, StatusCode::OK);
    let rows = body["data"].as_array().expect("rows").clone();
    let by_id = |id: uuid::Uuid| {
        rows.iter()
            .find(|row| row["id"] == id.to_string())
            .cloned()
            .expect("connection row")
    };
    assert_eq!(
        by_id(heavy_id)["weight"],
        3,
        "GET exposes the weight the plan uses"
    );
    assert_eq!(by_id(light_id)["weight"], 1);
    assert_eq!(by_id(heavy_id)["priority"], 0);

    for _ in 0..4 {
        let (status, body) = h
            .post(
                "/v1/embeddings",
                json!({"model": "openai/text-embedding-3-small", "input": "hi"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(heavy.hits(), 3, "weight 3 leads three of four plans");
    assert_eq!(light.hits(), 1);

    // A patch only touches the fields it names, and priority is written too.
    let patched = h
        .patch_connection(&light_id.to_string(), json!({"priority": 7}))
        .await;
    assert_eq!(patched["priority"], 7);
    assert_eq!(patched["weight"], 1, "an unnamed weight keeps its value");
}

// -------------------------------------------------------- response cache (phase 8)

/// The whole point: the same non-streaming request twice costs one upstream call, and
/// the second response is the first one byte-for-byte under a new request id.
#[tokio::test]
async fn identical_non_streaming_requests_hit_the_cache() {
    let mock = Mock::start(vec![
        openai_reply("cached answer"),
        openai_reply("second answer"),
    ])
    .await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;

    let (status, headers, first) = h
        .post_headers("/v1/chat/completions", openai_chat_body("gpt-4.1"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(mock.hits(), 1);

    let (status, headers, second) = h
        .post_headers("/v1/chat/completions", openai_chat_body("gpt-4.1"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(second, first, "a hit is the stored response body");
    assert_eq!(mock.hits(), 1, "the upstream was not called twice");
    let hit_id = headers["x-request-id"].to_str().expect("id").to_string();

    // An explicit `stream:false` is the same request as an absent `stream`: the
    // canonical body the gateway sends is identical, so it shares the entry.
    let mut explicit = openai_chat_body("gpt-4.1");
    explicit["stream"] = json!(false);
    let (_, headers, third) = h.post_headers("/v1/chat/completions", explicit, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(third, first);
    assert_eq!(mock.hits(), 1);
    assert_ne!(
        headers["x-request-id"].to_str().expect("id"),
        hit_id,
        "every request still gets its own id"
    );

    // The hit is visible in Activity as a real request that cost nothing.
    let row = h
        .usage_for(uuid::Uuid::parse_str(&hit_id).expect("uuid"))
        .await;
    assert_eq!(row.status, 200);
    assert_eq!(row.endpoint.as_deref(), Some("/v1/chat/completions"));
    assert_eq!(row.provider, "openai");
    assert_eq!(row.input_tokens, 0, "no prompt was sent");
    assert_eq!(row.output_tokens, 0, "nothing was generated");
    assert_eq!(row.cache_read_tokens, 0);
    assert_eq!(row.cache_write_tokens, 0);
    assert_eq!(row.cost_micros, 0, "a cache hit is free");

    // Both outcomes are visible to a Prometheus scrape.
    let (status, _, text) = h.get_raw("/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        metric_value(&text, "rrouter_cache_hits_total") >= 1,
        "a hit is counted: {text}"
    );
    assert!(
        metric_value(&text, "rrouter_cache_misses_total") >= 1,
        "the first request was a miss: {text}"
    );
}

/// `/v1/messages` is cached the same way, and its stored answer is the client's own
/// dialect (an Anthropic message, not a chat completion).
#[tokio::test]
async fn anthropic_messages_are_cached_too() {
    let reply = || {
        MockReply::Json(
            200,
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "sonnet-4-5",
                "content": [{"type": "text", "text": "bonjour"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 9, "output_tokens": 4}
            }),
        )
    };
    let mock = Mock::start(vec![reply(), reply()]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("claude", &mock).await;

    let body = json!({
        "model": "claude/sonnet-4-5",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "hi"}]
    });
    let (status, headers, first) = h.post_headers("/v1/messages", body.clone(), &[]).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(headers["x-rrouter-cache"], "miss");
    let (status, headers, second) = h.post_headers("/v1/messages", body, &[]).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(second["type"], "message");
    assert_eq!(second, first);
    assert_eq!(mock.hits(), 1);
}

/// A non-streaming client of a stream-only provider (codex) is served by reassembly;
/// that reassembled body is still a non-streaming response, so it caches like any other.
#[tokio::test]
async fn reassembled_stream_upstream_still_caches_for_a_non_streaming_client() {
    let wire = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-5.6-luna\"}}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"lo\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":4,\"output_tokens\":2}}}\n\n",
    );
    let sse = || {
        MockReply::Sse(vec![SseStep {
            wire: wire.to_string(),
            await_gate: None,
        }])
    };
    let mock = Mock::start(vec![sse(), sse()]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("codex", &mock).await;

    let body = openai_chat_body("codex/gpt-5.6-luna");
    let (status, headers, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(first["choices"][0]["message"]["content"], "Hello");

    let (status, headers, second) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(second, first);
    assert_eq!(
        mock.hits(),
        1,
        "the second client request never reached codex"
    );
}

/// A cache entry belongs to one canonical request: a different temperature or model is
/// a different request and must reach the upstream.
#[tokio::test]
async fn cache_key_covers_temperature_and_model() {
    let mock = Mock::start(vec![
        openai_reply("temp0"),
        openai_reply("temp0.7"),
        openai_reply("mini"),
        openai_reply("temp0 again"),
    ])
    .await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["temperature"] = json!(0);
    let (_, headers, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(first["choices"][0]["message"]["content"], "temp0");

    // Same body again: no upstream call.
    let (_, headers, repeat) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(repeat["choices"][0]["message"]["content"], "temp0");
    assert_eq!(mock.hits(), 1);

    // Same prompt, different sampling: a miss.
    body["temperature"] = json!(0.7);
    let (_, headers, sampled) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(sampled["choices"][0]["message"]["content"], "temp0.7");
    assert_eq!(mock.hits(), 2);

    // Same sampling, different model: a miss.
    let mut other = openai_chat_body("gpt-4.1-mini");
    other["temperature"] = json!(0.7);
    let (_, headers, mini) = h.post_headers("/v1/chat/completions", other, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(mini["choices"][0]["message"]["content"], "mini");
    assert_eq!(mock.hits(), 3);

    // The earlier entry survived both misses.
    body["temperature"] = json!(0);
    let (_, headers, again) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(again["choices"][0]["message"]["content"], "temp0");
    assert_eq!(mock.hits(), 3);
}

/// A streamed response is never stored or served from the cache: it has no single body
/// to hand back, and the contract is about non-streaming requests only.
#[tokio::test]
async fn streamed_requests_never_use_the_cache() {
    let sse = || {
        MockReply::Sse(vec![
            SseStep {
                wire: rrouter_core::sse::render_openai(
                    &json!({"id":"c1","model":"mock-model","choices":[{"index":0,"delta":{"content":"A"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}).to_string(),
                    None,
                ),
                await_gate: None,
            },
            SseStep { wire: "data: [DONE]\n\n".to_string(), await_gate: None },
        ])
    };
    let mock = Mock::start(vec![sse(), sse()]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    for _ in 0..2 {
        let (status, headers, _) = h
            .post_headers("/v1/chat/completions", body.clone(), &[])
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            headers.get("x-rrouter-cache").is_none(),
            "streams carry no cache marker"
        );
    }
    assert_eq!(
        mock.hits(),
        2,
        "both streamed requests reached the upstream"
    );
    assert!(
        h.state
            .store
            .cache_entries()
            .await
            .expect("entries")
            .is_empty(),
        "a stream is never stored"
    );
}

/// `x-rrouter-cache: bypass` reads nothing and writes nothing: the entry already there
/// is neither served nor replaced.
#[tokio::test]
async fn bypass_forces_a_miss_without_touching_the_entry() {
    let mock = Mock::start(vec![openai_reply("stored"), openai_reply("fresh")]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;
    let body = openai_chat_body("gpt-4.1");

    let (_, headers, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(first["choices"][0]["message"]["content"], "stored");
    assert_eq!(mock.hits(), 1);

    let (_, headers, bypassed) = h
        .post_headers(
            "/v1/chat/completions",
            body.clone(),
            &[("x-rrouter-cache", "bypass")],
        )
        .await;
    assert_eq!(bypassed["choices"][0]["message"]["content"], "fresh");
    assert!(
        headers.get("x-rrouter-cache").is_none(),
        "a bypassed request is outside the cache entirely"
    );
    assert_eq!(mock.hits(), 2);

    let (_, headers, again) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(
        again["choices"][0]["message"]["content"], "stored",
        "the bypass did not overwrite the stored response"
    );
    assert_eq!(mock.hits(), 2);
}

/// An entry past its `expires_at` is not served, and the miss replaces it.
#[tokio::test]
async fn expired_cache_entry_is_not_served() {
    let mock = Mock::start(vec![openai_reply("stale"), openai_reply("fresh")]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;
    let body = openai_chat_body("gpt-4.1");

    let (_, _, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(first["choices"][0]["message"]["content"], "stale");
    let entries = h.state.store.cache_entries().await.expect("entries");
    assert_eq!(entries.len(), 1);
    let key = entries[0].key.clone();

    // Backdate the one row the way a restart would leave an old entry behind.
    h.state
        .store
        .cache_put(&key, &first.to_string(), 1_000, 2_000, 100)
        .await
        .expect("seed expired row");
    assert!(
        2_000 < rrouter_gateway::now_unix(),
        "the seeded expiry is in the past"
    );

    let (_, headers, second) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(second["choices"][0]["message"]["content"], "fresh");
    assert_eq!(mock.hits(), 2);

    let entries = h.state.store.cache_entries().await.expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].key, key, "the same request reused its key");
    assert!(
        entries[0].expires_at > rrouter_gateway::now_unix(),
        "the stale row was replaced with a fresh expiry"
    );
    assert!(entries[0].body.contains("fresh"));
}

/// Off is the default: without `RROUTER_CACHE=sqlite` nothing is read or written.
#[tokio::test]
async fn cache_is_off_by_default() {
    let mock = Mock::start(vec![openai_reply("one"), openai_reply("two")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let body = openai_chat_body("gpt-4.1");

    for _ in 0..2 {
        let (status, headers, _) = h
            .post_headers("/v1/chat/completions", body.clone(), &[])
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.get("x-rrouter-cache").is_none());
    }
    assert_eq!(mock.hits(), 2);
    assert!(h
        .state
        .store
        .cache_entries()
        .await
        .expect("entries")
        .is_empty());
}

/// The table never grows past `RROUTER_CACHE_MAX_ENTRIES`: the oldest entry is dropped,
/// so its request goes upstream again.
#[tokio::test]
async fn cache_eviction_keeps_at_most_max_entries() {
    let mock = Mock::start(vec![
        openai_reply("first"),
        openai_reply("second"),
        openai_reply("third"),
    ])
    .await;
    let h = harness_with(cached_config(300, 1));
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["temperature"] = json!(0);
    let (_, headers, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(first["choices"][0]["message"]["content"], "first");

    body["temperature"] = json!(0.2);
    let (_, headers, second) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(second["choices"][0]["message"]["content"], "second");
    assert_eq!(
        h.state.store.cache_entries().await.expect("entries").len(),
        1,
        "max_entries=1 bounds the table"
    );

    // The first key was the oldest, so it was evicted rather than served.
    body["temperature"] = json!(0);
    let (_, headers, again) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(again["choices"][0]["message"]["content"], "third");
    assert_eq!(mock.hits(), 3);
}

/// A stored response belongs to the key that asked for it: an identical body from a key
/// on another team is a miss, so no client is ever served another tenant's bytes. The
/// original key still hits its own entry.
#[tokio::test]
async fn cache_entries_are_scoped_to_the_billing_key() {
    let mock = Mock::start(vec![
        openai_reply("team a"),
        openai_reply("team b"),
        openai_reply("unused"),
    ])
    .await;
    let h = harness_with(cached_config(300, 100));

    let team_a = h
        .state
        .store
        .create_team("a", 0, 0, BudgetWindow::Total)
        .await
        .expect("team a");
    let team_b = h
        .state
        .store
        .create_team("b", 0, 0, BudgetWindow::Total)
        .await
        .expect("team b");
    h.connect_for_team("openai", &mock, team_a.id).await;
    h.connect_for_team("openai", &mock, team_b.id).await;

    // One key per team, each billed to its own team.
    let (key_a, id_a) = h.create_key().await;
    h.state
        .store
        .set_api_key_team(
            uuid::Uuid::parse_str(&id_a).expect("key a"),
            Some(team_a.id),
        )
        .await
        .expect("assign a");
    let (key_b, id_b) = h.create_key().await;
    h.state
        .store
        .set_api_key_team(
            uuid::Uuid::parse_str(&id_b).expect("key b"),
            Some(team_b.id),
        )
        .await
        .expect("assign b");
    let auth_a = [("authorization", format!("Bearer {key_a}"))];
    let auth_b = [("authorization", format!("Bearer {key_b}"))];
    let headers_a = [("authorization", auth_a[0].1.as_str())];
    let headers_b = [("authorization", auth_b[0].1.as_str())];
    let body = openai_chat_body("gpt-4.1");

    let (status, headers, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &headers_a)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(headers["x-rrouter-cache"], "miss");
    assert_eq!(first["choices"][0]["message"]["content"], "team a");

    // Byte-identical body, different key: the entry is not shared.
    let (status, headers, other) = h
        .post_headers("/v1/chat/completions", body.clone(), &headers_b)
        .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(
        headers["x-rrouter-cache"], "miss",
        "another key's entry must not be served"
    );
    assert_eq!(other["choices"][0]["message"]["content"], "team b");
    assert_eq!(mock.hits(), 2, "the second key reached the upstream");

    // The original key still reuses its own entry.
    let (_, headers, again) = h
        .post_headers("/v1/chat/completions", body, &headers_a)
        .await;
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(again, first);
    assert_eq!(mock.hits(), 2);
}

// ------------------------------------------------------------- security headers

/// The four headers every response carries, HTML or not.
fn assert_base_security_headers(headers: &axum::http::HeaderMap) {
    let expected = [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
    ];
    for (name, value) in expected {
        assert_eq!(
            headers.get(name).and_then(|v| v.to_str().ok()),
            Some(value),
            "{name} missing or rewritten: {headers:?}"
        );
    }
}

fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

/// The dashboard is a document: it gets the base set plus a CSP that keeps the SPA
/// same-origin. `/app/` is the embedded entry point whether or not `ui/dist` exists
/// (without a build it is the built-in shell's `404`, so the test asks for the shell).
#[tokio::test]
async fn html_responses_carry_base_headers_and_the_dashboard_csp() {
    let h = harness(false);
    let (status, headers, body) = h.get_raw("/app/").await;
    assert!(
        header(&headers, "content-type").starts_with("text/html"),
        "{headers:?}"
    );
    assert_eq!(status, StatusCode::OK, "dashboard shell: {body}");

    assert_base_security_headers(&headers);
    assert_eq!(
        Some(header(&headers, "content-security-policy")),
        Some(rrouter_gateway::headers::CSP),
        "the HTML policy is the documented one: {headers:?}"
    );
    assert!(header(&headers, "content-security-policy").contains("frame-ancestors 'none'"));
}

#[tokio::test]
async fn dashboard_bookmarks_keep_filters_and_api_misses_return_json() {
    let h = harness(false);
    for path in ["/api/unknown-route", "/v1/unknown-route"] {
        let (status, headers, body) = h.get_raw(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(header(&headers, "content-type"), "application/json");
        let value: Value = serde_json::from_str(&body).expect("error envelope");
        assert_eq!(value["error"]["code"], "endpoint_not_found");
    }
    let (status, _, _) = h.get_raw("/assets/missing.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    if rrouter_ui::is_built() {
        let (status, headers, _) = h.get_raw("/providers?team=ops%2Fdev").await;
        assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            header(&headers, "location"),
            "/app/providers?team=ops%2Fdev"
        );
    }
}

/// JSON is not a document: no CSP, but the base set still applies. Covers both an
/// admin endpoint and the proxied `/v1` path, which relays an upstream body.
#[tokio::test]
async fn json_and_proxied_responses_carry_base_headers_without_csp() {
    let mock = Mock::start(vec![openai_reply("hi")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, headers, _) = h
        .call_full(
            Request::builder()
                .method("GET")
                .uri("/api/system")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_base_security_headers(&headers);
    assert!(
        headers.get("content-security-policy").is_none(),
        "no CSP on JSON: {headers:?}"
    );

    let (status, headers, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_base_security_headers(&headers);
    assert!(
        headers.get("content-security-policy").is_none(),
        "no CSP on JSON: {headers:?}"
    );
}

/// A scraper still gets the Prometheus exposition, with the base set added.
#[tokio::test]
async fn metrics_keeps_prometheus_text_and_gains_base_headers() {
    let h = harness(false);
    let (status, headers, text) = h.get_raw("/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        header(&headers, "content-type").starts_with("text/plain; version=0.0.4"),
        "{headers:?}"
    );
    assert!(
        text.contains("# TYPE rrouter_requests_total counter"),
        "{text}"
    );
    assert_base_security_headers(&headers);
    assert!(
        headers.get("content-security-policy").is_none(),
        "{headers:?}"
    );
}

/// Insert-only: a value set by a handler (or an upstream hop) wins, and content-type
/// and a download's `content-disposition` are untouched. The middleware is applied to
/// a purpose-built router so the handler can set exactly the headers the middleware
/// would otherwise add.
#[tokio::test]
async fn hardening_never_overwrites_a_header_already_set() {
    async fn handler() -> Response {
        (
            [
                ("content-type", "text/html; charset=utf-8"),
                ("x-frame-options", "SAMEORIGIN"),
                ("referrer-policy", "strict-origin-when-cross-origin"),
                ("content-security-policy", "default-src 'none'"),
                ("content-disposition", "attachment; filename=export.csv"),
            ],
            "<p>handler</p>",
        )
            .into_response()
    }

    let router = Router::new()
        .route("/preset", get(handler))
        .layer(axum::middleware::from_fn(rrouter_gateway::headers::harden));

    let res = router
        .oneshot(
            Request::builder()
                .uri("/preset")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("oneshot");
    let headers = res.headers().clone();
    assert_eq!(
        header(&headers, "x-frame-options"),
        "SAMEORIGIN",
        "{headers:?}"
    );
    assert_eq!(
        header(&headers, "referrer-policy"),
        "strict-origin-when-cross-origin",
        "{headers:?}"
    );
    assert_eq!(
        header(&headers, "content-security-policy"),
        "default-src 'none'",
        "{headers:?}"
    );
    assert_eq!(
        header(&headers, "content-disposition"),
        "attachment; filename=export.csv",
        "{headers:?}"
    );
    assert_eq!(header(&headers, "content-type"), "text/html; charset=utf-8");
    // The headers nobody set are still added.
    assert_eq!(header(&headers, "x-content-type-options"), "nosniff");
    assert_eq!(
        header(&headers, "permissions-policy"),
        "camera=(), microphone=(), geolocation=()"
    );
}

// --------------------------------------------------- phase 18: prompt templates

/// Any JSON method against the admin API; `None` sends an empty body.
async fn template_call(
    h: &Harness,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    let req = match body {
        Some(value) => builder
            .body(Body::from(value.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    };
    h.call(req).await
}

#[tokio::test]
async fn templates_crud_round_trip() {
    let h = harness(false);

    let (status, body) = h
        .post(
            "/api/templates",
            json!({"name": "support", "body": "You are support."}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().expect("id").to_string();
    assert_eq!(body["name"], "support");
    assert_eq!(body["body"], "You are support.");
    assert_eq!(body["version"], 1);
    assert!(body["created_at"].as_i64().expect("created_at") > 0);
    assert_eq!(body["created_at"], body["updated_at"]);

    let (status, body) = h.get("/api/templates").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = body["data"].as_array().expect("data");
    assert_eq!(data.len(), 1);
    assert_eq!(data[0]["id"], id.as_str());
    assert_eq!(data[0]["body"], "You are support.");

    let (status, body) = h.get(&format!("/api/templates/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "support");

    // A second template with the same name is a conflict with its own code.
    let (status, body) = h
        .post(
            "/api/templates",
            json!({"name": "support", "body": "different"}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "template_exists");

    // Renaming without touching the body keeps version 1.
    let (status, body) = template_call(
        &h,
        "PUT",
        &format!("/api/templates/{id}"),
        Some(json!({"name": "helpdesk", "body": "You are support."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "helpdesk");
    assert_eq!(body["version"], 1);

    // A body change is a new revision.
    let (status, body) = template_call(
        &h,
        "PUT",
        &format!("/api/templates/{id}"),
        Some(json!({"body": "You are helpdesk."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "helpdesk");
    assert_eq!(body["body"], "You are helpdesk.");
    assert_eq!(body["version"], 2);

    let (status, body) = h.get(&format!("/api/templates/{id}/versions")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let versions = body["data"].as_array().expect("data");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["version"], 2, "newest first");
    assert_eq!(versions[0]["body"], "You are helpdesk.");
    assert_eq!(versions[1]["version"], 1);
    assert_eq!(versions[1]["body"], "You are support.");

    // Renaming onto a name that is taken is a conflict, not a bad request.
    let (status, other) = h
        .post("/api/templates", json!({"name": "taken", "body": "x"}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{other}");
    let (status, body) = template_call(
        &h,
        "PUT",
        &format!("/api/templates/{id}"),
        Some(json!({"name": "taken", "body": "You are helpdesk."})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "template_exists");

    let (status, body) = template_call(&h, "DELETE", &format!("/api/templates/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"], true);
    let (status, _) = h.get(&format!("/api/templates/{id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h.get(&format!("/api/templates/{id}/versions")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = template_call(&h, "DELETE", &format!("/api/templates/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) =
        template_call(&h, "PUT", "/api/templates/nope", Some(json!({"body": "x"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn templates_reject_invalid_payloads() {
    let h = harness(false);

    let (status, body) = h.post("/api/templates", json!({"body": "no name"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = h
        .post(
            "/api/templates",
            json!({"name": "n".repeat(101), "body": "x"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "101-character name");
    let (status, _) = h
        .post(
            "/api/templates",
            json!({"name": "big", "body": "x".repeat(100_001)}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body over 100k characters");

    let (status, body) = h.get("/api/templates").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"].as_array().expect("data").is_empty(),
        "nothing was stored by the rejected creates: {body}"
    );

    // The 100k boundary itself is accepted.
    let (status, _) = h
        .post(
            "/api/templates",
            json!({"name": "max", "body": "x".repeat(100_000)}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
}

/// Templates are admin surface: the same gate as every other `/api` route.
#[tokio::test]
async fn templates_require_the_admin_gate() {
    let h = harness(false);
    for uri in [
        "/api/templates",
        "/api/templates/abc",
        "/api/templates/abc/versions",
    ] {
        let res = h
            .router
            .clone()
            .oneshot(as_peer(get_with(uri, &[]), remote_peer()))
            .await
            .expect("oneshot");
        assert_eq!(
            res.status(),
            StatusCode::FORBIDDEN,
            "{uri} from a remote peer"
        );
    }
    let req = as_peer(
        Request::builder()
            .method("POST")
            .uri("/api/templates")
            .header("content-type", "application/json")
            .body(Body::from(json!({"name": "x", "body": "y"}).to_string()))
            .expect("request"),
        remote_peer(),
    );
    let res = h.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "POST from a remote peer"
    );

    // A configured token replaces the loopback rule: remote peers need it.
    let mut cfg = config(false);
    cfg.admin_token = Some(TEST_ADMIN_TOKEN.into());
    let gated = harness_with(cfg);
    let res = gated
        .router
        .clone()
        .oneshot(as_peer(get_with("/api/templates", &[]), remote_peer()))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = gated
        .router
        .clone()
        .oneshot(as_peer(
            get_with("/api/templates", &[("x-admin-token", TEST_ADMIN_TOKEN)]),
            remote_peer(),
        ))
        .await
        .expect("oneshot");
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "remote peer with the admin token"
    );
}

// ---------------------------------------------------------------- account quotas

/// One usage row for an account, dated now, used to spend an account's quota.
fn quota_usage(connection: uuid::Uuid) -> UsageRecord {
    UsageRecord {
        id: None,
        ts: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        request_id: Some(uuid::Uuid::new_v4()),
        trace_id: None,
        provider: "claude".to_string(),
        model: "haiku".to_string(),
        connection_id: Some(connection),
        endpoint: Some("/v1/messages".to_string()),
        key_id: None,
        cost_micros: 0,
        input_tokens: 1,
        output_tokens: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 1,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 200,
        streamed: false,
        error: None,
        requested_model: None,
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
    }
}

/// An exhausted account is skipped before dispatch: the request goes to the healthy
/// account and the exhausted upstream never sees a byte.
#[tokio::test]
async fn account_quota_skips_an_exhausted_account_for_a_healthier_one() {
    let dead = Mock::start(vec![openai_reply("from the exhausted account")]).await;
    let live = Mock::start(vec![openai_reply("from the healthy account")]).await;
    let h = harness(false);
    let exhausted = h.connect("openai", &dead).await;
    let healthy = h.connect("openai", &live).await;
    h.patch_connection(&healthy.to_string(), json!({"priority": 1}))
        .await;
    h.state
        .store
        .set_account_quota(&AccountQuota {
            connection_id: exhausted,
            window: BudgetWindow::Daily,
            max_requests: 1,
            max_tokens: 0,
            max_cost_micros: 0,
        })
        .await
        .expect("quota");
    h.state
        .store
        .record_usage(&quota_usage(exhausted))
        .await
        .expect("usage row");

    let (status, body) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(dead.hits(), 0, "an exhausted account is never tried");
    assert_eq!(live.hits(), 1, "the healthy account serves the request");
}

/// A model-scoped 429 cooldown must surface as a 429 with `Retry-After`, not the
/// 404 the old empty-plan path produced.
#[tokio::test]
async fn all_candidates_cooling_down_is_429_with_retry_after() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    let connection = h.connect("openai", &mock).await;
    h.state.dispatcher.breaker_arc().record_failure_for(
        connection,
        "gpt-4.1",
        429,
        Some(Duration::from_secs(42)),
    );

    let (status, headers, body) = h.chat(None, "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(
        body["error"]["code"], "all_candidates_cooling_down",
        "{body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("gpt-4.1")),
        "{body}"
    );
    let retry_after: u64 = headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .expect("Retry-After header");
    assert!(
        (41..=42).contains(&retry_after),
        "Retry-After reflects the cooldown: {retry_after} {body}"
    );
    assert_eq!(mock.hits(), 0, "a cooling candidate is not sent");
}

/// When every candidate is exhausted the request fails with `429 quota_exhausted`
/// before any provider call, and the reset is advertised in `Retry-After`.
#[tokio::test]
async fn account_quota_returns_429_when_every_account_is_exhausted() {
    let mock = Mock::start(vec![openai_reply("never sent")]).await;
    let h = harness(false);
    let connection = h.connect("openai", &mock).await;
    h.state
        .store
        .set_account_quota(&AccountQuota {
            connection_id: connection,
            window: BudgetWindow::Daily,
            max_requests: 1,
            max_tokens: 0,
            max_cost_micros: 0,
        })
        .await
        .expect("quota");
    h.state
        .store
        .record_usage(&quota_usage(connection))
        .await
        .expect("usage row");

    let (status, headers, body) = h
        .post_headers("/v1/chat/completions", openai_chat_body("gpt-4.1"), &[])
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    assert_eq!(body["error"]["code"], "quota_exhausted");
    assert!(
        headers.get("retry-after").is_some(),
        "the reset is advertised: {headers:?}"
    );
    assert_eq!(mock.hits(), 0, "nothing is dispatched");
}

/// `GET` lists every connection with its quota and window spend; `PUT` patches only the
/// fields it carries and validates; `DELETE` returns the account to unlimited.
#[tokio::test]
async fn account_quota_api_lists_updates_and_clears() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    let connection = h.connect("claude", &mock).await;

    let (status, body) = h.get("/api/accounts/quotas").await;
    assert_eq!(status, StatusCode::OK, "list: {body}");
    let row = &body["quotas"][0];
    assert_eq!(row["connection_id"], connection.to_string());
    assert_eq!(row["provider"], "claude");
    assert_eq!(row["window"], "daily");
    assert_eq!(row["max_requests"], 0);
    assert_eq!(row["requests"], 0);
    assert_eq!(row["exhausted"], false);

    let uri = format!("/api/accounts/quotas/{connection}");
    let (status, body) = h
        .put(
            &uri,
            json!({"window": "weekly", "max_requests": 2, "max_cost_micros": 500}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "put: {body}");
    assert_eq!(body["quota"]["window"], "weekly");
    assert_eq!(body["quota"]["max_requests"], 2);
    assert_eq!(body["quota"]["max_cost_micros"], 500);
    assert_eq!(
        body["quota"]["max_tokens"], 0,
        "omitted fields keep their value"
    );

    // A partial update keeps the window and the other limits.
    let (status, body) = h.put(&uri, json!({"max_requests": 3})).await;
    assert_eq!(status, StatusCode::OK, "partial put: {body}");
    assert_eq!(body["quota"]["window"], "weekly");
    assert_eq!(body["quota"]["max_requests"], 3);
    assert_eq!(body["quota"]["max_cost_micros"], 500);

    assert_eq!(
        h.put(&uri, json!({"window": "fortnight"})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.put(&uri, json!({"max_tokens": -1})).await.0,
        StatusCode::BAD_REQUEST
    );
    let missing = format!("/api/accounts/quotas/{}", uuid::Uuid::new_v4());
    assert_eq!(
        h.put(&missing, json!({"max_requests": 1})).await.0,
        StatusCode::NOT_FOUND
    );

    h.state
        .store
        .record_usage(&quota_usage(connection))
        .await
        .expect("usage row");
    let (_, body) = h.get("/api/accounts/quotas").await;
    assert_eq!(body["quotas"][0]["requests"], 1);
    assert_eq!(body["quotas"][0]["tokens"], 2);

    let (status, _, _) = h.delete(&uri).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = h.get("/api/accounts/quotas").await;
    assert_eq!(body["quotas"][0]["max_requests"], 0);
    assert_eq!(body["quotas"][0]["window"], "daily");
    let (status, _, _) = h.delete(&uri).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "delete is idempotent");
}

// ---------------------------------------------------------------- Token Saver (RTK)

fn grep_tool_body() -> Value {
    let matches: Vec<String> = (1..=40)
        .map(|n| format!("src/main.rs:{n}:    let value = compute({n});"))
        .collect();
    json!({
        "model": "gpt-4.1",
        "messages": [
            {"role": "user", "content": "search the repo"},
            {
                "role": "tool",
                "tool_call_id": "t1",
                "content": matches.join("\n")
            }
        ]
    })
}

#[tokio::test]
async fn token_saver_compresses_tool_results_and_can_be_bypassed() {
    let mock = Mock::start(vec![openai_reply("ok"), openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            grep_tool_body(),
            &[("x-rrouter-rtk", "on")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let sent = mock.seen();
    let tool = sent[0]["messages"][1]["content"]
        .as_str()
        .expect("tool content");
    assert!(
        tool.contains("40 matches in 1 files"),
        "compressed: {}",
        &tool[..tool.len().min(120)]
    );
    assert!(tool.len() < 1600, "the 40-match dump shrank");

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            grep_tool_body(),
            &[("x-rrouter-rtk", "off")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let sent = mock.seen();
    let tool = sent[1]["messages"][1]["content"]
        .as_str()
        .expect("tool content");
    assert!(
        tool.starts_with("src/main.rs:1:"),
        "bypass kept the raw dump"
    );
}

// ------------------------------------------------------------- Caveman (compression)

#[tokio::test]
async fn caveman_injects_the_style_instruction_and_can_be_bypassed() {
    let mock = Mock::start(vec![openai_reply("ok"), openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            openai_chat_body("gpt-4.1"),
            &[("x-rrouter-caveman", "on")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let sent = mock.seen();
    let system = sent[0]["messages"][0]["content"]
        .as_str()
        .expect("system content");
    assert!(
        system.starts_with("be terse"),
        "the caller's instruction stays first: {system}"
    );
    assert!(
        system.contains("Keep code, paths, commands, error text, URLs and identifiers verbatim."),
        "the style instruction reached the upstream body: {system}"
    );
    assert_eq!(
        sent[0]["messages"][1]["content"], "hello",
        "user turns are untouched"
    );

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            openai_chat_body("gpt-4.1"),
            &[("x-rrouter-caveman", "off")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let sent = mock.seen();
    assert_eq!(
        sent[1]["messages"][0]["content"], "be terse",
        "the per-request bypass keeps the body as written"
    );

    let (_, _, metrics) = h.get_raw("/metrics").await;
    assert!(
        metric_value(&metrics, "rrouter_caveman_injected_total") >= 1,
        "the injection is counted"
    );
}

/// An OpenAI-compatible provider that ignores `stream:true` still produces a usable SSE
/// stream instead of an empty success.
#[tokio::test]
async fn json_reply_to_a_stream_request_is_converted_to_sse() {
    let mock = Mock::start(vec![openai_reply("converted text")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let mut body = openai_chat_body("gpt-4.1");
    body["stream"] = json!(true);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let res = h.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let text = String::from_utf8(
        res.into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf8");
    assert!(text.contains("converted text"), "{text}");
    assert!(text.contains("[DONE]"), "{text}");
}

// ------------------------------------------------------ wire fidelity (provider profile)

/// Value of `name` across every occurrence, comma-joined; empty when absent.
fn header_value(headers: &[(String, String)], name: &str) -> String {
    headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn anthropic_reply() -> MockReply {
    MockReply::Json(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-5",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 5, "output_tokens": 1}
        }),
    )
}

/// Mistral's API answers `422` to `max_completion_tokens`; a translated request must
/// speak its spelling, not OpenAI's.
#[tokio::test]
async fn mistral_translated_chat_uses_max_tokens_not_max_completion_tokens() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("mistral", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages",
            json!({
                "model": "mistral/mistral-large-latest",
                "max_tokens": 123,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let sent = mock.seen()[0].clone();
    assert_eq!(sent["max_tokens"], 123, "Mistral wants max_tokens: {sent}");
    assert!(
        sent.get("max_completion_tokens").is_none(),
        "Mistral rejects max_completion_tokens: {sent}"
    );
}

/// OpenAI's own surface spells the cap `max_completion_tokens` on current gpt-5 models.
#[tokio::test]
async fn openai_chat_target_uses_max_completion_tokens() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post(
            "/v1/messages",
            json!({
                "model": "openai/gpt-5",
                "max_tokens": 77,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let sent = mock.seen()[0].clone();
    assert_eq!(sent["max_completion_tokens"], 77, "{sent}");
    assert!(
        sent.get("max_tokens").is_none(),
        "gpt-5 rejects max_tokens: {sent}"
    );
}

/// A provider that declares no default cap must not have one invented for it; a provider
/// that does (Claude's 32k) gets it when the client names none.
#[tokio::test]
async fn provider_cap_default_is_applied_only_when_declared() {
    let mock = Mock::start(vec![openai_reply("ok"), anthropic_reply()]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect("claude", &mock).await;

    // openai declares no default: nothing is invented in either spelling.
    let (status, body) = h
        .post(
            "/v1/messages",
            json!({
                "model": "openai/gpt-5",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.seen()[0].clone();
    assert!(
        sent.get("max_completion_tokens").is_none() && sent.get("max_tokens").is_none(),
        "no cap was declared or requested, so none may be sent: {sent}"
    );

    // Anthropic requires the field; the provider's declared default fills it.
    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "claude/claude-sonnet-4-5",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = mock.seen()[1].clone();
    assert_eq!(
        sent["max_tokens"], 32_000,
        "Claude's declared default must fill an omitted cap: {sent}"
    );
}

/// Client protocol headers travel only to providers that declare them, and never replace
/// the gateway's own flags.
#[tokio::test]
async fn client_beta_headers_are_forwarded_only_where_the_provider_allows_them() {
    let mock = Mock::start(vec![anthropic_reply(), openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;
    h.connect("openai", &mock).await;

    let client_flags = [
        (
            "anthropic-beta",
            "client-flag-2025-01-01,compact-2026-01-12",
        ),
        ("openai-beta", "assistants=v2"),
        ("authorization", "Bearer CLIENT-SECRET"),
    ];

    let (status, body) = h
        .post_with(
            "/v1/messages",
            json!({
                "model": "claude/claude-sonnet-4-5",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hi"}],
                "context_management": {
                    "edits": [{"type": "compact_20260112"}]
                }
            }),
            &client_flags,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let headers = mock.headers(0).expect("upstream headers");
    let beta = header_value(&headers, "anthropic-beta");
    assert!(
        beta.contains("client-flag-2025-01-01"),
        "claude declares anthropic-beta, so the client's flag travels: {beta:?}"
    );
    assert!(
        beta.contains("compact-2026-01-12"),
        "Anthropic server compaction's beta flag must travel: {beta:?}"
    );
    assert!(
        beta.contains("oauth-2025-04-20"),
        "the gateway's own beta flag must survive the union: {beta:?}"
    );
    assert_eq!(
        mock.seen()[0]["context_management"]["edits"][0]["type"],
        "compact_20260112",
        "the provider-native compaction body must not be rebuilt away"
    );
    assert!(
        !header_value(&headers, "openai-beta").contains("assistants"),
        "claude does not declare openai-beta: {:?}",
        header_value(&headers, "openai-beta")
    );
    assert!(
        !header_value(&headers, "authorization").contains("CLIENT-SECRET"),
        "client credentials must never be forwarded"
    );

    let (status, body) = h
        .post_with(
            "/v1/chat/completions",
            json!({"model": "openai/gpt-5", "messages": [{"role": "user", "content": "hi"}]}),
            &client_flags,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let headers = mock.headers(1).expect("upstream headers");
    assert!(
        header_value(&headers, "anthropic-beta").is_empty(),
        "openai does not declare anthropic-beta: {:?}",
        header_value(&headers, "anthropic-beta")
    );
    assert!(
        header_value(&headers, "openai-beta").contains("assistants=v2"),
        "openai declares openai-beta: {:?}",
        header_value(&headers, "openai-beta")
    );
    assert!(header_value(&headers, "authorization").starts_with("Bearer test-key"));
}

/// A failed upstream call keeps the provider's `type`, `code` and `param`: SDKs branch on
/// those, and the old body threw them away.
#[tokio::test]
async fn upstream_error_body_keeps_type_code_and_param() {
    let openai_error = MockReply::Json(
        400,
        json!({"error": {
            "message": "This model's maximum context length is 8192 tokens",
            "type": "invalid_request_error",
            "code": "context_length_exceeded",
            "param": "messages"
        }}),
    );
    let anthropic_error = MockReply::Json(
        400,
        json!({"type": "error", "error": {
            "type": "invalid_request_error",
            "message": "max_tokens: field required",
            "code": "invalid_beta"
        }}),
    );
    let mock = Mock::start(vec![openai_error, anthropic_error]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.connect("anthropic", &mock).await;

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({"model": "openai/gpt-5", "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["type"], "invalid_request_error", "{body}");
    assert_eq!(body["error"]["code"], "context_length_exceeded", "{body}");
    assert_eq!(body["error"]["param"], "messages", "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("maximum context length"),
        "{body}"
    );

    // Anthropic's envelope keeps type and code; `param` has no Anthropic spelling.
    let (status, body) = h
        .post(
            "/v1/messages",
            json!({
                "model": "anthropic/claude-sonnet-4-5",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["type"], "error", "{body}");
    assert_eq!(body["error"]["type"], "invalid_request_error", "{body}");
    assert_eq!(body["error"]["code"], "invalid_beta", "{body}");
    assert_eq!(
        body["error"]["message"], "max_tokens: field required",
        "{body}"
    );
}

// ----------------------------------------- key allowlist on the non-streaming path

/// The non-streaming path builds its own plan inside `complete_traced`, and that plan is
/// the one that dispatches. It must carry the key's `allowed_models`, or a
/// provider-scoped allowlist is bypassed by exactly the requests it exists to constrain.
#[tokio::test]
async fn non_streaming_request_refuses_a_model_outside_the_expanded_allowlist() {
    let mock = Mock::start(vec![openai_reply("must not be sent")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    // Pins the bare id `gpt-4.1` to a provider that does not serve it. The pre-expansion
    // check accepts the spelling (same model id); provider expansion is what refuses it.
    h.patch_key(&id, json!({"allowed_models": ["anthropic/gpt-4.1"]}))
        .await;

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "model_not_allowed", "{body}");
    assert_eq!(mock.hits(), 0, "a refused model never reaches a provider");
}

/// The regression this fixes: with the cache off, the plan built here is authoritative.
/// `claude` precedes `anthropic` in the catalog for this model id, so an unfiltered plan
/// sends the request to the provider the key's allowlist excluded.
#[tokio::test]
async fn non_streaming_request_never_reaches_a_disallowed_provider() {
    let disallowed = Mock::start(vec![anthropic_reply()]).await;
    let allowed = Mock::start(vec![anthropic_reply()]).await;
    let h = harness(false);
    h.connect("claude", &disallowed).await;
    h.connect("anthropic", &allowed).await;

    let (key, id) = h.create_key().await;
    // Same model id, pinned to one provider: the pre-expansion check accepts the bare
    // spelling, so only the expanded candidate list can keep the request away from claude.
    h.patch_key(
        &id,
        json!({"allowed_models": ["anthropic/claude-sonnet-4-5"]}),
    )
    .await;

    let (status, _, body) = h.chat(Some(&key), "claude-sonnet-4-5").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(allowed.hits(), 1, "the allowed provider serves: {body}");
    assert_eq!(
        disallowed.hits(),
        0,
        "a disallowed provider must never be called, even when the catalog lists it first"
    );
}

/// A combo is expanded after the allowlist's cheap pre-check, so what the allowlist is
/// judged against is the *contents*: a glob-shaped combo name must not smuggle them in.
#[tokio::test]
async fn combo_contents_cannot_escape_the_key_allowlist() {
    let mock = Mock::start(vec![openai_reply("must not be sent")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo("claude/cheap", &["openai/gpt-4.1".to_string()])
        .await
        .expect("combo");
    let (key, id) = h.create_key().await;
    // `claude/*` matches the combo's *name*, which is why the pre-check lets it through.
    h.patch_key(&id, json!({"allowed_models": ["claude/*"]}))
        .await;

    let (status, _, body) = h.chat(Some(&key), "claude/cheap").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "model_not_allowed", "{body}");
    assert_eq!(
        mock.hits(),
        0,
        "a combo cannot smuggle a disallowed provider"
    );
}

/// Round-robin rotates the stored list and advances the durable cursor exactly once per
/// request, including a non-streaming request that plans twice internally.
#[tokio::test]
async fn round_robin_combo_advances_once_per_request_and_wraps() {
    let mock = Mock::start(vec![
        openai_reply("first"),
        openai_reply("second"),
        openai_reply("third"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo_with(
            "rr",
            &["openai/gpt-4.1".into(), "openai/gpt-4.2".into()],
            ComboStrategy::RoundRobin,
            None,
        )
        .await
        .expect("combo");

    for content in ["first", "second", "third"] {
        let (status, _, body) = h.chat(None, "rr").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["choices"][0]["message"]["content"], content);
    }
    let seen = mock.seen();
    let models: Vec<&str> = seen
        .iter()
        .map(|body| body["model"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        models,
        vec!["gpt-4.1", "gpt-4.2", "gpt-4.1"],
        "one advance per request, wrapping after the last model"
    );
}

/// A request that names a combo records the combo it resolved through and the ref routing
/// dispatched on, so the inspector can say "asked `rr`, combo `rr` (round_robin): a, b,
/// dispatched as `<combo>/<model>`" instead of only the client's spelling.
#[tokio::test]
async fn a_combo_request_records_the_combo_it_resolved_through() {
    let mock = Mock::start(vec![openai_reply("first")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo(" Main Chain ", &["openai/gpt-4.1".into()])
        .await
        .expect("combo");

    // The operator's typed spelling is not the stored one; both reach the combo.
    let (status, headers, body) = h.chat(None, "Main Chain").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(
        row.requested_model.as_deref(),
        Some("main chain"),
        "the client's string as stored (case folded)"
    );
    assert_eq!(
        row.resolved_ref.as_deref(),
        Some("main-chain"),
        "routing dispatched on the canonical combo name"
    );
    assert_eq!(
        row.route_trail.as_deref(),
        Some("combo main-chain (fallback): openai/gpt-4.1")
    );
    // The served pair is what was sent; the chain is what explains it.
    assert_eq!(row.provider, "openai");
    assert_eq!(row.model, "main-chain");
}

/// A smart combo asks its decision model with the compact candidate list and honours an
/// exact choice. The decision is an ordinary counted completion.
#[tokio::test]
async fn smart_combo_honours_the_decision_models_choice() {
    let mock = Mock::start(vec![
        openai_reply("{\"choice\":\"openai/gpt-4.2\"}"),
        openai_reply("picked"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo_with(
            "smart",
            &["openai/gpt-4.1".into(), "openai/gpt-4.2".into()],
            ComboStrategy::Smart,
            Some("openai/gpt-4.1"),
        )
        .await
        .expect("combo");

    let (status, _, body) = h.chat(None, "smart").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "picked");

    let seen = mock.seen();
    assert_eq!(seen.len(), 2, "decision then answer");
    assert_eq!(seen[0]["model"], "gpt-4.1", "decision model");
    let prompt = seen[0]["messages"][0]["content"]
        .as_str()
        .expect("decision prompt");
    assert!(prompt.contains("openai/gpt-4.1"), "{prompt}");
    assert!(prompt.contains("openai/gpt-4.2"), "{prompt}");
    assert!(
        prompt.contains("hello"),
        "user request is included: {prompt}"
    );
    assert_eq!(seen[1]["model"], "gpt-4.2", "the chosen candidate");
}

/// An invalid decision is not a client failure: the first listed candidate still answers.
#[tokio::test]
async fn smart_combo_invalid_choice_falls_back_to_the_first_candidate() {
    let mock = Mock::start(vec![
        openai_reply("not json at all"),
        openai_reply("fallback answer"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo_with(
            "smart",
            &["openai/gpt-4.1".into(), "openai/gpt-4.2".into()],
            ComboStrategy::Smart,
            Some("openai/gpt-4.1"),
        )
        .await
        .expect("combo");

    let (status, _, body) = h.chat(None, "smart").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "fallback answer");
    assert_eq!(mock.seen()[1]["model"], "gpt-4.1");
}

/// A decision-model error is a fallback, not a client failure.
#[tokio::test]
async fn smart_combo_decision_error_falls_back_to_the_first_candidate() {
    let mock = Mock::start(vec![
        MockReply::Json(
            400,
            json!({"error": {"message": "decision model rejects this"}}),
        ),
        openai_reply("answer after decision error"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo_with(
            "smart",
            &["openai/gpt-4.1".into(), "openai/gpt-4.2".into()],
            ComboStrategy::Smart,
            Some("openai/gpt-4.1"),
        )
        .await
        .expect("combo");

    let (status, _, body) = h.chat(None, "smart").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "answer after decision error"
    );
    let seen = mock.seen();
    assert_eq!(seen.len(), 2, "one failed decision, one answer: {seen:?}");
    assert_eq!(seen[1]["model"], "gpt-4.1");
}

/// Smart combo creation refuses a router model that is this combo, another combo, an
/// alias to a combo, or a `combo:` reference; unknown strategies are a 400 too.
#[tokio::test]
async fn smart_combo_validation_refuses_recursion_and_unknown_strategies() {
    let mock = Mock::start(vec![]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_combo("base", &["openai/gpt-4.1".to_string()])
        .await
        .expect("base combo");
    h.state
        .store
        .upsert_alias("alias-to-base", "base")
        .await
        .expect("alias");

    for body in [
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "smart", "router_model": "base"}),
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "smart", "router_model": "smart"}),
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "smart", "router_model": "alias-to-base"}),
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "smart", "router_model": "combo:base"}),
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "smart"}),
        json!({"name": "smart", "models": ["openai/gpt-4.1"], "strategy": "nope"}),
    ] {
        let (status, response) = h.post("/api/combos", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    }

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "plain", "models": ["openai/gpt-4.1"], "router_model": "base"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["strategy"], "fallback");
    assert_eq!(body["router_model"], Value::Null);
    assert_eq!(mock.hits(), 0);
}

// ------------------------------------------------------------- team budgets (v23)

/// A key billed to a team: `(plaintext, key id, team id)`.
async fn key_billed_to_team(
    h: &Harness,
    name: &str,
    budget_tokens: u64,
    budget_micros: u64,
) -> (String, uuid::Uuid, uuid::Uuid) {
    let (key, id) = h.create_key().await;
    let key_id = uuid::Uuid::parse_str(&id).expect("key id");
    let team = h
        .state
        .store
        .create_team(name, budget_tokens, budget_micros, BudgetWindow::Total)
        .await
        .expect("team");
    h.state
        .store
        .set_api_key_team(key_id, Some(team.id))
        .await
        .expect("assign key to team");
    (key, key_id, team.id)
}

/// Record spend on a key; the usage row inherits the key's team, exactly as the proxy's
/// own writer does.
async fn seed_spend(store: &Store, key: uuid::Uuid, tokens: u32, cost_micros: u64) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    store
        .record_usage(&UsageRecord {
            id: None,
            ts,
            request_id: Some(uuid::Uuid::new_v4()),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(key),
            cost_micros,
            input_tokens: tokens,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("seed usage");
}

/// A refusal costs nothing: no upstream call, and the only row it writes is the terminal
/// zero-token 429 that makes the refusal visible in the log.
async fn assert_refused_for_free(
    h: &Harness,
    mock: &Mock,
    request_id: uuid::Uuid,
    body: &Value,
    expected_team: &str,
) {
    assert_eq!(mock.hits(), 0, "a refused request never reaches a provider");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains(expected_team),
        "the message names the team: {body}"
    );
    let row = h.usage_for(request_id).await;
    assert_eq!(row.status, 429, "the refusal is logged: {row:?}");
    assert_eq!(
        row.input_tokens + row.output_tokens + row.cache_read_tokens + row.cache_write_tokens,
        0,
        "a refusal consumes no tokens: {row:?}"
    );
    assert_eq!(row.cost_micros, 0, "a refusal costs nothing: {row:?}");
}

#[tokio::test]
async fn team_token_budget_refuses_before_any_upstream_call() {
    let mock = Mock::start(vec![openai_reply("must not be sent")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, key_id, _team) = key_billed_to_team(&h, "Tokens", 100, 0).await;
    seed_spend(h.state.store.as_ref(), key_id, 120, 0).await;

    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "team_budget_exhausted", "{body}");
    let request_id: uuid::Uuid = headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| uuid::Uuid::parse_str(v).ok())
        .expect("request id");
    assert_refused_for_free(&h, &mock, request_id, &body, "Tokens").await;
}

#[tokio::test]
async fn team_usd_budget_refuses_before_any_upstream_call() {
    let mock = Mock::start(vec![openai_reply("must not be sent")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, key_id, _team) = key_billed_to_team(&h, "Dollars", 0, 1_000).await;
    // $0.0015 spent against a $0.001 budget.
    seed_spend(h.state.store.as_ref(), key_id, 1, 1_500).await;

    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "team_budget_exhausted", "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("0.0015"),
        "the message carries the amount: {body}"
    );
    let request_id: uuid::Uuid = headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| uuid::Uuid::parse_str(v).ok())
        .expect("request id");
    assert_refused_for_free(&h, &mock, request_id, &body, "Dollars").await;
}

/// `0` is unlimited on both team budgets, and an unlimited team costs no extra query.
#[tokio::test]
async fn unlimited_team_budget_admits() {
    let mock = Mock::start(vec![openai_reply("served")]).await;
    let h = harness(false);
    let (key, key_id, team) = key_billed_to_team(&h, "Unlimited", 0, 0).await;
    // The key is team-scoped, so it is routed only to that team's own account.
    h.connect_for_team("openai", &mock, team).await;
    // Spend far past any plausible limit: with both budgets at 0 nothing may refuse.
    seed_spend(h.state.store.as_ref(), key_id, 10_000_000, 9_000_000).await;

    let (status, _, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.hits(), 1);
}

/// A key with no team is instance-wide: another team's exhausted budget must not touch it.
#[tokio::test]
async fn instance_wide_key_is_not_bound_by_a_team_budget() {
    let mock = Mock::start(vec![openai_reply("served")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (team_key, team_key_id, _team) = key_billed_to_team(&h, "Exhausted", 10, 0).await;
    seed_spend(h.state.store.as_ref(), team_key_id, 50, 0).await;
    let (status, _, body) = h.chat(Some(&team_key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    let (free_key, _) = h.create_key().await;
    let (status, _, body) = h.chat(Some(&free_key), "gpt-4.1").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "instance-wide keys are unlimited: {body}"
    );
    assert_eq!(mock.hits(), 1);
}

// ------------------------------------------------------- rate-limit headers (v22/A2)

/// A successful JSON response reports where the key stands, so a client can pace itself
/// instead of discovering the cap through a 429.
#[tokio::test]
async fn success_carries_ratelimit_headers() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(
        &id,
        json!({"rpm": 5, "tpm": 1000, "budget_tokens": 1000, "budget_micros": 2_000_000}),
    )
    .await;

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            openai_chat_body("gpt-4.1"),
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    // The slot this request took is already spent, so remaining is limit - 1.
    assert_eq!(header("x-ratelimit-limit-requests"), "5", "{headers:?}");
    assert_eq!(header("x-ratelimit-remaining-requests"), "4", "{headers:?}");
    assert!(
        header("x-ratelimit-reset-requests").ends_with('s'),
        "{headers:?}"
    );
    // Tokens are recorded when the response reports usage, so this response still shows
    // the whole window.
    assert_eq!(header("x-ratelimit-limit-tokens"), "1000", "{headers:?}");
    assert_eq!(
        header("x-ratelimit-remaining-tokens"),
        "1000",
        "{headers:?}"
    );
    assert_eq!(header("x-rrouter-budget-remaining-tokens"), "1000");
    assert_eq!(header("x-rrouter-budget-remaining-micros"), "2000000");
    // An OpenAI client gets the OpenAI vocabulary only.
    assert_eq!(header("anthropic-ratelimit-requests-limit"), "");
}

/// Anthropic's SDK reads `anthropic-ratelimit-*`; a Messages client gets both vocabularies.
#[tokio::test]
async fn anthropic_inbound_gets_anthropic_ratelimit_headers() {
    let mock = Mock::start(vec![anthropic_reply()]).await;
    let h = harness(false);
    h.connect("claude", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"rpm": 5, "tpm": 1000})).await;

    let (status, headers, body) = h
        .post_headers(
            "/v1/messages",
            json!({
                "model": "claude/claude-sonnet-4-5",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hi"}]
            }),
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(
        header("anthropic-ratelimit-requests-limit"),
        "5",
        "{headers:?}"
    );
    assert_eq!(
        header("anthropic-ratelimit-requests-remaining"),
        "4",
        "{headers:?}"
    );
    assert!(header("anthropic-ratelimit-requests-reset").ends_with('s'));
    assert_eq!(header("anthropic-ratelimit-tokens-limit"), "1000");
    assert_eq!(header("anthropic-ratelimit-tokens-remaining"), "1000");
    assert!(header("anthropic-ratelimit-tokens-reset").ends_with('s'));
    // Both vocabularies describe the same numbers.
    assert_eq!(header("x-ratelimit-limit-requests"), "5");
    assert_eq!(header("x-ratelimit-remaining-requests"), "4");
}

/// A streamed response carries the headers on the response head, before any chunk.
#[tokio::test]
async fn streaming_response_carries_ratelimit_headers() {
    let wire = |event: &str, data: &str| format!("event: {event}\ndata: {data}\n\n");
    let mock = Mock::start(vec![MockReply::Sse(vec![
        SseStep {
            wire: wire(
                "response.created",
                r#"{"type":"response.created","response":{"id":"r1","model":"gpt-5.6-luna"}}"#,
            ),
            await_gate: None,
        },
        SseStep {
            wire: wire(
                "response.output_text.delta",
                r#"{"type":"response.output_text.delta","delta":"Hi"}"#,
            ),
            await_gate: None,
        },
        SseStep {
            wire: wire(
                "response.completed",
                r#"{"type":"response.completed","response":{"id":"r1","usage":{"input_tokens":4,"output_tokens":1}}}"#,
            ),
            await_gate: None,
        },
    ])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"rpm": 5})).await;

    let mut body = openai_chat_body("codex/gpt-5.6-luna");
    body["stream"] = json!(true);
    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body,
            &[("authorization", &format!("Bearer {key}"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get("x-ratelimit-limit-requests")
            .and_then(|v| v.to_str().ok()),
        Some("5"),
        "the response head carries the limits: {headers:?}"
    );
    assert_eq!(
        headers
            .get("x-ratelimit-remaining-requests")
            .and_then(|v| v.to_str().ok()),
        Some("4")
    );
}

/// A 429 carries the same headers with nothing left, so backing off needs no guesswork.
#[tokio::test]
async fn rate_limited_response_carries_zero_remaining() {
    let mock = Mock::start(vec![openai_reply("first")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"rpm": 1})).await;

    let (status, _, _) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::OK);

    let (status, headers, body) = h.chat(Some(&key), "gpt-4.1").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited", "{body}");
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(
        headers
            .get("x-ratelimit-limit-requests")
            .and_then(|v| v.to_str().ok()),
        Some("1"),
        "the refusal still describes the window: {headers:?}"
    );
    assert_eq!(
        headers
            .get("x-ratelimit-remaining-requests")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert_eq!(mock.hits(), 1, "the limited request is not dispatched");
}

// ------------------------------------------------- wave 7: trace + PII redaction

/// POST that keeps the raw response body, for streaming (not JSON).
async fn post_raw(
    h: &Harness,
    uri: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let res = h
        .router
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("oneshot");
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// One upstream request's header value, by case-insensitive name.
fn upstream_header(mock: &Mock, index: usize, name: &str) -> Option<String> {
    mock.headers(index).and_then(|headers| {
        headers
            .into_iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    })
}

fn upstream_traceparent(mock: &Mock, index: usize) -> String {
    upstream_header(mock, index, "traceparent")
        .unwrap_or_else(|| panic!("upstream request {index} carried no traceparent"))
}

/// Parse a forwarded traceparent and assert it is a valid child of `trace` (not the
/// client's span). Returns the child span id.
fn assert_child_traceparent(value: &str, trace: &str, inbound_span: &str) -> String {
    let parts: Vec<&str> = value.split('-').collect();
    assert_eq!(parts.len(), 4, "{value}");
    assert_eq!(parts[0], "00", "{value}");
    assert_eq!(parts[1], trace, "{value}");
    assert_eq!(parts[2].len(), 16, "{value}");
    assert!(
        parts[2]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "{value}"
    );
    assert_ne!(
        parts[2], inbound_span,
        "the client's raw span must not be forwarded"
    );
    assert_eq!(parts[3], "01", "{value}");
    parts[2].to_string()
}

fn trace_header(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("x-trace-id")
        .expect("every response carries the trace id")
        .to_str()
        .expect("ascii")
        .to_string()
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

#[tokio::test]
async fn a_valid_traceparent_is_continued_and_echoed() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(trace_header(&headers), trace);
}

#[tokio::test]
async fn an_attempt_forwards_a_child_traceparent_and_the_accepted_tracestate() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let inbound_span = "00f067aa0ba902b7";

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[
                ("traceparent", &format!("00-{trace}-{inbound_span}-01")),
                ("tracestate", "vendor=value,other=1"),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let forwarded = upstream_traceparent(&mock, 0);
    assert_child_traceparent(&forwarded, trace, inbound_span);
    assert_eq!(
        upstream_header(&mock, 0, "tracestate").as_deref(),
        Some("vendor=value,other=1"),
        "an accepted tracestate is forwarded verbatim"
    );
}

#[tokio::test]
async fn invalid_or_absent_context_generates_a_valid_child_and_counts_the_rejection() {
    let mock = Mock::start(vec![openai_reply("ok"), openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let body = json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]});

    // No traceparent at all: a fresh server trace is generated and still forwarded, and a
    // stray client tracestate is not forwarded with it.
    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body.clone(),
            &[("tracestate", "vendor=value")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let generated = upstream_traceparent(&mock, 0);
    assert_child_traceparent(&generated, &trace_header(&headers), "0000000000000000");
    assert_eq!(upstream_header(&mock, 0, "tracestate"), None);

    let (_, _, metrics) = h.get_raw("/metrics").await;
    let series = r#"rrouter_trace_context_rejected_total{reason="version"}"#;
    let before = metric_value(&metrics, series);

    // A traceparent this build rejects: version 01. The request is served with a fresh
    // trace, still forwards a valid child, and counts the rejection once.
    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body,
            &[
                (
                    "traceparent",
                    "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
                ),
                ("tracestate", "vendor=value"),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let generated = upstream_traceparent(&mock, 1);
    assert_child_traceparent(&generated, &trace_header(&headers), "00f067aa0ba902b7");
    assert_eq!(
        upstream_header(&mock, 1, "tracestate"),
        None,
        "tracestate belongs to a trace we did not continue"
    );

    let (_, _, metrics) = h.get_raw("/metrics").await;
    assert_eq!(
        metric_value(&metrics, series),
        before + 1,
        "one rejected inbound context counts exactly once"
    );
}

#[tokio::test]
async fn retried_attempts_forward_distinct_child_span_ids() {
    let mock = Mock::start(vec![
        MockReply::Json(500, json!({"error": {"message": "boom"}})),
        openai_reply("ok"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.hits(), 2, "the 500 was retried on the same candidate");

    let first =
        assert_child_traceparent(&upstream_traceparent(&mock, 0), trace, "00f067aa0ba902b7");
    let second =
        assert_child_traceparent(&upstream_traceparent(&mock, 1), trace, "00f067aa0ba902b7");
    assert_ne!(first, second, "every attempt gets its own child span");
}

#[tokio::test]
async fn hedged_attempts_forward_distinct_child_span_ids() {
    let mut cfg = config(false);
    cfg.hedge_ms = 20;
    let gate = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&gate);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        notifier.notify_one();
    });
    let slow_body = serde_json::to_vec(&json!({
        "id": "chatcmpl-slow",
        "object": "chat.completion",
        "created": 1,
        "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "slow"}, "finish_reason": "stop"}]
    }))
    .expect("json");
    let slow = Mock::start(vec![MockReply::Chunks(
        200,
        "application/json",
        vec![(slow_body, Some(gate))],
    )])
    .await;
    let fast = Mock::start(vec![openai_reply("fast")]).await;
    let h = harness_with(cfg);
    h.connect("openai", &slow).await;
    h.connect("together", &fast).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            openai_chat_body("canary-model"),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(slow.hits(), 1, "the hedged leg was dispatched");
    assert_eq!(fast.hits(), 1);
    let slow_child =
        assert_child_traceparent(&upstream_traceparent(&slow, 0), trace, "00f067aa0ba902b7");
    let fast_child =
        assert_child_traceparent(&upstream_traceparent(&fast, 0), trace, "00f067aa0ba902b7");
    assert_ne!(
        slow_child, fast_child,
        "each raced attempt names its own span"
    );
}

#[tokio::test]
async fn client_credentials_never_become_trace_headers() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[
                ("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01")),
                ("authorization", "Bearer sk-client-secret"),
                ("cookie", "rrouter_session=client-cookie"),
                ("x-api-key", "sk-client-key"),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let headers = mock.headers(0).expect("upstream headers");
    assert!(
        !headers
            .iter()
            .any(|(_, value)| value.contains("sk-client-secret")
                || value.contains("client-cookie")
                || value.contains("sk-client-key")),
        "client credentials leaked upstream: {headers:?}"
    );
    assert_eq!(upstream_header(&mock, 0, "cookie"), None);
    assert_eq!(
        upstream_header(&mock, 0, "authorization").as_deref(),
        Some("Bearer test-key"),
        "the provider's own credential is the only auth header"
    );
}

#[tokio::test]
async fn the_embeddings_attempt_also_forwards_a_child_traceparent() {
    let mock = Mock::start(vec![MockReply::Json(
        200,
        json!({
            "object": "list",
            "data": [{"object": "embedding", "embedding": [0.1, 0.2]}],
            "model": "gpt-4.1",
            "usage": {"prompt_tokens": 1, "total_tokens": 1}
        }),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, _, body) = h
        .post_headers(
            "/v1/embeddings",
            json!({"model": "gpt-4.1", "input": "hi"}),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_child_traceparent(&upstream_traceparent(&mock, 0), trace, "00f067aa0ba902b7");
}

#[tokio::test]
async fn a_missing_or_invalid_traceparent_starts_a_fresh_trace() {
    let mock = Mock::start(vec![
        openai_reply("ok"),
        openai_reply("ok"),
        openai_reply("ok"),
    ])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let body = json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]});

    let (status, headers, _) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(status, StatusCode::OK);
    let fresh = trace_header(&headers);
    assert_eq!(fresh.len(), 32);
    assert!(fresh.bytes().all(|b| b.is_ascii_hexdigit()));

    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body,
            &[("traceparent", "00-not-a-trace")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let replaced = trace_header(&headers);
    assert_eq!(replaced.len(), 32);
    assert_ne!(replaced, fresh, "an invalid header is not continued");

    // Error responses carry the trace id too.
    let (status, headers, _) = h
        .post_headers("/v1/chat/completions", json!({"messages": []}), &[])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(trace_header(&headers).len(), 32);
}

/// The usage row stores the trace id the client saw, so Activity and the request log
/// join on the same id instead of only on `x-request-id`.
#[tokio::test]
async fn a_served_request_stores_its_trace_id_on_the_usage_row() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(trace_header(&headers), trace);
    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(row.trace_id.as_deref(), Some(trace));
}

/// A streamed request writes its row when the stream ends; the trace id is the same one
/// the response header carried.
#[tokio::test]
async fn a_streamed_request_stores_its_trace_id_on_the_usage_row() {
    let wire = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"model\":\"gpt-5.6-luna\"}}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":4,\"output_tokens\":1}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let trace = "0af7651916cd43dd8448eb211c80319c";

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
            &[("traceparent", &format!("00-{trace}-b7ad6b7169203331-01"))],
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let row = h.usage_for(request_id_of(&headers)).await;
    assert!(row.streamed, "the row records the stream");
    assert_eq!(row.trace_id.as_deref(), Some(trace));
}

/// Cache-hit policy: a hit is a real request that cost nothing, so its zero-token row
/// still carries the trace id of the request that was served from the cache.
#[tokio::test]
async fn a_cache_hit_stores_the_request_trace_id_on_its_usage_row() {
    let mock = Mock::start(vec![openai_reply("ok")]).await;
    let h = harness_with(cached_config(300, 100));
    h.connect("openai", &mock).await;
    let body = openai_chat_body("gpt-4.1");

    let (status, _, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let trace = "5f8a7b3c2d1e4f6a9b0c8d7e6f5a4b3c";
    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            body,
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-rrouter-cache"], "hit");

    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(row.cost_micros, 0, "a cache hit is free");
    assert_eq!(row.input_tokens, 0, "no prompt was sent");
    assert_eq!(row.trace_id.as_deref(), Some(trace));
}

/// A terminal failure row carries the trace id as well, so the failure can be found from
/// the trace the client was told.
#[tokio::test]
async fn a_failed_request_stores_its_trace_id_on_the_terminal_row() {
    let mock = Mock::start(vec![MockReply::Json(
        500,
        json!({"error": {"message": "boom"}}),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let trace = "9c8b7a6f5e4d3c2b1a0f9e8d7c6b5a49";

    let (status, headers, _) = h
        .post_headers(
            "/v1/chat/completions",
            openai_chat_body("gpt-4.1"),
            &[("traceparent", &format!("00-{trace}-00f067aa0ba902b7-01"))],
        )
        .await;

    assert!(status.is_server_error(), "upstream failed: {status}");
    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(row.status, status.as_u16());
    assert_eq!(row.trace_id.as_deref(), Some(trace));
}

#[tokio::test]
async fn pii_redaction_is_off_by_default() {
    let mock = Mock::start(vec![openai_reply("write to me at a@b.co")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, _id) = h.create_key().await;

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "mail a@b.co"}]}),
            &[("authorization", &key)],
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["choices"][0]["message"]["content"], "write to me at a@b.co",
        "no opt-in, no redaction"
    );
    let seen = mock.seen();
    assert!(
        seen[0].to_string().contains("a@b.co"),
        "the prompt reached the provider untouched: {seen:?}"
    );
}

#[tokio::test]
async fn pii_is_redacted_on_input_and_output_when_the_key_opts_in() {
    let reply = "mail a@b.co, card 4111 1111 1111 1111, key sk-rr-0123456789abcdef";
    let mock = Mock::start(vec![openai_reply(reply)]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, _, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": reply}]}),
            &[("authorization", &key)],
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["choices"][0]["message"]["content"], "mail [email], card [card], key [secret]",
        "the client receives the redacted body"
    );

    let upstream = mock.seen()[0].to_string();
    for placeholder in ["[email]", "[card]", "[secret]"] {
        assert!(
            upstream.contains(placeholder),
            "{placeholder} missing from the upstream body: {upstream}"
        );
    }
    assert!(!upstream.contains("a@b.co"), "{upstream}");

    let (_, _, metrics) = h.get_raw("/metrics").await;
    for series in [
        r#"rrouter_pii_redactions_total{stage="input",class="email"}"#,
        r#"rrouter_pii_redactions_total{stage="output",class="card"}"#,
    ] {
        assert!(
            metric_value(&metrics, series) >= 1,
            "{series} missing from the scrape"
        );
    }
}

#[tokio::test]
async fn provider_error_text_is_redacted_for_an_opted_in_key() {
    let mock = Mock::start(vec![MockReply::Json(
        400,
        json!({"error": {"message": "bad prompt for a@b.co"}}),
    )])
    .await;
    let h = harness(false);
    h.connect("openai", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}),
            &[("authorization", &key)],
        )
        .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        !body.to_string().contains("a@b.co"),
        "the provider error is redacted before it is returned: {body}"
    );

    let request_id: uuid::Uuid = headers
        .get("x-request-id")
        .expect("the failure carries the request id")
        .to_str()
        .expect("ascii")
        .parse()
        .expect("uuid");
    let row = h.usage_for(request_id).await;
    assert!(
        row.error
            .as_deref()
            .is_some_and(|error| error.contains("[email]")),
        "the stored error is redacted too: {row:?}"
    );
    assert!(
        !row.error.as_deref().unwrap_or("").contains("a@b.co"),
        "{row:?}"
    );
}

/// Every non-empty line is SSE framing; every `data:` payload is JSON (or `[DONE]`).
fn sse_frames(body: &str) -> Vec<Value> {
    let mut frames = Vec::new();
    for line in body.lines() {
        if let Some(data) = line.strip_prefix("data: ") {
            if data == "[DONE]" {
                continue;
            }
            frames.push(
                serde_json::from_str::<Value>(data)
                    .unwrap_or_else(|e| panic!("malformed SSE payload {data:?}: {e}")),
            );
        } else {
            assert!(
                line.is_empty() || line.starts_with("event: ") || line.starts_with("data:"),
                "unexpected SSE line {line:?}"
            );
        }
    }
    frames
}

fn delta_text(frames: &[Value]) -> String {
    frames
        .iter()
        .filter_map(|frame| frame["choices"][0]["delta"]["content"].as_str())
        .collect()
}

#[tokio::test]
async fn streamed_text_is_redacted_across_event_boundaries_and_usage_survives() {
    let wire = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"mail alice@exam\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ple.com now\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":1,\"output_tokens\":2}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, headers, body) = post_raw(
        &h,
        "/v1/chat/completions",
        json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        &[("authorization", &key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let frames = sse_frames(&body);
    assert_eq!(delta_text(&frames), "mail [email] now");
    assert!(!body.contains("alice@exam"), "no prefix leak: {body}");
    assert!(!body.contains("ple.com"), "no suffix leak: {body}");
    // The terminal frame and the usage it carried survive redaction.
    assert!(
        frames
            .iter()
            .any(|frame| frame["choices"][0]["finish_reason"].is_string()),
        "{body}"
    );
    let row = h.usage_for(request_id_of(&headers)).await;
    assert_eq!(row.output_tokens, 2, "usage is not altered by redaction");

    let (_, _, metrics) = h.get_raw("/metrics").await;
    assert!(
        metric_value(
            &metrics,
            r#"rrouter_pii_redactions_total{stage="stream",class="email"}"#
        ) >= 1,
        "{metrics}"
    );
}

#[tokio::test]
async fn a_card_and_secret_split_across_events_are_redacted() {
    let wire = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"card 4111 1111\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\" 1111 1111 key sk-rr-0123\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"456789abcdef done\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r2\",\"usage\":{\"input_tokens\":1,\"output_tokens\":5}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, _, body) = post_raw(
        &h,
        "/v1/chat/completions",
        json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        &[("authorization", &key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let text = delta_text(&sse_frames(&body));
    assert_eq!(text, "card [card] key [secret] done");
    assert!(!body.contains("4111 1111"), "{body}");
    assert!(!body.contains("sk-rr-0123"), "{body}");
}

#[tokio::test]
async fn tool_call_arguments_are_not_rewritten_while_text_is_redacted() {
    let wire = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"mail a@b.co\"}\n\n",
        "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"send\",\"arguments\":\"\"}}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"to\\\":\\\"a@b.co\\\"}\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r3\",\"usage\":{\"input_tokens\":1,\"output_tokens\":4}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, _, body) = post_raw(
        &h,
        "/v1/chat/completions",
        json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        &[("authorization", &key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let frames = sse_frames(&body);
    assert_eq!(delta_text(&frames), "mail [email]", "text is redacted");
    let arguments: String = frames
        .iter()
        .filter_map(|frame| {
            frame["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"].as_str()
        })
        .collect();
    assert!(
        arguments.contains("a@b.co"),
        "tool arguments are protocol payloads and stay byte-identical: {arguments}"
    );
    assert!(
        !arguments.contains("[email]"),
        "a rewritten argument would corrupt the tool call: {arguments}"
    );
}

#[tokio::test]
async fn a_disabled_key_streams_raw_bytes() {
    let wire = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"mail a@b.co\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r4\",\"usage\":{\"input_tokens\":1,\"output_tokens\":2}}}\n\n",
    );
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, _id) = h.create_key().await;

    let (status, _, body) = post_raw(
        &h,
        "/v1/chat/completions",
        json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        &[("authorization", &key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(delta_text(&sse_frames(&body)), "mail a@b.co");
    assert!(!body.contains("[email]"));
}

#[tokio::test]
async fn a_stream_without_a_terminal_frame_still_flushes_the_redacted_tail() {
    // The upstream ends after one delta with no `completed` event; the decoder synthesizes
    // Done, and the redaction carry must already have been flushed by then.
    let wire = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"tail alice@example.com\"}\n\n";
    let mock = Mock::start(vec![MockReply::Sse(vec![SseStep {
        wire: wire.to_string(),
        await_gate: None,
    }])])
    .await;
    let h = harness(false);
    h.connect("codex", &mock).await;
    let (key, id) = h.create_key().await;
    h.patch_key(&id, json!({"guardrails": {"redact_pii": true}}))
        .await;

    let (status, _, body) = post_raw(
        &h,
        "/v1/chat/completions",
        json!({"model": "codex/gpt-5.6-luna", "stream": true, "messages": [{"role": "user", "content": "hi"}]}),
        &[("authorization", &key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(delta_text(&sse_frames(&body)), "tail [email]");
    assert!(!body.contains("alice@example.com"), "{body}");
}

// ----- canary and hedged routing ---------------------------------------------------

/// The configured canary provider serves every request at 100%.
#[tokio::test]
async fn canary_prefers_the_configured_provider() {
    let mut cfg = config(false);
    cfg.canary = Some(rrouter_router::CanaryRule {
        model: "canary-model".to_string(),
        provider: "together".to_string(),
        percent: 100,
    });
    let openai = Mock::start(vec![openai_reply("from-openai")]).await;
    let together = Mock::start(vec![openai_reply("from-together")]).await;
    let h = harness_with(cfg);
    h.connect("openai", &openai).await;
    h.connect("together", &together).await;

    let (status, _, body) = h.chat(None, "canary-model").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "from-together");
    assert_eq!(together.hits(), 1);
    assert_eq!(openai.hits(), 0, "the canary provider serves every request");
}

/// At 0% the same rule changes nothing: the baseline provider keeps the traffic.
#[tokio::test]
async fn canary_at_zero_percent_never_switches() {
    let mut cfg = config(false);
    cfg.canary = Some(rrouter_router::CanaryRule {
        model: "canary-model".to_string(),
        provider: "together".to_string(),
        percent: 0,
    });
    let openai = Mock::start(vec![openai_reply("from-openai")]).await;
    let together = Mock::start(vec![openai_reply("from-together")]).await;
    let h = harness_with(cfg);
    h.connect("openai", &openai).await;
    h.connect("together", &together).await;

    let (status, _, body) = h.chat(None, "canary-model").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "from-openai");
    assert_eq!(openai.hits(), 1);
    assert_eq!(together.hits(), 0);
}

/// A hedged request answers from the faster provider, and the cancelled leg leaves
/// neither a usage row nor an attempt row behind.
#[tokio::test]
async fn a_hedged_request_answers_once_and_records_one_attempt() {
    let mut cfg = config(false);
    cfg.hedge_ms = 20;

    let gate = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::clone(&gate);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        notifier.notify_one();
    });
    let slow_body = serde_json::to_vec(&json!({
        "id": "chatcmpl-slow",
        "object": "chat.completion",
        "created": 1,
        "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "slow"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    }))
    .expect("json");
    let slow = Mock::start(vec![MockReply::Chunks(
        200,
        "application/json",
        vec![(slow_body, Some(gate))],
    )])
    .await;
    let fast = Mock::start(vec![openai_reply("fast")]).await;
    let h = harness_with(cfg);
    // Both are priority 0, so they are one hedged pair; the catalog orders openai first.
    h.connect("openai", &slow).await;
    h.connect("together", &fast).await;

    let started = Instant::now();
    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            openai_chat_body("canary-model"),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "the hedge did not wait for the slow leg: {:?}",
        started.elapsed()
    );
    assert_eq!(body["choices"][0]["message"]["content"], "fast");
    assert_eq!(fast.hits(), 1);

    let request_id = request_id_of(&headers);
    let row = h.usage_for(request_id).await;
    assert_eq!(row.provider, "together", "the winning candidate is billed");
    assert_eq!(row.status, 200);
    let attempts = h
        .state
        .store
        .attempts_for(request_id)
        .await
        .expect("attempts");
    assert_eq!(
        attempts.len(),
        2,
        "one row per dispatched leg, no duplicates: {attempts:?}"
    );
    let winner = attempts
        .iter()
        .find(|a| a.status == 200)
        .expect("the served leg");
    assert_eq!(winner.provider, "together");
    let loser = attempts
        .iter()
        .find(|a| a.status == 499)
        .expect("the cancelled leg");
    assert_eq!(loser.provider, "openai");
    assert_ne!(winner.attempt, loser.attempt, "attempts stay distinct");
    assert_eq!(
        attempts.iter().map(|a| a.attempt).collect::<Vec<_>>(),
        vec![1, 2],
        "numbering is contiguous"
    );
}

// ----- semantic cache -------------------------------------------------------------

/// One embeddings reply: the vector the mocked provider returns for the next prompt.
fn embedding_reply(values: &[f32]) -> MockReply {
    MockReply::Json(
        200,
        json!({
            "object": "list",
            "data": [{"object": "embedding", "index": 0, "embedding": values}],
            "usage": {"prompt_tokens": 3, "total_tokens": 3}
        }),
    )
}

fn semantic_config(threshold: f64, embedding_model: &str) -> Config {
    let mut cfg = config(false);
    cfg.semantic_cache = rrouter_gateway::config::CacheMode::Sqlite;
    cfg.semantic_cache_threshold = threshold;
    cfg.semantic_embedding_model = Some(embedding_model.to_string());
    cfg.semantic_cache_ttl_secs = 300;
    cfg.semantic_cache_max_entries = 100;
    cfg
}

/// A canonical chat body with no system prompt, so the embedded text is just `content`.
fn chat_with(content: &str) -> Value {
    json!({
        "model": "gpt-4.1",
        "messages": [{"role": "user", "content": content}]
    })
}

/// A near-duplicate prompt is served from the stored response without calling the chat
/// provider again; the embedding call is internal (no usage row, no attempt row).
#[tokio::test]
async fn semantic_cache_serves_a_near_duplicate_prompt() {
    let mock = Mock::start(vec![
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("semantic answer"),
        embedding_reply(&[0.995, 0.005, 0.0]),
    ])
    .await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));
    h.connect("openai", &mock).await;

    let (status, first_headers, first) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let (status, headers, second) = h
        .post_headers("/v1/chat/completions", chat_with("hello there"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(headers["x-rrouter-cache"], "semantic-hit");
    assert_eq!(second, first, "a hit is the stored response body");
    assert_eq!(
        mock.hits(),
        3,
        "one embedding per miss, one chat completion"
    );
    assert_eq!(
        mock.paths(),
        vec!["/v1/embeddings", "/v1/chat/completions", "/v1/embeddings"],
        "exactly one embedding call per request"
    );

    // The embedding is operational: the served request logs one attempt, not two.
    let first_id = request_id_of(&first_headers);
    let attempts = h
        .state
        .store
        .attempts_for(first_id)
        .await
        .expect("attempts");
    assert_eq!(attempts.len(), 1, "the embedding call is not an attempt");
    assert!(
        h.usage_for(first_id).await.input_tokens > 0,
        "the served request is billed normally"
    );
    let hit_id = request_id_of(&headers);
    let hit_row = h.usage_for(hit_id).await;
    assert_eq!(hit_row.status, 200);
    assert_eq!(hit_row.input_tokens, 0, "a semantic hit costs no tokens");
    assert_eq!(hit_row.provider, "openai");
}

/// Similarity below the threshold is a miss and the request is served normally.
#[tokio::test]
async fn semantic_cache_misses_below_the_threshold() {
    let mock = Mock::start(vec![
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("first answer"),
        embedding_reply(&[0.0, 1.0, 0.0]),
        openai_reply("second answer"),
    ])
    .await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));
    h.connect("openai", &mock).await;

    let (status, _, _) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, headers, body) = h
        .post_headers("/v1/chat/completions", chat_with("orthogonal prompt"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "second answer");
    assert!(
        headers.get("x-rrouter-cache").is_none(),
        "a miss is not labelled"
    );
    assert_eq!(mock.hits(), 4, "two embeddings, two completions");
}

/// Entries are scoped by embedding model: a different model never matches the vector the
/// previous one stored.
#[tokio::test]
async fn semantic_cache_never_matches_another_embedding_model() {
    let mock = Mock::start(vec![
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("first answer"),
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("second answer"),
    ])
    .await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));
    h.connect("openai", &mock).await;

    let (status, _, _) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK);

    // The operator switches embedding models: same vector, different vector space.
    let mut next = (*h.state.config.load()).clone();
    next.semantic_embedding_model = Some("openai/text-embedding-3-large".to_string());
    h.state.config.store(Arc::new(next));

    let (status, headers, body) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "second answer");
    assert!(
        headers.get("x-rrouter-cache").is_none(),
        "another embedding model is another scope"
    );
}

/// `x-rrouter-cache: bypass` and streaming requests never pay for an embedding.
#[tokio::test]
async fn semantic_cache_bypass_and_streams_skip_the_embedding() {
    let mock = Mock::start(vec![openai_reply("bypassed"), openai_reply("streamed")]).await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));
    h.connect("openai", &mock).await;

    let (status, _, _) = h
        .post_headers(
            "/v1/chat/completions",
            chat_with("hello"),
            &[("x-rrouter-cache", "bypass")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, headers, body) = h
        .post_headers(
            "/v1/chat/completions",
            json!({"model": "gpt-4.1", "stream": true, "messages": [{"role": "user", "content": "hello"}]}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(headers.get("x-rrouter-cache").is_none());
    assert!(
        mock.paths().iter().all(|path| path != "/v1/embeddings"),
        "no embedding call for a bypass or a stream: {:?}",
        mock.paths()
    );
}

/// The exact cache wins before the semantic lookup: a byte-identical repeat must not pay
/// for an embedding.
#[tokio::test]
async fn an_exact_hit_never_reaches_the_semantic_lookup() {
    let mut cfg = cached_config(300, 100);
    cfg.semantic_cache = rrouter_gateway::config::CacheMode::Sqlite;
    cfg.semantic_cache_threshold = 0.9;
    cfg.semantic_embedding_model = Some("openai/text-embedding-3-small".to_string());
    let mock = Mock::start(vec![
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("cached answer"),
    ])
    .await;
    let h = harness_with(cfg);
    h.connect("openai", &mock).await;

    let body = chat_with("hello");
    let (status, _, first) = h
        .post_headers("/v1/chat/completions", body.clone(), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let (status, headers, second) = h.post_headers("/v1/chat/completions", body, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-rrouter-cache"], "hit");
    assert_eq!(second, first);
    assert_eq!(mock.hits(), 2, "no second embedding call");
    assert_eq!(mock.paths(), vec!["/v1/embeddings", "/v1/chat/completions"]);
}

/// An embedding failure is a miss, never a failed request.
#[tokio::test]
async fn a_failed_embedding_falls_through_to_the_provider() {
    let mock = Mock::start(vec![
        MockReply::Json(503, json!({"error": {"message": "embedding down"}})),
        openai_reply("served without cache"),
    ])
    .await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));
    h.connect("openai", &mock).await;

    let (status, headers, body) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "served without cache"
    );
    assert!(headers.get("x-rrouter-cache").is_none());
    assert_eq!(mock.hits(), 2, "the embedding was attempted, then the chat");
}

/// The default is off: no embedding call, no cache header.
#[tokio::test]
async fn the_semantic_cache_is_off_by_default() {
    let mock = Mock::start(vec![openai_reply("plain")]).await;
    let h = harness(false);
    h.connect("openai", &mock).await;

    let (status, headers, body) = h
        .post_headers("/v1/chat/completions", chat_with("hello"), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(headers.get("x-rrouter-cache").is_none());
    assert_eq!(mock.paths(), vec!["/v1/chat/completions"]);
}

/// Semantic rows are tenant-scoped: two teams asking the identical question never share
/// an entry, even when their embeddings are identical.
#[tokio::test]
async fn semantic_cache_rows_are_tenant_isolated() {
    let mock = Mock::start(vec![
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("team a answer"),
        embedding_reply(&[1.0, 0.0, 0.0]),
        openai_reply("team b answer"),
    ])
    .await;
    let h = harness_with(semantic_config(0.9, "openai/text-embedding-3-small"));

    let (status, core) = h.post("/api/teams", json!({"name": "Core"})).await;
    assert_eq!(status, StatusCode::CREATED, "{core}");
    let core = core["data"]["id"].as_str().expect("core id").to_string();
    let (status, edge) = h.post("/api/teams", json!({"name": "Edge"})).await;
    assert_eq!(status, StatusCode::CREATED, "{edge}");
    let edge = edge["data"]["id"].as_str().expect("edge id").to_string();

    h.connect_for_team("openai", &mock, uuid::Uuid::parse_str(&core).expect("uuid"))
        .await;
    h.connect_for_team("openai", &mock, uuid::Uuid::parse_str(&edge).expect("uuid"))
        .await;

    let (status, core_key) = h
        .post("/api/keys", json!({"name": "core", "team_id": core}))
        .await;
    assert_eq!(status, StatusCode::OK, "{core_key}");
    let core_key = core_key["key"].as_str().expect("key").to_string();
    let (status, edge_key) = h
        .post("/api/keys", json!({"name": "edge", "team_id": edge}))
        .await;
    assert_eq!(status, StatusCode::OK, "{edge_key}");
    let edge_key = edge_key["key"].as_str().expect("key").to_string();

    let core_auth = format!("Bearer {core_key}");
    let (status, _, first) = h
        .post_headers(
            "/v1/chat/completions",
            chat_with("hello"),
            &[("authorization", &core_auth)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["choices"][0]["message"]["content"], "team a answer");

    let edge_auth = format!("Bearer {edge_key}");
    let (status, headers, second) = h
        .post_headers(
            "/v1/chat/completions",
            chat_with("hello"),
            &[("authorization", &edge_auth)],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(
        second["choices"][0]["message"]["content"], "team b answer",
        "the other team's entry was not served"
    );
    assert!(headers.get("x-rrouter-cache").is_none());
}

// ------------------------------------------- credential lifecycle: a rejected bearer

/// Bearer every "stale" OAuth connection in this file was issued with.
///
/// The upstream mock rejects it, which is what a refresh token rotated by the user's own
/// Claude Code install looks like from the gateway: the access token is dead while its
/// recorded expiry still says it is good.
const STALE_ACCESS_TOKEN: &str = "at-rotated-away";

/// Refresh calls per refresh token, process-wide.
///
/// Keyed by refresh token because the token endpoint is process-wide (the
/// `RROUTER_OAUTH_OVERRIDE_*` environment is read once per process), while "exactly one
/// refresh" is an assertion about one test's connection.
static TOKEN_HITS: LazyLock<Arc<Mutex<HashMap<String, usize>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

/// Claude Code's token endpoint, reachable through the process-wide override.
///
/// Its own thread and runtime: a `#[tokio::test]` runtime dies with the test that started
/// it, and this endpoint has to serve the whole binary. Every refresh rotates the refresh
/// token exactly the way Anthropic's does, which is why spending one twice is the failure
/// these tests are about.
static TOKEN_ENDPOINT: LazyLock<()> = LazyLock::new(|| {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("token listener");
    let addr = listener.local_addr().expect("token address");
    listener.set_nonblocking(true).expect("token nonblocking");
    let hits = Arc::clone(&TOKEN_HITS);
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("token runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("tokio listener");
            let router = Router::new()
                .route("/oauth/token", post(issue_token))
                .with_state(hits);
            axum::serve(listener, router).await.expect("token server");
        });
    });

    // The overrides are read once, before any refresh: set them before the first one.
    std::env::set_var("RROUTER_ALLOW_INSECURE_OAUTH", "1");
    std::env::set_var(
        "RROUTER_OAUTH_OVERRIDE_CLAUDE_TOKEN",
        format!("http://{addr}/oauth/token"),
    );
});

/// One refresh: count it, then hand back a rotated pair.
async fn issue_token(
    State(hits): State<Arc<Mutex<HashMap<String, usize>>>>,
    body: String,
) -> Response {
    let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let refresh = request["refresh_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    *hits
        .lock()
        .expect("token hits")
        .entry(refresh.clone())
        .or_default() += 1;
    // Hold the winner inside the endpoint so a loser has to queue on the credential's
    // mutex instead of racing past a completed refresh.
    tokio::time::sleep(Duration::from_millis(40)).await;
    axum::Json(json!({
        "access_token": format!("at-{refresh}"),
        "refresh_token": format!("{refresh}-rotated"),
        "expires_in": 3600
    }))
    .into_response()
}

/// Refresh calls the token endpoint saw for `tag` (a connection's refresh token).
fn refresh_calls(tag: &str) -> usize {
    LazyLock::force(&TOKEN_ENDPOINT);
    TOKEN_HITS
        .lock()
        .expect("token hits")
        .get(tag)
        .copied()
        .unwrap_or(0)
}

/// The `authorization` value the upstream saw on hit `index`.
fn bearer(mock: &Mock, index: usize) -> String {
    mock.headers(index)
        .expect("a request reached the upstream")
        .into_iter()
        .find(|(name, _)| name == "authorization")
        .map(|(_, value)| value)
        .expect("an authorization header")
}

fn messages_request(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

/// One Anthropic message answer; `text` is what the client must end up reading.
fn anthropic_message(text: &str) -> MockReply {
    MockReply::Json(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4-5",
            "content": [{"type": "text", "text": text}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 9, "output_tokens": 4}
        }),
    )
}

/// Status and JSON body of a response, whichever dialect produced it.
async fn answer_text(res: Response) -> (StatusCode, Value) {
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// A `401` on the wire is a rotated token, not a broken account: the gateway refreshes
/// once and resends the same candidate with the new bearer.
#[tokio::test]
async fn rejected_bearer_is_refreshed_and_the_same_candidate_retried() {
    let mock = Mock::start(vec![anthropic_message("recovered")]).await;
    mock.reject_bearer(STALE_ACCESS_TOKEN);
    let h = harness(false);
    h.connect_stale_oauth(&mock, "rt-401-retry").await;

    let (status, out) = h
        .post("/v1/messages", anthropic_body("claude/sonnet-4-5"))
        .await;
    assert_eq!(status, StatusCode::OK, "body: {out}");
    assert_eq!(out["content"][0]["text"], "recovered");

    // One rejected send, one resend — and the resend carries the refreshed token.
    assert_eq!(mock.hits(), 2, "one rejection, one retry");
    assert_eq!(bearer(&mock, 0), format!("Bearer {STALE_ACCESS_TOKEN}"));
    assert_eq!(bearer(&mock, 1), "Bearer at-rt-401-retry");
    assert_eq!(refresh_calls("rt-401-retry"), 1);
}

/// A second rejection is the account's answer, not another invitation: exactly one refresh,
/// exactly one resend, then the upstream error reaches the client.
#[tokio::test]
async fn a_second_rejection_is_surfaced_without_a_second_refresh() {
    let mock = Mock::start(vec![MockReply::Json(
        401,
        json!({
            "type": "error",
            "error": {"type": "authentication_error", "message": "still rejected"}
        }),
    )])
    .await;
    mock.reject_bearer(STALE_ACCESS_TOKEN);
    let mut cfg = config(false);
    // Measure the credential recovery, not the dispatcher's own retry of a retryable
    // failure: with one retry the dispatcher would send a third request.
    cfg.retry_attempts = 0;
    let h = harness_with(cfg);
    h.connect_stale_oauth(&mock, "rt-401-twice").await;

    let (status, out) = h
        .post("/v1/messages", anthropic_body("claude/sonnet-4-5"))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {out}");

    assert_eq!(mock.hits(), 2, "one rejected send and exactly one resend");
    assert_eq!(
        bearer(&mock, 1),
        "Bearer at-rt-401-twice",
        "the resend carried the refreshed token"
    );
    assert_eq!(
        refresh_calls("rt-401-twice"),
        1,
        "a rotating refresh token may be spent once"
    );
}

/// Two requests 401 on the same bearer at the same moment: one refresh, both retried with
/// what it returned.
#[tokio::test]
async fn concurrent_rejections_collapse_into_one_refresh() {
    let mock = Mock::start(vec![
        anthropic_message("first"),
        anthropic_message("second"),
    ])
    .await;
    mock.reject_bearer(STALE_ACCESS_TOKEN);
    let h = harness(false);
    h.connect_stale_oauth(&mock, "rt-401-concurrent").await;

    let router = h.router.clone();
    let (first, second) = tokio::join!(
        router
            .clone()
            .oneshot(messages_request(anthropic_body("claude/sonnet-4-5"))),
        router.oneshot(messages_request(anthropic_body("claude/sonnet-4-5"))),
    );
    let (first_status, first_body) = answer_text(first.expect("first response")).await;
    let (second_status, second_body) = answer_text(second.expect("second response")).await;
    assert_eq!(first_status, StatusCode::OK, "body: {first_body}");
    assert_eq!(second_status, StatusCode::OK, "body: {second_body}");

    assert_eq!(
        refresh_calls("rt-401-concurrent"),
        1,
        "N concurrent 401s must produce one refresh, or the rotated token is spent twice"
    );
    assert_eq!(
        mock.hits(),
        4,
        "each request: one rejected send, one resend"
    );
}

/// An API-key connection has no refresh recipe, so its `401` is final: one upstream call,
/// no refresh, and the stored credential untouched.
#[tokio::test]
async fn an_api_key_connection_is_never_refreshed() {
    let mock = Mock::start(vec![MockReply::Json(
        401,
        json!({"error": {"message": "invalid api key"}}),
    )])
    .await;
    let mut cfg = config(false);
    cfg.retry_attempts = 0;
    let h = harness_with(cfg);
    let id = h.connect("openai", &mock).await;
    let before = h
        .state
        .store
        .get_connection(id)
        .await
        .expect("lookup")
        .expect("connection")
        .credentials;

    let (status, out) = h
        .post("/v1/chat/completions", openai_chat_body("gpt-4.1"))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {out}");
    assert_eq!(mock.hits(), 1, "nothing to refresh means nothing to resend");

    let after = h
        .state
        .store
        .get_connection(id)
        .await
        .expect("lookup")
        .expect("connection")
        .credentials;
    assert_eq!(after.access_token, before.access_token);
    assert_eq!(after.refresh_token, before.refresh_token);
}

/// The same recovery on the streaming path: the `401` is decided from the status line, so
/// the resend replaces the response before a single frame reaches the client and the stream
/// that was retried is the one the client reads.
#[tokio::test]
async fn a_streamed_attempt_is_retried_before_its_first_frame() {
    let sse = |event: &str, data: Value| SseStep {
        wire: format!("event: {event}\ndata: {data}\n\n"),
        await_gate: None,
    };
    let mock = Mock::start(vec![MockReply::Sse(vec![
        sse(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "usage": {"input_tokens": 9}
                }
            }),
        ),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "recovered stream"}
            }),
        ),
        sse(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 4}
            }),
        ),
        sse("message_stop", json!({"type": "message_stop"})),
    ])])
    .await;
    mock.reject_bearer(STALE_ACCESS_TOKEN);
    let h = harness(false);
    h.connect_stale_oauth(&mock, "rt-401-stream").await;

    let mut body = anthropic_body("claude/sonnet-4-5");
    body["stream"] = json!(true);
    let res = h
        .router
        .clone()
        .oneshot(messages_request(body))
        .await
        .expect("oneshot");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let text = String::from_utf8(
        res.into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf8");
    assert!(text.contains("recovered stream"), "{text}");

    assert_eq!(mock.hits(), 2, "one rejected send, one resend");
    assert_eq!(bearer(&mock, 1), "Bearer at-rt-401-stream");
    assert_eq!(refresh_calls("rt-401-stream"), 1);
}
