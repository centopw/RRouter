use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_gateway::{app, auth::Auth, config::Config, AppState};
use rrouter_router::{Catalog, Planner};
use rrouter_store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;

struct H {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

const ADMIN_TOKEN: &str = "adm-test-team-allowlist";

fn config() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("team-allowlist"),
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
        admin_token: Some(ADMIN_TOKEN.into()),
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

fn harness() -> H {
    let config = config();
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let dispatcher = Arc::new(rrouter_gateway::state::dispatcher(&config));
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
        dispatcher,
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
    let router = app(Arc::clone(&state));
    H {
        state,
        router,
        _data_dir: data_dir,
    }
}

fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .map(|pair| pair.trim().to_string())
        .filter(|pair| pair.starts_with("rrouter_session="))
}

fn csrf(cookie: &str) -> [(&str, &str); 2] {
    [("cookie", cookie), ("x-rrouter-csrf", "1")]
}

impl H {
    async fn call(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder
            .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
            .expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn post(&self, uri: &str, body: Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let (status, _, out) = self.call(Method::POST, uri, Some(body), headers).await;
        (status, out)
    }

    async fn patch(&self, uri: &str, body: Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let (status, _, out) = self.call(Method::PATCH, uri, Some(body), headers).await;
        (status, out)
    }

    async fn setup(&self) -> String {
        let code = self.state.auth.code().unwrap_or_default();
        let (status, headers, body) = self
            .call(
                Method::POST,
                "/api/auth/setup",
                Some(json!({
                    "setup_code": code,
                    "name": "Ada Lovelace",
                    "email": "ada@example.com",
                    "password": "correct horse battery",
                })),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "setup: {body}");
        cookie_of(&headers).expect("owner cookie")
    }

    async fn team(&self, owner: &str, body: Value) -> Value {
        let (status, row) = self.post("/api/teams", body, &csrf(owner)).await;
        assert_eq!(status, StatusCode::CREATED, "team: {row}");
        row["data"].clone()
    }

    async fn key(&self, owner: &str, team_id: &str) -> (String, String) {
        let (status, row) = self
            .post(
                "/api/keys",
                json!({"name": "team key", "team_id": team_id}),
                &csrf(owner),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "key: {row}");
        (
            row["key"].as_str().expect("plaintext key").to_string(),
            row["id"].as_str().expect("key id").to_string(),
        )
    }

    async fn chat(&self, key: &str, model: &str) -> (StatusCode, Value) {
        let auth = format!("Bearer {key}");
        self.post(
            "/v1/chat/completions",
            json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}),
            &[("authorization", auth.as_str())],
        )
        .await
    }
}

fn denied(body: &Value) -> bool {
    body["error"]["code"] == "team_model_not_allowed"
}

#[tokio::test]
async fn a_team_allowlist_denies_a_model_for_every_key_in_the_team() {
    let h = harness();
    let owner = h.setup().await;
    let team = h
        .team(
            &owner,
            json!({"name": "Eng", "allowed_models": ["openai/gpt-4.1"]}),
        )
        .await;
    let team_id = team["id"].as_str().expect("team id").to_string();
    assert_eq!(team["allowed_models"], json!(["openai/gpt-4.1"]));
    let (key, _) = h.key(&owner, &team_id).await;

    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert!(denied(&body), "body: {body}");
    assert_eq!(body["error"]["type"], "permission_error");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("openai/gpt-4o"),
        "message names the model: {message}"
    );
    assert!(message.contains("Eng"), "message names the team: {message}");

    let (status, body) = h.chat(&key, "openai/gpt-4.1").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "an allowed model must pass admission: {body}"
    );
}

#[tokio::test]
async fn a_team_allowlist_matches_a_provider_glob_and_a_bare_model_id() {
    let h = harness();
    let owner = h.setup().await;
    let glob = h
        .team(
            &owner,
            json!({"name": "Claude", "allowed_models": ["claude/*"]}),
        )
        .await;
    let (glob_key, _) = h.key(&owner, glob["id"].as_str().expect("id")).await;

    let (status, body) = h.chat(&glob_key, "claude/claude-sonnet-4-5").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "glob admits the provider: {body}"
    );
    let (status, body) = h.chat(&glob_key, "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert!(denied(&body), "body: {body}");

    let bare = h
        .team(
            &owner,
            json!({"name": "Bare", "allowed_models": ["gpt-4.1-mini"]}),
        )
        .await;
    let (bare_key, _) = h.key(&owner, bare["id"].as_str().expect("id")).await;
    let (status, body) = h.chat(&bare_key, "openai/gpt-4.1-mini").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "a bare id matches on any provider: {body}"
    );
    let (status, body) = h.chat(&bare_key, "openai/gpt-4.1").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
}

#[tokio::test]
async fn the_team_allowlist_intersects_the_key_allowlist() {
    let h = harness();
    let owner = h.setup().await;
    let team = h
        .team(
            &owner,
            json!({"name": "Wide", "allowed_models": ["openai/*"]}),
        )
        .await;
    let (key, id) = h.key(&owner, team["id"].as_str().expect("id")).await;

    let (status, row) = h
        .patch(
            &format!("/api/keys/{id}"),
            json!({"allowed_models": ["openai/gpt-4.1"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "patch key: {row}");

    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "web both ways: {body}");
    assert_eq!(body["error"]["code"], "model_not_allowed", "body: {body}");
    let (status, body) = h.chat(&key, "openai/gpt-4.1").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "intersection keeps gpt-4.1: {body}"
    );

    let narrow = h
        .team(
            &owner,
            json!({"name": "Narrow", "allowed_models": ["openai/gpt-4.1"]}),
        )
        .await;
    let (key, id) = h.key(&owner, narrow["id"].as_str().expect("id")).await;
    let (status, row) = h
        .patch(
            &format!("/api/keys/{id}"),
            json!({"allowed_models": ["openai/*"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "patch key: {row}");

    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    assert!(denied(&body), "the team side refuses: {body}");
    let (status, body) = h.chat(&key, "openai/gpt-4.1").await;
    assert_ne!(status, StatusCode::FORBIDDEN, "body: {body}");
}

#[tokio::test]
async fn clearing_the_team_allowlist_restores_every_model_immediately() {
    let h = harness();
    let owner = h.setup().await;
    let team = h
        .team(
            &owner,
            json!({"name": "Eng", "allowed_models": ["openai/gpt-4.1"]}),
        )
        .await;
    let team_id = team["id"].as_str().expect("id").to_string();
    let (key, _) = h.key(&owner, &team_id).await;

    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");

    let (status, row) = h
        .patch(
            &format!("/api/teams/{team_id}"),
            json!({"allowed_models": null}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "patch team: {row}");
    assert_eq!(row["data"]["allowed_models"], Value::Null);

    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "the cached team row must be dropped on update: {body}"
    );
}

#[tokio::test]
async fn a_key_outside_any_team_is_unaffected_and_bad_refs_are_rejected() {
    let h = harness();
    let owner = h.setup().await;
    let team = h
        .team(
            &owner,
            json!({"name": "Eng", "allowed_models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(team["allowed_models"], json!(["openai/gpt-4.1"]));

    let (status, row) = h
        .post("/api/keys", json!({"name": "free agent"}), &csrf(&owner))
        .await;
    assert_eq!(status, StatusCode::OK, "key: {row}");
    let key = row["key"].as_str().expect("key").to_string();
    let (status, body) = h.chat(&key, "openai/gpt-4o").await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "no team, no team rule: {body}"
    );

    let (status, body) = h
        .post(
            "/api/teams",
            json!({"name": "Bad", "allowed_models": "openai/*"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("allowed_models"),
        "body: {body}"
    );
}
