use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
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
struct Upstream {
    hits: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Value>>>,
    reply: Arc<Mutex<Option<Value>>>,
    url: String,
}

impl Upstream {
    async fn start(reply: Value) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind upstream");
        let addr = listener.local_addr().expect("addr");
        let upstream = Upstream {
            hits: Arc::new(AtomicUsize::new(0)),
            seen: Arc::new(Mutex::new(Vec::new())),
            reply: Arc::new(Mutex::new(Some(reply))),
            url: format!("http://{addr}"),
        };
        let router = Router::new()
            .route("/{*path}", post(upstream_handle))
            .with_state(upstream.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        upstream
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().expect("seen").clone()
    }

    fn url(&self) -> String {
        self.url.clone()
    }
}

async fn upstream_handle(State(upstream): State<Upstream>, req: Request<Body>) -> Response {
    upstream.hits.fetch_add(1, Ordering::SeqCst);
    let bytes = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    upstream.seen.lock().expect("seen").push(body);
    let reply = upstream.reply.lock().expect("reply").clone();
    match reply {
        Some(value) => axum::Json(value).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Clone)]
struct Hook {
    hits: Arc<AtomicUsize>,
    plan: Arc<Mutex<Vec<HookReply>>>,
    seen: Arc<Mutex<Vec<Value>>>,
    secrets: Arc<Mutex<Vec<Option<String>>>>,
    stages: Arc<Mutex<Vec<String>>>,
    url: String,
}

#[derive(Clone)]
enum HookReply {
    Json(Value),
    Status(u16),
    Delay(u64, Value),
}

impl Hook {
    async fn start(plan: Vec<HookReply>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind hook");
        let addr = listener.local_addr().expect("addr");
        let hook = Hook {
            hits: Arc::new(AtomicUsize::new(0)),
            plan: Arc::new(Mutex::new(plan)),
            seen: Arc::new(Mutex::new(Vec::new())),
            secrets: Arc::new(Mutex::new(Vec::new())),
            stages: Arc::new(Mutex::new(Vec::new())),
            url: format!("http://{addr}/check"),
        };
        let router = Router::new()
            .route("/{*path}", post(hook_handle))
            .with_state(hook.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        hook
    }

    fn url(&self) -> String {
        self.url.clone()
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().expect("seen").clone()
    }

    fn secrets(&self) -> Vec<Option<String>> {
        self.secrets.lock().expect("secrets").clone()
    }

    fn stages(&self) -> Vec<String> {
        self.stages.lock().expect("stages").clone()
    }
}

async fn hook_handle(State(hook): State<Hook>, req: Request<Body>) -> Response {
    hook.hits.fetch_add(1, Ordering::SeqCst);
    let secret = req
        .headers()
        .get("x-guardrail-secret")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let stage = req
        .headers()
        .get("x-guardrail-stage")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    hook.seen.lock().expect("seen").push(body);
    hook.secrets.lock().expect("secrets").push(secret);
    hook.stages.lock().expect("stages").push(stage);
    let reply = {
        let mut plan = hook.plan.lock().expect("plan");
        if plan.is_empty() {
            HookReply::Json(json!({"action": "allow"}))
        } else {
            plan.remove(0)
        }
    };
    match reply {
        HookReply::Json(value) => axum::Json(value).into_response(),
        HookReply::Status(status) => StatusCode::from_u16(status)
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            .into_response(),
        HookReply::Delay(ms, value) => {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            axum::Json(value).into_response()
        }
    }
}

struct Harness {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

fn config() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("guardrail"),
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
        admin_token: None,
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

fn harness() -> Harness {
    let cfg = config();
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
        planner: Arc::new(Planner::new()),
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
    async fn connect(&self, provider: &str, upstream: &Upstream) {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            access_token: Some("test-token".into()),
            base_url_override: Some(upstream.url()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("mock"))
            .await
            .expect("connection");
    }

    async fn call(&self, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let res = self.router.clone().oneshot(req).await.expect("oneshot");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec();
        (status, headers, bytes)
    }

    async fn json(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        let mut payload = Body::empty();
        if let Some(value) = body {
            builder = builder.header("content-type", "application/json");
            payload = Body::from(value.to_string());
        }
        let (status, _, bytes) = self.call(builder.body(payload).expect("request")).await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.json("GET", uri, None).await
    }

    async fn put(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.json("PUT", uri, Some(body)).await
    }

    async fn configure(&self, hook: &Hook, mode: &str, timeout_ms: u64, fail_open: bool) -> Value {
        let (status, settings) = self
            .put(
                "/api/settings",
                json!({
                    "guardrail_url": hook.url(),
                    "guardrail_mode": mode,
                    "guardrail_timeout_ms": timeout_ms,
                    "guardrail_fail_open": fail_open,
                    "guardrail_secret": null,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{settings}");
        settings
    }

    async fn chat(&self, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let (status, _, bytes) = self.call(req).await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn metrics(&self) -> String {
        let (status, _, bytes) = self
            .call(
                Request::builder()
                    .method("GET")
                    .uri("/metrics")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        String::from_utf8_lossy(&bytes).to_string()
    }
}

fn counted(scrape: &str, series: &str) -> u64 {
    scrape
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix(series)?;
            rest.trim_start().parse().ok()
        })
        .unwrap_or(0)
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

fn openai_reply(content: &str) -> Value {
    json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    })
}

async fn reset(h: &Harness) {
    let (status, _) = h.put("/api/settings", json!({"guardrail_url": null})).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn pre_allow_forwards_the_prompt_and_counts_the_decision() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("hi")).await;
    let hook = Hook::start(vec![HookReply::Json(json!({"action": "allow"}))]).await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "pre", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(hook.hits(), 1);
    assert_eq!(hook.stages(), vec!["pre".to_string()]);
    let seen = hook.seen();
    assert_eq!(seen[0]["model"], "gpt-4.1");
    assert_eq!(seen[0]["messages"][1]["content"], "hello");
    assert_eq!(upstream.hits(), 1);
    let scrape = h.metrics().await;
    assert!(
        counted(
            &scrape,
            "rrouter_guardrail_external_total{stage=\"input\",result=\"allow\"}"
        ) >= 1,
        "decision must be counted"
    );
    reset(&h).await;
}

#[tokio::test]
async fn pre_block_refuses_before_dispatch() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("hi")).await;
    let hook = Hook::start(vec![HookReply::Json(
        json!({"action": "block", "reason": "no secrets in prompts"}),
    )])
    .await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "pre", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["type"], "guardrail_blocked", "{body}");
    assert_eq!(body["error"]["code"], "guardrail_blocked", "{body}");
    assert_eq!(body["error"]["message"], "no secrets in prompts", "{body}");
    assert_eq!(
        upstream.hits(),
        0,
        "a blocked prompt never reaches upstream"
    );
    let scrape = h.metrics().await;
    assert!(
        counted(
            &scrape,
            "rrouter_guardrail_external_total{stage=\"input\",result=\"block\"}"
        ) >= 1
    );
    reset(&h).await;
}

#[tokio::test]
async fn pre_redact_replaces_the_messages() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("hi")).await;
    let hook = Hook::start(vec![HookReply::Json(json!({
        "action": "redact",
        "messages": [{"role": "user", "content": "redacted prompt"}]
    }))])
    .await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "pre", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = upstream.seen();
    assert_eq!(seen[0]["messages"][0]["content"], "redacted prompt");
    assert_eq!(seen[0]["messages"].as_array().map(Vec::len), Some(1));
    reset(&h).await;
}

#[tokio::test]
async fn a_slow_hook_fails_open_by_default() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("hi")).await;
    let hook = Hook::start(vec![HookReply::Delay(400, json!({"action": "allow"}))]).await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "pre", 50, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(upstream.hits(), 1);
    let scrape = h.metrics().await;
    assert!(
        counted(
            &scrape,
            "rrouter_guardrail_external_total{stage=\"input\",result=\"error_open\"}"
        ) >= 1
    );
    reset(&h).await;
}

#[tokio::test]
async fn a_slow_hook_fails_closed_when_configured() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("hi")).await;
    let hook = Hook::start(vec![HookReply::Delay(400, json!({"action": "allow"}))]).await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "pre", 50, false).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["type"], "guardrail_blocked", "{body}");
    assert_eq!(body["error"]["code"], "guardrail_unavailable", "{body}");
    assert_eq!(upstream.hits(), 0);
    reset(&h).await;
}

#[tokio::test]
async fn post_block_refuses_the_completion() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("dangerous answer")).await;
    let hook = Hook::start(vec![HookReply::Json(
        json!({"action": "block", "reason": "unsafe completion"}),
    )])
    .await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "post", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["type"], "guardrail_blocked", "{body}");
    assert_eq!(body["error"]["message"], "unsafe completion", "{body}");
    assert_eq!(upstream.hits(), 1);
    assert_eq!(hook.seen()[0]["completion"], "dangerous answer");
    let scrape = h.metrics().await;
    assert!(
        counted(
            &scrape,
            "rrouter_guardrail_external_total{stage=\"output\",result=\"block\"}"
        ) >= 1
    );
    reset(&h).await;
}

#[tokio::test]
async fn post_redact_replaces_the_completion() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("dangerous answer")).await;
    let hook = Hook::start(vec![HookReply::Json(json!({
        "action": "redact",
        "text": "[removed by guardrail]"
    }))])
    .await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "post", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "[removed by guardrail]"
    );
    reset(&h).await;
}

#[tokio::test]
async fn a_post_hook_http_error_fails_open() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("answer")).await;
    let hook = Hook::start(vec![HookReply::Status(500)]).await;
    let h = harness();
    h.connect("openai", &upstream).await;
    h.configure(&hook, "post", 1500, true).await;

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "answer");
    reset(&h).await;
}

#[tokio::test]
async fn both_runs_pre_and_post_and_the_shared_secret_stays_write_only() {
    let _guard = lock_switches().await;
    let upstream = Upstream::start(openai_reply("answer")).await;
    let hook = Hook::start(vec![
        HookReply::Json(json!({"action": "allow"})),
        HookReply::Json(json!({"action": "allow"})),
    ])
    .await;
    let h = harness();
    h.connect("openai", &upstream).await;

    let (status, saved) = h
        .put(
            "/api/settings",
            json!({
                "guardrail_url": hook.url(),
                "guardrail_mode": "both",
                "guardrail_timeout_ms": 1500,
                "guardrail_fail_open": true,
                "guardrail_secret": "top-secret",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved.get("guardrail_secret").is_none(), "{saved}");
    assert_eq!(saved["guardrail_secret_set"], true, "{saved}");

    let (status, loaded) = h.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert!(loaded.get("guardrail_secret").is_none(), "{loaded}");
    assert_eq!(loaded["guardrail_secret_set"], true, "{loaded}");

    let (status, body) = h.chat(chat_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(hook.stages(), vec!["pre".to_string(), "post".to_string()]);
    assert_eq!(
        hook.secrets(),
        vec![
            Some("top-secret".to_string()),
            Some("top-secret".to_string())
        ]
    );

    let (status, cleared) = h
        .put("/api/settings", json!({"guardrail_secret": null}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["guardrail_secret_set"], false, "{cleared}");
    reset(&h).await;
}

#[tokio::test]
async fn the_settings_api_rejects_an_unusable_hook() {
    let _guard = lock_switches().await;
    let h = harness();

    for patch in [
        json!({"guardrail_url": "ftp://example.test/hook"}),
        json!({"guardrail_url": "not a url"}),
        json!({"guardrail_mode": "stream"}),
        json!({"guardrail_timeout_ms": 10}),
        json!({"guardrail_timeout_ms": 60_000}),
        json!({"guardrail_fail_open": "yes"}),
        json!({"guardrail_secret": "line\nbreak"}),
        json!({"guardrail_secret": ""}),
    ] {
        let (status, body) = h.put("/api/settings", patch.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{patch} → {body}");
    }

    let (status, body) = h.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["guardrail_url"], Value::Null, "{body}");
    assert_eq!(body["guardrail_mode"], "pre", "{body}");
    assert_eq!(body["guardrail_timeout_ms"], 1500, "{body}");
    assert_eq!(body["guardrail_fail_open"], true, "{body}");
}
