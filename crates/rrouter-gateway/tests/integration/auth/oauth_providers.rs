use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::Store;
use serde_json::Value;
use tower::ServiceExt;

fn test_state() -> Arc<AppState> {
    Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client"),
        )),
        planner: std::sync::Arc::new(Planner::new()),
        dispatcher: Arc::new(Dispatcher::new(Breaker::new())),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client"),
        config: rrouter_gateway::config::ConfigSnapshot::from(Config {
            host: "127.0.0.1".parse().expect("host"),
            port: 0,
            data_dir: std::env::temp_dir(),
            master_key: None,
            require_api_key: false,
            request_timeout_secs: 5,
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
            semantic_embedding_timeout_ms: 1500,
        }),
        started: Instant::now(),
        oauth: rrouter_auth::OAuthFlows::new(),
        counters: Default::default(),
        envelope_drops: Default::default(),
        providers: Default::default(),
        concurrency: std::sync::RwLock::new(None),
        proxy_clients: Default::default(),
        rtk_watermarks: Default::default(),
        auth: rrouter_gateway::auth::Auth::load(&std::env::temp_dir(), false),
    })
}

#[tokio::test]
async fn providers_lists_only_registered_login_flows() {
    let response = app(test_state())
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/oauth/providers")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value: Value = serde_json::from_slice(&body).expect("json");
    let providers = value["data"].as_array().expect("provider list");
    assert_eq!(providers.len(), 7);

    let flow = |id: &str| {
        providers
            .iter()
            .find(|provider| provider["id"] == id)
            .unwrap_or_else(|| panic!("missing provider {id}"))["flow"]
            .as_str()
            .expect("flow")
    };
    assert_eq!(flow("claude"), "pkce");
    assert_eq!(flow("codex"), "pkce");
    assert_eq!(flow("github"), "device_code");
    assert_eq!(flow("google-antigravity"), "pkce");
    assert_eq!(flow("gemini-cli"), "pkce");
    assert_eq!(flow("qwen-code"), "device_code");
    assert_eq!(flow("openrouter"), "pkce");

    let manual = |id: &str| {
        providers
            .iter()
            .find(|provider| provider["id"] == id)
            .unwrap_or_else(|| panic!("missing provider {id}"))["manual"]
            .as_bool()
            .expect("manual")
    };
    assert!(manual("claude"), "manual uses the stable fallback port");
    assert!(manual("codex"));
    assert!(manual("google-antigravity"));
    assert!(manual("gemini-cli"));
    assert!(manual("openrouter"));
    assert!(!manual("github"), "device flow has no redirect");
    assert!(!manual("qwen-code"), "device flow has no redirect");
    assert!(!providers.iter().any(|provider| provider["id"] == "openai"));
}

#[tokio::test]
async fn openrouter_start_returns_its_callback_url_challenge() {
    let response = app(test_state())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/oauth/openrouter/start")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"manual":true}"#))
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(value["provider"], "openrouter");
    assert_eq!(value["flow"], "pkce");
    let challenge = &value["challenge"];
    assert_eq!(challenge["kind"], "pkce");
    assert_eq!(challenge["manual"], true);
    assert_eq!(challenge["redirect_uri"], "http://localhost:54545/callback");
    let authorize = challenge["authorize_url"].as_str().expect("url");
    assert!(authorize.contains("callback_url="), "{authorize}");
    assert!(!authorize.contains("redirect_uri="), "{authorize}");
    assert!(!authorize.contains("client_id="), "{authorize}");
    assert!(authorize.contains("code_challenge_method=S256"));
}
