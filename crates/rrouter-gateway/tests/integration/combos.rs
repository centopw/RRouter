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

const ADMIN_TOKEN: &str = "adm-test-combos";

fn config() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("combos"),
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

fn auth_headers(cookie: &str) -> [(&str, &str); 1] {
    [("cookie", cookie)]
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

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let (status, _, body) = self.call(Method::GET, uri, None, headers).await;
        (status, body)
    }

    async fn post(&self, uri: &str, body: Value, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let (status, _, out) = self.call(Method::POST, uri, Some(body), headers).await;
        (status, out)
    }

    async fn delete(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, Value) {
        let (status, _, out) = self.call(Method::DELETE, uri, None, headers).await;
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

    async fn connect(&self, owner: &str, provider: &str, name: &str) -> String {
        let (status, row) = self
            .post(
                "/api/connections",
                json!({
                    "provider": provider,
                    "auth_type": "api_key",
                    "name": name,
                    "credentials": {"api_key": "sk-test"},
                }),
                &csrf(owner),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{row}");
        row["id"].as_str().expect("id").to_string()
    }

    async fn combo(&self, owner: &str, name: &str, models: &[&str]) -> Vec<String> {
        let (status, row) = self
            .post(
                "/api/combos",
                json!({"name": name, "models": models}),
                &csrf(owner),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        members(&row)
    }

    async fn combo_models(&self, owner: &str, name: &str) -> Vec<String> {
        let (status, body) = self.get("/api/combos", &auth_headers(owner)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .find(|row| row["name"] == json!(name))
            .map(members)
            .unwrap_or_default()
    }
}

fn members(row: &Value) -> Vec<String> {
    row["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(|model| model.as_str().map(str::to_string))
        .collect()
}

async fn custom_provider(h: &H, owner: &str, name: &str) -> String {
    let (status, row) = h
        .post(
            "/api/models/providers",
            json!({"name": name, "dialect": "openai", "base_url": "http://127.0.0.1:1"}),
            &csrf(owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    row["id"].as_str().expect("id").to_string()
}

#[tokio::test]
async fn removing_the_last_account_prunes_that_providers_combo_members() {
    let h = harness();
    let owner = h.setup().await;
    let acme = custom_provider(&h, &owner, "Acme").await;
    let first = h.connect(&owner, &acme, "one").await;
    let second = h.connect(&owner, &acme, "two").await;

    let mixed = format!("{acme}/alpha");
    let mixed_member = mixed.as_str();
    h.combo(&owner, "mixed", &[mixed_member, "claude/claude-sonnet-4-5"])
        .await;
    h.combo(&owner, "only", &[mixed_member]).await;

    let (status, body) = h
        .delete(&format!("/api/connections/{first}"), &csrf(&owner))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        h.combo_models(&owner, "mixed").await,
        vec![mixed.clone(), "claude/claude-sonnet-4-5".to_string()],
        "a second account keeps every member"
    );
    assert_eq!(h.combo_models(&owner, "only").await, vec![mixed.clone()]);

    let (status, body) = h
        .delete(&format!("/api/connections/{second}"), &csrf(&owner))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        h.combo_models(&owner, "mixed").await,
        vec!["claude/claude-sonnet-4-5".to_string()],
        "the dead member left, the catalog member stayed"
    );
    assert_eq!(
        h.combo_models(&owner, "only").await,
        vec![mixed.clone()],
        "a chain whose only member went is kept as written"
    );
}

async fn combo_row(h: &H, owner: &str, name: &str) -> Option<Value> {
    let (status, body) = h.get("/api/combos", &auth_headers(owner)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["name"] == json!(name))
        .cloned()
}

#[tokio::test]
async fn combo_tier_round_trips_and_never_changes_routing() {
    let h = harness();
    let owner = h.setup().await;
    let models = ["openai/gpt-4.1", "claude/claude-sonnet-4-5"];

    let (status, created) = h
        .post(
            "/api/combos",
            json!({"name": "keep-coding", "models": models, "tier": "subscription"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["tier"], "subscription");
    assert_eq!(created["strategy"], "fallback", "a tier is not a strategy");
    assert_eq!(members(&created), models.to_vec());

    let listed = combo_row(&h, &owner, "keep-coding").await.expect("listed");
    assert_eq!(listed["tier"], "subscription", "{listed}");

    let stored = h
        .state
        .store
        .get_combo("keep-coding")
        .await
        .expect("store")
        .expect("combo");
    assert_eq!(stored.tier, Some(rrouter_store::ComboTier::Subscription));

    let (status, plain) = h
        .post(
            "/api/combos",
            json!({"name": "plain", "models": ["openai/gpt-4.1"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plain}");
    assert_eq!(
        plain["tier"],
        Value::Null,
        "an unlabelled combo has no tier"
    );

    let (status, moved) = h
        .post(
            "/api/combos",
            json!({"name": "keep-coding", "models": models, "tier": "free"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(moved["tier"], "free");
    assert_eq!(members(&moved), models.to_vec(), "the chain is untouched");

    let (status, kept) = h
        .post(
            "/api/combos",
            json!({"name": "plain", "models": ["openai/gpt-4.1"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{kept}");

    let (status, cleared) = h
        .post(
            "/api/combos",
            json!({"name": "keep-coding", "models": models, "tier": null}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["tier"], Value::Null, "null clears the label");

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "bad-tier", "models": ["openai/gpt-4.1"], "tier": "premium"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("subscription"),
        "{body}"
    );
}

#[tokio::test]
async fn circular_aliases_and_combos_are_rejected_on_write() {
    let h = harness();
    let owner = h.setup().await;
    h.connect(&owner, "openai", "oai").await;

    let (status, body) = h
        .post(
            "/api/aliases",
            json!({"alias": "self-loop", "target": "self-loop"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("circular"),
        "{body}"
    );

    let (status, _) = h
        .post(
            "/api/combos",
            json!({"name": "chain-a", "models": ["openai/gpt-4.1"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = h
        .post(
            "/api/combos",
            json!({"name": "chain-b", "models": ["combo:chain-a"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "chain-a", "models": ["combo:chain-b"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("chain-a -> chain-b -> chain-a"),
        "{body}"
    );

    let (status, _) = h
        .post(
            "/api/aliases",
            json!({"alias": "alias-to-b", "target": "combo:chain-b"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "chain-a", "models": ["alias-to-b"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("circular"),
        "{body}"
    );
}

#[tokio::test]
async fn explain_route_returns_ordered_trail_and_honors_default_group() {
    let h = harness();
    let owner = h.setup().await;
    h.connect(&owner, "openai", "oai").await;
    h.connect(&owner, "claude", "ant").await;

    let layout = rrouter_store::LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![rrouter_store::LayoutGroup {
            id: "grp-team".to_string(),
            name: "Team Default".to_string(),
            slug: Some("team-default".to_string()),
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![rrouter_store::LayoutItem {
            provider: "claude".to_string(),
            id: "bare-team-model".to_string(),
            group: Some("grp-team".to_string()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    let preset = h
        .state
        .store
        .create_model_preset("Default", None, &layout, "test")
        .await
        .unwrap();
    h.state
        .store
        .set_default_model_preset(preset.id, "test")
        .await
        .unwrap();

    h.combo(&owner, "inner-team", &["bare-team-model"]).await;
    h.combo(
        &owner,
        "outer-team",
        &["openai/gpt-4.1", "combo:inner-team"],
    )
    .await;
    let (status, _) = h
        .post(
            "/api/aliases",
            json!({"alias": "team-entry", "target": "combo:outer-team"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = h
        .post(
            "/api/route/explain",
            json!({"model": "team-entry", "default_group": "team-default"}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let route = body["data"]["route"].as_array().expect("route array");
    assert_eq!(route.len(), 3, "{body}");
    assert_eq!(route[0]["kind"], "alias");
    assert_eq!(route[0]["name"], "team-entry");
    assert_eq!(route[1]["kind"], "combo");
    assert_eq!(route[1]["name"], "outer-team");
    assert_eq!(route[2]["kind"], "combo");
    assert_eq!(route[2]["name"], "inner-team");

    let candidates = body["data"]["candidates"]
        .as_array()
        .expect("candidates array");
    assert_eq!(candidates.len(), 2, "{body}");
    assert_eq!(candidates[0]["provider"], "openai");
    assert_eq!(candidates[0]["model"], "gpt-4.1");
    assert_eq!(candidates[1]["provider"], "claude");
    assert_eq!(candidates[1]["model"], "bare-team-model");
}
