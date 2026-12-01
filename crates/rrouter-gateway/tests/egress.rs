//! Egress pool: config, registry, limits, bucket selection, health, admin API and the
//! free-mode dispatch that leaves through a member.
//!
//! The harness follows `tests/free_mode.rs`: the real router over `oneshot`, plus real
//! local HTTP relays so the dispatch under test goes through the wire (auth header,
//! path and breaker included) rather than a stub.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;

// ---------------------------------------------------------------- mock relays

/// A relay that reports its egress identity on `/health` and answers chat completions.
#[derive(Clone)]
struct Relay {
    ip: String,
    colo: String,
    label: String,
    /// Whether `/health` advertises per-request key passthrough (`keys`).
    keys: bool,
    /// Whether `/health` advertises `x-edge-target` support (`targets`).
    targets_ok: bool,
    hits: Arc<AtomicUsize>,
    /// The `x-edge-key` each request carried, so a test can prove the account credential
    /// never reaches a member that is not allowed to carry it.
    edge_keys: Arc<Mutex<Vec<String>>>,
}

impl Relay {
    fn new(ip: &str, label: &str) -> Self {
        Self {
            ip: ip.to_string(),
            colo: "TEST".to_string(),
            label: label.to_string(),
            keys: true,
            targets_ok: true,
            hits: Arc::new(AtomicUsize::new(0)),
            edge_keys: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn without_keys(mut self) -> Self {
        self.keys = false;
        self
    }

    fn without_targets(mut self) -> Self {
        self.targets_ok = false;
        self
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn edge_keys(&self) -> Vec<String> {
        self.edge_keys.lock().expect("edge keys").clone()
    }
}

async fn relay_health(State(relay): State<Relay>) -> Response {
    axum::Json(json!({
        "ok": true,
        "runtime": "test",
        "egress": [{ "ip": relay.ip, "colo": relay.colo }],
        "upstreams": ["test"],
        "chain": ["test"],
        "targets": relay.targets_ok,
        "keys": relay.keys,
        "configured": true,
    }))
    .into_response()
}

impl Relay {
    fn record(&self, edge_key: &str) {
        self.hits.fetch_add(1, Ordering::SeqCst);
        self.edge_keys
            .lock()
            .expect("edge keys")
            .push(edge_key.to_string());
    }
}

async fn relay_chat(
    State(relay): State<Relay>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    relay.record(
        headers
            .get("x-edge-key")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default(),
    );
    let streaming = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|body| body.get("stream").and_then(Value::as_bool))
        .unwrap_or(false);
    if streaming {
        let chunk = json!({
            "id": "chatcmpl-stream",
            "object": "chat.completion.chunk",
            "model": "mock-seed",
            "choices": [{ "index": 0, "delta": { "role": "assistant", "content": format!("from {}", relay.label) }, "finish_reason": null }],
        });
        let finish = json!({
            "id": "chatcmpl-stream",
            "object": "chat.completion.chunk",
            "model": "mock-seed",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        });
        let body = format!("data: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n");
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(body))
            .expect("sse response");
    }
    axum::Json(json!({
        "id": format!("chatcmpl-{}", relay.label),
        "object": "chat.completion",
        "model": "mock-seed",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": format!("from {}", relay.label) },
            "finish_reason": "stop",
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3 },
    }))
    .into_response()
}

/// The direct upstream of the imported free provider. If an egress is doing its job this
/// is never reached.
async fn direct_chat(State(relay): State<Relay>) -> Response {
    relay.record("");
    axum::Json(json!({
        "id": "chatcmpl-direct",
        "object": "chat.completion",
        "model": "mock-seed",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "from direct" },
            "finish_reason": "stop",
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
    }))
    .into_response()
}

async fn start_relay(relay: Relay) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind relay");
    let addr = listener.local_addr().expect("relay addr");
    let router = Router::new()
        .route("/health", get(relay_health))
        .route("/v1/chat/completions", post(relay_chat))
        .with_state(relay);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn start_direct(relay: Relay) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind direct");
    let addr = listener.local_addr().expect("direct addr");
    let router = Router::new()
        .route("/v1/chat/completions", post(direct_chat))
        .with_state(relay);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

// ----------------------------------------------------------------------- harness

struct Harness {
    state: Arc<AppState>,
    router: Router,
    data_dir: std::path::PathBuf,
}

fn config_at(data_dir: &Path) -> Config {
    config_at_with_token(data_dir, None)
}

fn config_at_with_token(data_dir: &Path, admin_token: Option<&str>) -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: data_dir.to_path_buf(),
        master_key: None,
        require_api_key: false,
        request_timeout_secs: 30,
        connect_timeout_secs: 5,
        log_filter: "rrouter=info".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: admin_token.map(str::to_string),
        max_concurrency: 0,
        max_attempts: 4,
        retry_attempts: 1,
        retry_base_ms: 200,
        retry_max_ms: 5000,
        shutdown_grace_secs: 20,
        strategy: Default::default(),
        cache: Default::default(),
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

async fn harness() -> Harness {
    harness_with_token(None).await
}

async fn harness_with_token(admin_token: Option<&str>) -> Harness {
    let config = config_at_with_token(
        &std::env::temp_dir().join(format!("rrouter-egress-{}", uuid::Uuid::new_v4())),
        admin_token,
    );
    let data_dir = config.data_dir.clone();
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let state = Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("client"),
        )),
        planner: Planner::new(),
        dispatcher: Arc::new(Dispatcher::new(Breaker::new())),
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
        concurrency: std::sync::RwLock::new(None),
        proxy_clients: Default::default(),
        auth: rrouter_gateway::auth::Auth::load(&data_dir, false),
    });
    let router = app(Arc::clone(&state));
    Harness {
        state,
        router,
        data_dir,
    }
}

impl Harness {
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

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
    }

    async fn patch(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("PATCH")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
    }

    async fn delete(&self, uri: &str) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("DELETE")
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    /// Import a one-provider free document whose account points at `direct`.
    async fn import_free_provider(&self, direct: &str) {
        let (status, body) = self
            .post(
                "/api/free-mode/import",
                json!({
                    "version": 1,
                    "routing": { "enabled": true },
                    "providers": [{
                        "provider": "mock-free",
                        "custom": {
                            "id": "mock-free",
                            "display": "Mock Free Host",
                            "base_url": direct,
                            "dialect": "chat",
                        },
                        "models": ["mock-seed"],
                        "accounts": [{ "label": "acc-1", "api_key": "direct-key" }],
                    }],
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = self
            .patch("/api/free-mode", json!({ "enabled": true }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn chat(&self, model: &str) -> (StatusCode, Value) {
        self.post(
            "/v1/chat/completions",
            json!({ "model": model, "messages": [{ "role": "user", "content": "hi" }] }),
        )
        .await
    }
}

fn acquire_at(state: &AppState, provider: &str, now: i64) -> Option<String> {
    state
        .egress()
        .acquire(provider, false, now)
        .map(|lease| lease.id)
}

fn acquire_keyed_at(state: &AppState, provider: &str, now: i64) -> Option<String> {
    state
        .egress()
        .acquire(provider, true, now)
        .map(|lease| lease.id)
}

/// Probe a member so its `/health` capability (`keys`) is known. Nothing in the pool is
/// eligible before its first successful probe.
async fn probe_all(state: &AppState, now: i64) {
    state.egress().probe(&state.http, None, now).await;
}

// ------------------------------------------------------------------------ tests

/// The admin API is the pool's single mutation surface: create, read, update, delete,
/// and every body is secret-free.
#[tokio::test]
async fn admin_api_creates_reads_updates_and_deletes_a_member() {
    let h = harness().await;
    let relay = Relay::new("203.0.113.7", "edge");
    let origin = start_relay(relay).await;

    let (status, created) = h
        .post(
            "/api/egress",
            json!({
                "id": "edge-a",
                "kind": "worker",
                "base_url": format!("{origin}/v1"),
                "secret": "edge-secret-material",
                "platforms": ["mock-free"],
                "max_rps": 2.0,
                "region_hint": "sin",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["created"], true);
    assert_eq!(created["member"]["id"], "edge-a");
    assert_eq!(created["member"]["kind"], "worker");
    assert_eq!(created["member"]["platform"], "worker");
    assert_eq!(created["member"]["platforms"][0], "mock-free");
    assert!(
        created["member"]["secret_ref"]
            .as_str()
            .is_some_and(|reference| reference.starts_with("file:")),
        "{created}"
    );
    assert!(
        !created.to_string().contains("edge-secret-material"),
        "the inline secret must never be echoed: {created}"
    );

    let (status, listed) = h.get("/api/egress").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["members"].as_array().expect("members").len(), 1);
    assert_eq!(listed["summary"]["total"], 1);
    assert_eq!(listed["summary"]["unknown"], 1, "not probed yet: {listed}");
    assert!(!listed.to_string().contains("edge-secret-material"));

    let (status, patched) = h
        .patch(
            "/api/egress/edge-a",
            json!({ "max_rps": 0.5, "enabled": false, "platforms": ["kilo", "ovh"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["member"]["max_rps"], 0.5);
    assert_eq!(patched["member"]["enabled"], false);
    assert_eq!(patched["member"]["platforms"].as_array().unwrap().len(), 2);

    let (status, removed) = h.delete("/api/egress/edge-a").await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["removed"], true);
    let (status, missing) = h.get("/api/egress/edge-a").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, listed) = h.get("/api/egress/pool").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["members"].as_array().unwrap().len(), 0);
}

/// Onboarding probes `/health`; two relays behind one egress IP are one bucket, not two.
#[tokio::test]
async fn onboarding_flags_duplicate_buckets_by_reported_ip() {
    let h = harness().await;
    let shared_a = start_relay(Relay::new("2a06:98c0:3600::103", "a")).await;
    let shared_b = start_relay(Relay::new("2a06:98c0:3600::103", "b")).await;
    let distinct = start_relay(Relay::new("54.255.235.172", "c")).await;

    for (id, origin) in [
        ("cf-a", shared_a.as_str()),
        ("cf-b", shared_b.as_str()),
        ("vc-a", distinct.as_str()),
    ] {
        let (status, body) = h
            .post(
                "/api/egress/onboard",
                json!({
                    "id": id,
                    "kind": "worker",
                    "base_url": format!("{origin}/v1"),
                    "secret": "k",
                    "platforms": ["mock-free"],
                }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["member"]["health"]["ok"], true, "{body}");
        let expected_ip = if id == "vc-a" {
            "54.255.235.172"
        } else {
            "2a06:98c0:3600::103"
        };
        assert_eq!(body["member"]["health"]["egress_ip"], expected_ip, "{body}");
    }

    let (_, listed) = h.get("/api/egress").await;
    let members = listed["members"].as_array().expect("members");
    let duplicate_of = |id: &str| {
        members
            .iter()
            .find(|member| member["id"] == id)
            .expect("member")["duplicate_bucket"]
            .clone()
    };
    assert_eq!(duplicate_of("cf-a"), true, "{listed}");
    assert_eq!(duplicate_of("cf-b"), true, "{listed}");
    assert_eq!(duplicate_of("vc-a"), false, "{listed}");
    assert_eq!(listed["summary"]["distinct_ips"], 2);
    assert_eq!(listed["summary"]["duplicate_buckets"], 2);
    assert_eq!(listed["summary"]["healthy"], 3);

    // Re-probing one member keeps the pool-wide duplicate view consistent.
    let (status, probed) = h.post("/api/egress/health", json!({ "id": "cf-a" })).await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["members"].as_array().unwrap().len(), 3);
}

/// Client-side ceilings stop the send before the upstream would answer 429.
#[tokio::test]
async fn client_side_rate_limits_skip_a_member_at_its_ceiling() {
    let state = harness().await;
    let pool = state.state.egress();
    let now = 1_700_000_000;
    let relay = start_relay(Relay::new("203.0.113.70", "limited")).await;

    pool.apply(
        rrouter_gateway::egress::MemberInput {
            id: Some("limited".into()),
            base_url: Some(format!("{relay}/v1")),
            secret: Some("relay-secret".into()),
            // 1 request per minute: a 2 req/min OVH ceiling is expressed as 1/30.
            max_rps: Some(1.0 / 60.0),
            max_rpd: Some(5),
            ..Default::default()
        },
        now,
    )
    .expect("member");
    probe_all(&state.state, now).await;

    assert_eq!(
        acquire_at(&state.state, "groq", now).as_deref(),
        Some("limited")
    );
    assert_eq!(
        acquire_at(&state.state, "groq", now),
        None,
        "the minute window is spent"
    );
    // Next minute: the per-second estimate replenishes, the daily count does not reset.
    assert_eq!(
        acquire_at(&state.state, "groq", now + 60).as_deref(),
        Some("limited")
    );

    // Daily ceiling: five sends already happened (one per minute); the sixth day-window
    // send is refused while the minute window has room.
    let mut minute = now + 120;
    let mut sent = 2;
    while sent < 5 {
        assert!(acquire_at(&state.state, "groq", minute).is_some());
        minute += 60;
        sent += 1;
    }
    assert_eq!(
        acquire_at(&state.state, "groq", minute),
        None,
        "max_rpd=5 refuses the sixth send"
    );
}

/// Three consecutive 429s trip the breaker; the member is skipped until the TTL, then
/// retried.
#[tokio::test]
async fn three_429s_quarantine_a_member_then_it_is_retried_after_the_ttl() {
    let h = harness().await;
    let pool = h.state.egress();
    let now = 1_700_000_000;
    let relay = start_relay(Relay::new("203.0.113.71", "flaky")).await;
    pool.apply(
        rrouter_gateway::egress::MemberInput {
            id: Some("flaky".into()),
            base_url: Some(format!("{relay}/v1")),
            secret: Some("relay-secret".into()),
            ..Default::default()
        },
        now,
    )
    .expect("member");
    probe_all(&h.state, now).await;

    assert_eq!(acquire_at(&h.state, "groq", now).as_deref(), Some("flaky"));
    for _ in 0..3 {
        pool.record_failure("flaky", Some(429), "upstream HTTP 429", now);
    }
    let view = pool.get("flaky").expect("member");
    assert!(
        view.quarantined_until.is_some_and(|until| until > now),
        "{view:?}"
    );
    assert_eq!(acquire_at(&h.state, "groq", now), None, "quarantined");
    assert_eq!(
        acquire_at(&h.state, "groq", now + 59),
        None,
        "still inside the TTL"
    );
    assert_eq!(
        acquire_at(&h.state, "groq", now + 60).as_deref(),
        Some("flaky"),
        "retried after the cooldown window"
    );
    assert!(pool
        .get("flaky")
        .expect("member")
        .quarantined_until
        .is_none());
}

/// A successful send closes the breaker; a 4xx that is not 429 does not trip it.
#[tokio::test]
async fn success_and_configuration_errors_do_not_quarantine() {
    let state = harness().await;
    let pool = state.state.egress();
    let now = 1_700_000_000;
    let relay = start_relay(Relay::new("203.0.113.72", "edge")).await;
    pool.apply(
        rrouter_gateway::egress::MemberInput {
            id: Some("edge".into()),
            base_url: Some(format!("{relay}/v1")),
            secret: Some("relay-secret".into()),
            ..Default::default()
        },
        now,
    )
    .expect("member");
    probe_all(&state.state, now).await;
    for _ in 0..3 {
        pool.record_failure("edge", Some(400), "bad model", now);
    }
    assert_eq!(
        acquire_at(&state.state, "groq", now).as_deref(),
        Some("edge")
    );
    pool.record_success("edge", now);
    let view = pool.get("edge").expect("member");
    assert_eq!(view.ok_count, 1);
    assert_eq!(view.fail_count, 3);
    assert_eq!(view.consecutive_failures, 0);
}

/// Selection prefers a distinct bucket; duplicates stay as standby instead of vanishing.
#[tokio::test]
async fn selection_prefers_a_distinct_bucket_and_keeps_duplicates_as_standby() {
    let h = harness().await;
    let relay_a = start_relay(Relay::new("198.51.100.1", "a")).await;
    let relay_b = start_relay(Relay::new("198.51.100.1", "b")).await;
    let relay_c = start_relay(Relay::new("198.51.100.2", "c")).await;
    for (id, origin) in [
        ("a", relay_a.as_str()),
        ("b", relay_b.as_str()),
        ("c", relay_c.as_str()),
    ] {
        let (status, body) = h
            .post(
                "/api/egress/onboard",
                json!({ "id": id, "base_url": format!("{origin}/v1"), "secret": "k", "platforms": ["groq"] }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let now = 1_700_000_000;
    for _ in 0..6 {
        assert_eq!(
            acquire_at(&h.state, "groq", now).as_deref(),
            Some("c"),
            "the only non-duplicate bucket wins every time"
        );
    }

    // With only duplicate buckets left, the pool still serves from one of them.
    h.state.egress().remove("c");
    let picked = acquire_at(&h.state, "groq", now).expect("standby member");
    assert!(picked == "a" || picked == "b", "{picked}");
}

/// Platform capability and health both gate dispatch: a member that cannot reach the
/// provider is not used, and an unreachable member is reported unhealthy.
#[tokio::test]
async fn platform_scope_and_health_gate_selection() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.9", "edge")).await;
    let (status, body) = h
        .post(
            "/api/egress/onboard",
            json!({
                "id": "kilo-only",
                "base_url": format!("{relay}/v1"),
                "secret": "k",
                "platforms": ["kilo"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let now = 1_700_000_000;
    assert_eq!(acquire_at(&h.state, "groq", now), None, "not in scope");
    assert_eq!(
        acquire_at(&h.state, "kilo", now).as_deref(),
        Some("kilo-only")
    );

    // A member with no reachable /health is reported unhealthy.
    let (status, body) = h
        .post(
            "/api/egress/onboard",
            json!({ "id": "dead", "base_url": "http://127.0.0.1:1/v1" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["member"]["health"]["ok"], false, "{body}");
    assert!(body["member"]["health"]["last_error"].is_string(), "{body}");
    let (_, listed) = h.get("/api/egress").await;
    assert_eq!(listed["summary"]["unhealthy"], 1, "{listed}");
}

/// A keyed free account is leased only to a member that is trusted **and** reached over
/// https; an untrusted or plaintext member never receives the account credential.
#[tokio::test]
async fn keyed_free_traffic_requires_a_trusted_https_member() {
    let h = harness().await;
    let direct = Relay::new("192.0.2.1", "direct");
    let direct_origin = start_direct(direct.clone()).await;
    h.import_free_provider(&direct_origin).await;

    let edge = Relay::new("203.0.113.50", "egress");
    let edge_origin = start_relay(edge.clone()).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "edge-for-mock",
                "kind": "worker",
                "base_url": format!("{edge_origin}/v1"),
                "secret": "edge-key",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, probed) = h
        .post("/api/egress/health", json!({ "id": "edge-for-mock" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(
        probed["members"][0]["health"]["keys"], true,
        "the relay advertised key passthrough: {probed}"
    );
    let now = 1_700_000_000;

    // Untrusted: keyless traffic may ride it, a keyed account may not.
    assert_eq!(
        acquire_at(&h.state, "mock-free", now).as_deref(),
        Some("edge-for-mock")
    );
    assert_eq!(acquire_keyed_at(&h.state, "mock-free", now), None);
    let (status, response) = h.chat("free:mock-free").await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["choices"][0]["message"]["content"], "from direct");
    assert_eq!(
        edge.hits(),
        0,
        "an untrusted member must not receive the account key"
    );
    assert!(edge.edge_keys().is_empty());

    // Trusted but plaintext http: still refused for a keyed send.
    let (status, patched) = h
        .patch("/api/egress/edge-for-mock", json!({ "trusted": true }))
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["member"]["trusted"], true);
    assert_eq!(
        acquire_keyed_at(&h.state, "mock-free", now),
        None,
        "https is required"
    );
    let (status, _) = h.chat("free:mock-free").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        edge.hits(),
        0,
        "a plaintext relay never carries a keyed account"
    );

    // Trusted + https + key-capable: the member is leaseable for a keyed send.
    let (status, patched) = h
        .patch(
            "/api/egress/edge-for-mock",
            json!({ "base_url": "https://relay.example/v1" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(
        acquire_keyed_at(&h.state, "mock-free", now).as_deref(),
        Some("edge-for-mock")
    );
    // Revoking trust immediately removes it from keyed selection.
    let (status, _) = h
        .patch("/api/egress/edge-for-mock", json!({ "trusted": false }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acquire_keyed_at(&h.state, "mock-free", now), None);
    assert_eq!(
        acquire_at(&h.state, "mock-free", now).as_deref(),
        Some("edge-for-mock")
    );
}

/// Streaming free-mode traffic keeps working (direct) when no member is trusted; the
/// member's own SSE relay path is covered by `edge/relay.test.mjs`.
#[tokio::test]
async fn streaming_free_mode_call_falls_back_direct_when_no_member_is_trusted() {
    let h = harness().await;
    let direct = Relay::new("192.0.2.3", "direct");
    let direct_origin = start_direct(direct.clone()).await;
    h.import_free_provider(&direct_origin).await;

    let edge = Relay::new("203.0.113.52", "egress-stream");
    let edge_origin = start_relay(edge.clone()).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "edge-stream",
                "base_url": format!("{edge_origin}/v1"),
                "secret": "edge-key",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, probed) = h
        .post("/api/egress/health", json!({ "id": "edge-stream" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");

    let response = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "model": "free:mock-free",
                        "stream": true,
                        "messages": [{ "role": "user", "content": "hi" }],
                    })
                    .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("oneshot");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("from direct"), "{text}");
    assert!(text.contains("[DONE]"), "{text}");
    assert_eq!(direct.hits(), 1);
    assert_eq!(edge.hits(), 0, "an untrusted member is skipped");
}

/// A relay that does not advertise key passthrough never receives a keyed free account:
/// the send stays direct, so the account credential is never replaced by the relay bearer.
#[tokio::test]
async fn keyed_send_stays_direct_when_the_relay_cannot_carry_the_key() {
    let h = harness().await;
    let direct = Relay::new("192.0.2.4", "direct");
    let direct_origin = start_direct(direct.clone()).await;
    h.import_free_provider(&direct_origin).await;

    let edge = Relay::new("203.0.113.53", "no-keys").without_keys();
    let edge_origin = start_relay(edge.clone()).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "no-keys",
                "base_url": format!("{edge_origin}/v1"),
                "secret": "edge-key",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The pool knows the member but never leases it: the relay cannot carry the send.
    let now = 1_700_000_000;
    assert!(
        h.state.egress().acquire("mock-free", true, now).is_none(),
        "a relay without key passthrough is unusable for a free-mode send"
    );

    let (status, response) = h.chat("free:mock-free").await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        response["choices"][0]["message"]["content"], "from direct",
        "{response}"
    );
    assert_eq!(direct.hits(), 1);
    assert_eq!(edge.hits(), 0, "a keyed send must not lose its account key");
}

/// An egress that does not list the provider is skipped, so the call falls back to the
/// account's own base URL.
#[tokio::test]
async fn out_of_scope_egress_is_skipped_and_direct_dispatch_still_works() {
    let h = harness().await;
    let direct = Relay::new("192.0.2.2", "direct");
    let direct_origin = start_direct(direct.clone()).await;
    h.import_free_provider(&direct_origin).await;

    let other = start_relay(Relay::new("203.0.113.51", "other")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "other-platform",
                "base_url": format!("{other}/v1"),
                "secret": "k",
                "platforms": ["kilo"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, response) = h.chat("free:mock-free").await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        response["choices"][0]["message"]["content"], "from direct",
        "{response}"
    );
    assert_eq!(direct.hits(), 1);
}

/// The pool survives a restart through `egress.json`; the inline secret is stored as a
/// `0600` file and only its reference is persisted.
#[tokio::test]
async fn pool_and_secrets_persist_across_a_restart() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.60", "edge")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "persisted",
                "base_url": format!("{relay}/v1"),
                "secret": "persisted-material",
                "platforms": ["mock-free"],
                "max_rps": 1.5,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let persisted = std::fs::read_to_string(h.data_dir.join("egress.json")).expect("pool file");
    assert!(persisted.contains("\"id\":\"persisted\""), "{persisted}");
    assert!(
        !persisted.contains("persisted-material"),
        "the secret must not be written to the pool file: {persisted}"
    );
    let secret_path = h
        .state
        .egress()
        .get("persisted")
        .expect("member")
        .secret_ref
        .expect("secret reference");
    let secret_file = secret_path.strip_prefix("file:").expect("file reference");
    assert_eq!(
        std::fs::read_to_string(secret_file).expect("secret file"),
        "persisted-material"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(secret_file)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "credential file must be private");
    }

    // A fresh snapshot over the same data dir is the next process start.
    let restarted = rrouter_gateway::config::ConfigSnapshot::new(config_at(&h.data_dir));
    let pool = restarted.egress();
    let member = pool.get("persisted").expect("member after restart");
    assert_eq!(member.platforms, vec!["mock-free".to_string()]);
    assert_eq!(member.max_rps, Some(1.5));
    let now = 1_700_000_000;
    pool.probe(&h.state.http, None, now).await;
    let lease = pool
        .acquire("mock-free", false, now)
        .expect("lease after restart");
    assert_eq!(lease.secret.as_deref(), Some("persisted-material"));
}

/// The config file's `egress.pool` schema is validated as a whole at load time.
#[tokio::test]
async fn config_file_rejects_an_invalid_egress_member() {
    use rrouter_gateway::config::Config as GatewayConfig;

    let dir = std::env::temp_dir().join(format!("rrouter-egress-cfg-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("rrouter.json");

    let valid = json!({
        "egress": { "pool": [{
            "id": "cf-edge-a",
            "kind": "worker",
            "base_url": "https://freellmapi-edge.example.workers.dev/v1",
            "secret_ref": "env:EDGE_KEY",
            "platforms": ["kilo", "ovh"],
            "max_rps": 0.0333,
            "region_hint": "hkg",
        }]}
    });
    std::fs::write(&path, valid.to_string()).expect("write valid");
    let env = |_name: &str| -> Option<String> { None };
    let loaded = GatewayConfig::load_reloadable(&path, &env).expect("valid pool");
    assert_eq!(loaded.config.port, rrouter_gateway::config::DEFAULT_PORT);

    let invalid = json!({
        "egress": { "pool": [{ "id": "bad id", "base_url": "https://x/v1" }] }
    });
    std::fs::write(&path, invalid.to_string()).expect("write invalid");
    let error = GatewayConfig::load_reloadable(&path, &env).expect_err("bad id");
    assert!(error.contains("egress"), "{error}");
    assert!(error.contains("id"), "{error}");

    let bad_rps = json!({
        "egress": { "pool": [{ "id": "x", "base_url": "https://x/v1", "max_rps": -1 }] }
    });
    std::fs::write(&path, bad_rps.to_string()).expect("write bad rps");
    let error = GatewayConfig::load_reloadable(&path, &env).expect_err("bad rps");
    assert!(error.contains("max_rps"), "{error}");
}

/// A relay that accepts the selected target is required too: with `ALLOW_TARGETS=0` a
/// relay reports `targets:false`, ignores `x-edge-target`, and would forward its own
/// PROXY_KEY upstream — the exact credential substitution the gate prevents.
#[tokio::test]
async fn key_capability_requires_targets_as_well_as_keys() {
    let h = harness().await;
    let relay = Relay::new("203.0.113.81", "no-targets").without_targets();
    let origin = start_relay(relay).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "no-targets",
                "base_url": format!("{origin}/v1"),
                "secret": "edge-key",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, probed) = h
        .post("/api/egress/health", json!({ "id": "no-targets" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["members"][0]["health"]["keys"], false, "{probed}");
    let now = 1_700_000_000;
    assert_eq!(acquire_at(&h.state, "mock-free", now), None);
    assert_eq!(acquire_keyed_at(&h.state, "mock-free", now), None);
}

/// Granting or revoking trust is audited; the detail names the flag, never a secret.
#[tokio::test]
async fn granting_trust_is_audited_without_secrets() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.82", "audited")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "audited",
                "base_url": format!("{relay}/v1"),
                "secret": "trust-secret-material",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["member"]["trusted"], false);

    let (status, patched) = h
        .patch("/api/egress/audited", json!({ "trusted": true }))
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["member"]["trusted"], true);

    let (status, log) = h.get("/api/audit?kind=egress.trusted").await;
    assert_eq!(status, StatusCode::OK, "{log}");
    let rows = log["data"].as_array().expect("audit rows");
    assert_eq!(rows.len(), 1, "{log}");
    let detail = rows[0]["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("audited"), "{detail}");
    assert!(detail.contains("trusted=true"), "{detail}");
    assert!(!log.to_string().contains("trust-secret-material"), "{log}");

    // Revoking is another audited transition.
    let (status, _) = h
        .patch("/api/egress/audited", json!({ "trusted": false }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, log) = h.get("/api/audit?kind=egress.trusted").await;
    let rows = log["data"].as_array().expect("audit rows");
    assert_eq!(rows.len(), 2, "{log}");
    assert!(rows.iter().any(|row| row["detail"]
        .as_str()
        .unwrap_or_default()
        .contains("trusted=false")));
}

/// The pool is re-armed after a restart: a member created from persisted state has no
/// capability until a probe runs, and the startup probe task performs it without blocking.
#[tokio::test]
async fn startup_probe_rearms_a_persisted_pool() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.83", "rearm")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "restart-me",
                "base_url": format!("{relay}/v1"),
                "secret": "k",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let now = 1_700_000_000;
    assert_eq!(
        acquire_at(&h.state, "mock-free", now),
        None,
        "an unprobed member is not dispatchable"
    );

    h.state.spawn_egress_health(std::time::Duration::ZERO);
    let mut ready = false;
    for _ in 0..300 {
        if h.state
            .egress()
            .get("restart-me")
            .is_some_and(|member| member.health.keys)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        ready,
        "the startup probe must re-establish the member capability"
    );
    assert!(acquire_at(&h.state, "mock-free", now).is_some());
}

/// `trusted` is an administrative grant: a non-admin credential can never set it, on
/// create, patch or onboarding. The routes sit behind the admin gate, so the refusal
/// happens before the handler; the member and the audit trail must both stay untouched.
#[tokio::test]
async fn non_admin_caller_can_never_set_trusted() {
    let h = harness_with_token(Some("admin-secret")).await;
    let relay = start_relay(Relay::new("203.0.113.84", "guarded")).await;

    let admin = |method: &str, uri: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", "Bearer admin-secret")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    };

    let (status, created) = h
        .call(admin(
            "POST",
            "/api/egress",
            json!({
                "id": "guarded",
                "base_url": format!("{relay}/v1"),
                "platforms": ["mock-free"],
            }),
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["member"]["trusted"], false);

    // An ordinary inference key: a non-admin credential, even from loopback.
    let (plain, key) = h
        .state
        .store
        .create_api_key(Some("reader"))
        .await
        .expect("api key");
    assert_eq!(key.scope, rrouter_store::KeyScope::Inference);

    let reader = |method: &str, uri: &str, body: Value| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {plain}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    };

    let (status, refused) = h
        .call(reader(
            "PATCH",
            "/api/egress/guarded",
            json!({ "trusted": true }),
        ))
        .await;
    assert!(status.is_client_error(), "{status} {refused}");

    let (status, refused) = h
        .call(reader(
            "POST",
            "/api/egress/onboard",
            json!({
                "id": "sneaky",
                "base_url": format!("{relay}/v1"),
                "trusted": true,
            }),
        ))
        .await;
    assert!(status.is_client_error(), "{status} {refused}");

    let (status, listed) = h.call(admin("GET", "/api/egress", Value::Null)).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["members"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["members"][0]["trusted"], false, "{listed}");

    let (status, audit) = h
        .call(admin("GET", "/api/audit?kind=egress.trusted", Value::Null))
        .await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    assert_eq!(
        audit["data"].as_array().expect("rows").len(),
        0,
        "a refused grant must not be audited as a change: {audit}"
    );

    // The admin path still grants it.
    let (status, granted) = h
        .call(admin(
            "PATCH",
            "/api/egress/guarded",
            json!({ "trusted": true }),
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{granted}");
    assert_eq!(granted["member"]["trusted"], true);
}

/// A member with no resolved relay secret cannot authenticate to the relay: `/health` is
/// open, so the probe succeeds, but the lease must be refused before a 401 is paid.
#[tokio::test]
async fn member_without_a_relay_secret_is_never_leased() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.85", "no-secret")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "no-secret",
                "base_url": format!("{relay}/v1"),
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, probed) = h
        .post("/api/egress/health", json!({ "id": "no-secret" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    assert_eq!(probed["members"][0]["health"]["keys"], true, "{probed}");
    let now = 1_700_000_000;
    assert_eq!(acquire_at(&h.state, "mock-free", now), None);
    assert_eq!(acquire_keyed_at(&h.state, "mock-free", now), None);
}

/// The relay rejecting RRouter's own credential is the member's failure: it is quarantined
/// for the long auth window and loses its capability, so the next request does not pay
/// another 401 (the dispatch path then replays the account directly).
#[tokio::test]
async fn relay_credential_refusal_quarantines_and_disables_the_member() {
    let h = harness().await;
    let relay = start_relay(Relay::new("203.0.113.86", "bad-secret")).await;
    let (status, body) = h
        .post(
            "/api/egress",
            json!({
                "id": "bad-secret",
                "base_url": format!("{relay}/v1"),
                "secret": "stale",
                "platforms": ["mock-free"],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, probed) = h
        .post("/api/egress/health", json!({ "id": "bad-secret" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{probed}");
    let now = 1_700_000_000;
    assert_eq!(
        acquire_at(&h.state, "mock-free", now).as_deref(),
        Some("bad-secret")
    );

    h.state.egress().record_refusal("bad-secret", now);
    let view = h.state.egress().get("bad-secret").expect("member");
    assert!(!view.health.keys);
    assert!(
        view.quarantined_until
            .is_some_and(|until| until >= now + 900),
        "{view:?}"
    );
    assert_eq!(
        view.last_error.as_deref(),
        Some("relay refused the credential")
    );
    assert_eq!(acquire_at(&h.state, "mock-free", now), None);
    // Still skipped for a short while; the long window is the auth quarantine.
    assert_eq!(acquire_at(&h.state, "mock-free", now + 300), None);
}
