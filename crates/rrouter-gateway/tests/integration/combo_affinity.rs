use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::{app, auth::Auth, config::Config, AppState};
use rrouter_router::{Catalog, Planner};
use rrouter_store::{ComboStrategy, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;

const MEMBERS: [&str; 3] = ["gpt-4.1", "gpt-4.2", "gpt-4.3"];

#[derive(Clone, Default)]
struct Upstream {
    served: Arc<Mutex<Vec<String>>>,
    down: Arc<Mutex<HashSet<String>>>,
}

impl Upstream {
    fn served(&self) -> Vec<String> {
        self.served.lock().expect("served").clone()
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.served.lock().expect("served"))
    }
}

async fn upstream_handler(
    State(up): State<Upstream>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let model = body["model"].as_str().unwrap_or_default().to_string();
    up.served.lock().expect("served").push(model.clone());
    if up.down.lock().expect("down").contains(&model) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"message": "down"}})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "created": 1,
            "model": model,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3}
        })),
    )
}

struct H {
    router: Router,
    up: Upstream,
    _data_dir: support::TempDir,
}

fn config() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("combo-affinity"),
        master_key: None,
        require_api_key: false,
        request_timeout_secs: 30,
        stream_first_byte_timeout_secs: 60,
        stream_idle_timeout_secs: 120,
        max_response_bytes: 32 * 1024 * 1024,
        max_error_body_bytes: 64 * 1024,
        connect_timeout_secs: 5,
        log_filter: "rrouter=error".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: None,
        max_concurrency: 0,
        max_attempts: 4,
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
        access_log: false,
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

async fn harness() -> H {
    let up = Upstream::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let upstream = Router::new()
        .route("/v1/chat/completions", post(upstream_handler))
        .with_state(up.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, upstream).await;
    });

    let config = config();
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
        planner: std::sync::Arc::new(Planner::new()),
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
        auth: Auth::load(&data_dir, false),
    });
    state
        .store
        .create_connection(
            "openai",
            "api_key",
            Credentials {
                api_key: Some("test-key".into()),
                base_url_override: Some(url),
                ..Credentials::default()
            },
            Some("mock"),
        )
        .await
        .expect("connection");
    let members: Vec<String> = MEMBERS.iter().map(|m| format!("openai/{m}")).collect();
    state
        .store
        .upsert_combo_with("rr", &members, ComboStrategy::RoundRobin, None)
        .await
        .expect("combo");
    H {
        router: app(state),
        up,
        _data_dir: data_dir,
    }
}

impl H {
    async fn turn(&self, first: &str, turns: usize) {
        let mut messages = vec![json!({"role": "user", "content": first})];
        for n in 1..turns {
            messages.push(json!({"role": "assistant", "content": format!("reply {n}")}));
            messages.push(json!({"role": "user", "content": format!("follow-up {n}")}));
        }
        let request = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model": "rr", "messages": messages}).to_string(),
            ))
            .expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
    }

    async fn first_member(&self, conversation: &str) -> String {
        self.turn(conversation, 1).await;
        self.up.take().remove(0)
    }
}

fn next_member(model: &str) -> &'static str {
    let at = MEMBERS.iter().position(|m| *m == model).expect("member");
    MEMBERS[(at + 1) % MEMBERS.len()]
}

#[tokio::test]
async fn one_conversation_keeps_its_member_across_turns() {
    let h = harness().await;
    for turns in 1..=3 {
        h.turn("plan the migration", turns).await;
    }
    let served = h.up.served();
    assert_eq!(served.len(), 3, "{served:?}");
    assert_eq!(
        served.iter().collect::<BTreeSet<_>>().len(),
        1,
        "every turn of one conversation reaches the same member: {served:?}"
    );
}

#[tokio::test]
async fn distinct_conversations_spread_across_members() {
    let h = harness().await;
    let mut landed = BTreeSet::new();
    for n in 0..12 {
        landed.insert(h.first_member(&format!("conversation {n}")).await);
    }
    assert!(
        landed.len() > 1,
        "twelve conversations must not all pin one member: {landed:?}"
    );
}

#[tokio::test]
async fn a_failing_first_member_falls_over_in_a_stable_order() {
    let h = harness().await;
    let home = h.first_member("plan the migration").await;
    h.up.down.lock().expect("down").insert(home.clone());

    for turns in 1..=3 {
        h.turn("plan the migration", turns).await;
        assert_eq!(
            h.up.take(),
            vec![home.clone(), next_member(&home).to_string()],
            "turn {turns}: home member fails, the next member serves"
        );
    }
}

#[tokio::test]
async fn smart_combo_calls_router_model_once_and_reuses_pinned_member_until_lease_expires() {
    let served = Arc::new(Mutex::new(Vec::<String>::new()));
    let router_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let served_clone = Arc::clone(&served);
    let router_calls_clone = Arc::clone(&router_calls);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let served = Arc::clone(&served_clone);
            let router_calls = Arc::clone(&router_calls_clone);
            async move {
                let model = body["model"].as_str().unwrap_or_default().to_string();
                let content = if model == "gpt-4.1-mini" {
                    router_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    r#"{"choice":"openai/gpt-4.2"}"#.to_string()
                } else {
                    served.lock().expect("served").push(model.clone());
                    "ok".to_string()
                };
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "chatcmpl-smart",
                        "object": "chat.completion",
                        "created": 1,
                        "model": model,
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": content}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 5, "completion_tokens": 3}
                    })),
                )
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, upstream).await;
    });

    let config = config();
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let routing = rrouter_gateway::config::RoutingSettings {
        session_lease_ttl_secs: 1,
        ..rrouter_gateway::config::RoutingSettings::default()
    };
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
        config: rrouter_gateway::config::ConfigSnapshot::new(config).with_routing(routing),
        started: std::time::Instant::now(),
        oauth: rrouter_auth::OAuthFlows::new(),
        counters: Default::default(),
        envelope_drops: Default::default(),
        providers: Default::default(),
        concurrency: std::sync::RwLock::new(None),
        proxy_clients: Default::default(),
        rtk_watermarks: Default::default(),
        auth: Auth::load(&data_dir, false),
    });
    state
        .store
        .create_connection(
            "openai",
            "api_key",
            Credentials {
                api_key: Some("test-key".into()),
                base_url_override: Some(url),
                ..Credentials::default()
            },
            Some("mock"),
        )
        .await
        .expect("connection");
    let members: Vec<String> = MEMBERS.iter().map(|m| format!("openai/{m}")).collect();
    state
        .store
        .upsert_combo_with(
            "smart",
            &members,
            ComboStrategy::Smart,
            Some("openai/gpt-4.1-mini"),
        )
        .await
        .expect("smart combo");

    let router = app(state);
    let send = |router: Router, prompt: &'static str| async move {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("x-rrouter-session", "smart-session-1")
            .body(Body::from(
                json!({
                    "model": "smart",
                    "messages": [{"role": "user", "content": prompt}]
                })
                .to_string(),
            ))
            .expect("request");
        let res = router.oneshot(req).await.expect("oneshot");
        assert_eq!(res.status(), StatusCode::OK);
    };

    send(router.clone(), "turn one").await;
    send(router.clone(), "turn two").await;
    send(router.clone(), "turn three").await;

    assert_eq!(
        router_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "router_model must be called only once while lease is active"
    );
    assert_eq!(
        *served.lock().expect("served"),
        vec!["gpt-4.2", "gpt-4.2", "gpt-4.2"]
    );

    tokio::time::sleep(Duration::from_millis(1100)).await;
    send(router.clone(), "turn four after expiry").await;
    assert_eq!(
        router_calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "router_model must be called again after lease expires"
    );
}
