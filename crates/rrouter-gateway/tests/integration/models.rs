use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::models_registry::{parse_models_dev, SOURCE_UPSTREAM};
use rrouter_gateway::provider_catalog::MAX_FETCHED_IDS;
use rrouter_gateway::routes::providers::migrate_legacy_custom_endpoints;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::{FreeModel, LayoutDocument, LayoutGroup, LayoutItem, ModelRow, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;

#[derive(Clone)]
struct Mock;

async fn mock_models(State(_mock): State<Mock>) -> Response {
    axum::Json(json!({
        "object": "list",
        "data": [{"id": "alpha"}, {"id": "beta"}, {"id": ""}, {"id": "alpha"}],
    }))
    .into_response()
}

async fn mock_chat(State(_mock): State<Mock>) -> Response {
    axum::Json(json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "pong"},
            "finish_reason": "stop",
        }],
        "usage": {"prompt_tokens": 3, "completion_tokens": 1},
    }))
    .into_response()
}

#[derive(Clone)]
struct SlowMock {
    gate: Arc<support::Gate>,
    hits: Arc<AtomicUsize>,
}

async fn slow_models(State(mock): State<SlowMock>) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    mock.gate.pass().await;
    mock_models(State(Mock)).await
}

async fn start_slow_mock() -> (String, SlowMock) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let mock = SlowMock {
        gate: Arc::new(support::Gate::new()),
        hits: Arc::new(AtomicUsize::new(0)),
    };
    let router = Router::new()
        .route("/v1/models", get(slow_models))
        .with_state(mock.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), mock)
}

async fn start_mock() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let router = Router::new()
        .route("/v1/models", get(mock_models))
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(Mock);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn rich_models() -> Response {
    axum::Json(json!({
        "object": "list",
        "data": [{
            "id": "deepseek-flash",
            "object": "model",
            "owned_by": "deepseek",
            "name": "DeepSeek-V4.1-Flash",
            "context_window": 1_048_576,
            "max_output_tokens": 393_216,
            "input_modalities": ["text", "image"],
            "output_modalities": ["text"],
            "effort": {
                "supported_levels": ["low", "high", "max"],
                "default_level": "high"
            },
            "api_capabilities": {
                "anthropic_messages": {
                    "system_prompt_update": "in-history",
                    "tool_update": "addition-only"
                }
            }
        }]
    }))
    .into_response()
}

async fn start_rich_mock() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let router = Router::new().route("/v1/models", get(rich_models));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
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
        data_dir: support::temp_path("test"),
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
    }
}

fn harness() -> Harness {
    let config = config();
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let state = Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("client"),
        )),
        planner: std::sync::Arc::new(Planner::new()),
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
        rtk_watermarks: Default::default(),
        auth: rrouter_gateway::auth::Auth::load(&data_dir, false),
    });
    let router = app(Arc::clone(&state));
    Harness {
        state,
        router,
        _data_dir: data_dir,
    }
}

impl Harness {
    async fn connect(&self, provider: &str, base_url: &str) -> String {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            base_url_override: Some(base_url.to_string()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("mock"))
            .await
            .expect("connection")
            .id
            .to_string()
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

    async fn get_with_bytes(&self, uri: &str) -> (StatusCode, usize, Value) {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        let res = self.router.clone().oneshot(req).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        let len = bytes.len();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, len, value)
    }

    async fn get_as(&self, uri: &str, token: &str) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    async fn post_as(&self, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
    }

    async fn send(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.send("POST", uri, body).await
    }

    async fn patch(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.send("PATCH", uri, body).await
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

    async fn models(&self) -> Vec<Value> {
        let (status, body) = self.get("/api/models").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"].as_array().expect("data").clone()
    }

    async fn item(&self, reference: &str) -> Value {
        self.models()
            .await
            .into_iter()
            .find(|item| item["ref"] == reference)
            .unwrap_or_else(|| panic!("{reference} missing from GET /api/models"))
    }
}

const CAPABILITY_KEYS: [&str; 9] = [
    "vision",
    "pdf",
    "audio_input",
    "video_input",
    "image_output",
    "audio_output",
    "tools",
    "reasoning",
    "search",
];

#[tokio::test]
async fn catalog_rows_have_nine_capabilities_and_are_sorted_newest_first() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    let data = h.models().await;
    assert!(!data.is_empty());

    for item in &data {
        let caps = item["capabilities"]
            .as_object()
            .expect("capabilities object");
        assert_eq!(caps.len(), 9, "{} has {caps:?}", item["ref"]);
        for key in CAPABILITY_KEYS {
            assert!(caps[key].is_boolean(), "{} lacks {key}", item["ref"]);
        }
    }

    let order: Vec<(String, String)> = data
        .iter()
        .map(|item| {
            (
                item["provider"].as_str().expect("provider").to_string(),
                item["id"].as_str().expect("id").to_string(),
            )
        })
        .collect();
    let newest: Vec<(String, String)> = vec![
        ("codex".into(), "gpt-6.3-astra".into()),
        ("codex".into(), "gpt-6.2-astra".into()),
        ("codex".into(), "gpt-6.2-sol".into()),
        ("codex".into(), "gpt-6.1-sol".into()),
        ("codex".into(), "gpt-6.1-terra".into()),
        ("codex".into(), "gpt-6-astra".into()),
        ("codex".into(), "gpt-6-luna".into()),
        ("codex".into(), "gpt-6-sol".into()),
        ("codex".into(), "gpt-5.6-luna".into()),
        ("codex".into(), "gpt-5.6-sol".into()),
        ("codex".into(), "gpt-5.6-terra".into()),
        ("codex".into(), "gpt-reserve".into()),
    ];
    assert_eq!(
        order, newest,
        "items must be grouped by provider, newest first"
    );

    let codex = h.item("codex/gpt-5.6-luna").await;
    assert_eq!(codex["source"], "catalog");
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["id"], "gpt-5.6-luna");
    assert_eq!(codex["capabilities"]["tools"], true);
    assert_eq!(codex["capabilities"]["vision"], false);
    assert_eq!(codex["enabled"], true);
    assert_eq!(
        codex["available"], true,
        "a listing implies an active connection"
    );
    assert_eq!(codex["max_output"], 128_000);
}

#[tokio::test]
async fn shared_id_lists_one_v1_entry_per_provider() {
    let h = harness();
    for provider in ["openai", "github"] {
        h.connect(provider, "http://127.0.0.1:9").await;
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-model"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (_, models) = h.get("/v1/models").await;
    let shared: Vec<&Value> = models["data"]
        .as_array()
        .expect("v1 data")
        .iter()
        .filter(|row| row["model"] == "shared-model")
        .collect();
    assert_eq!(shared.len(), 2, "one entry per provider: {models}");
    let mut owners: Vec<&str> = shared
        .iter()
        .map(|row| row["owned_by"].as_str().expect("owned_by"))
        .collect();
    owners.sort_unstable();
    assert_eq!(owners, vec!["github", "openai"]);
    let mut ids: Vec<&str> = shared
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["gh/shared-model", "oai/shared-model"]);

    let (status, _) = h
        .send(
            "PUT",
            "/api/models/preference",
            json!({"model": "shared-model", "provider": "github"}),
        )
        .await;
    assert!(
        status.is_client_error(),
        "preference write answered {status}"
    );
}

#[tokio::test]
async fn v1_models_carry_limits_capabilities_and_native_metadata() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    let row = |model: &str, context: u32, max_output: u32, vision: bool, reasoning: bool| {
        let levels = if reasoning {
            json!(["low", "high"])
        } else {
            json!(["low"])
        };
        ModelRow {
            provider: "openai".into(),
            model: model.into(),
            display: Some(model.to_uppercase()),
            context: Some(context),
            max_output: Some(max_output),
            caps: json!({
                "vision": vision,
                "reasoning": reasoning,
                "tools": true,
                "native": {"thinkingFormat": "openai"},
                "effort": {"supported_levels": levels, "default_level": "high"},
                "api_capabilities": {"anthropic_messages": {"tool_update": "addition-only"}},
            }),
            cost: None,
            source: SOURCE_UPSTREAM.into(),
            updated_at: 0,
        }
    };
    h.state
        .store
        .upsert_model(&row("rich-flash", 1_048_576, 393_216, true, true))
        .await
        .expect("first model");
    h.state
        .store
        .upsert_model(&row("rich-pro", 200_000, 64_000, true, false))
        .await
        .expect("second model");
    h.state
        .store
        .upsert_alias("fast", "oai/rich-flash")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("mix", &["oai/rich-flash".into(), "oai/rich-pro".into()])
        .await
        .expect("combo");
    h.state
        .store
        .upsert_combo("partial", &["oai/rich-flash".into(), "missing/x".into()])
        .await
        .expect("partial combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let find = |id: &str| {
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .find(|model| model["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing: {body}"))
    };

    let flash = find("oai/rich-flash");
    assert_eq!(flash["model"], "rich-flash");
    assert_eq!(flash["owned_by"], "openai");
    assert_eq!(flash["name"], "RICH-FLASH");
    assert_eq!(flash["context_window"], 1_048_576);
    assert_eq!(flash["context_length"], 1_048_576);
    assert_eq!(flash["max_output_tokens"], 393_216);
    assert_eq!(flash["max_completion_tokens"], 393_216);
    assert_eq!(flash["input_modalities"], json!(["text", "image"]));
    assert_eq!(flash["output_modalities"], json!(["text"]));
    assert_eq!(flash["capabilities"]["vision"], true);
    assert_eq!(flash["capabilities"]["reasoning"], true);
    assert_eq!(flash["capabilities"]["tools"], true);
    assert_eq!(flash["capabilities"]["contextWindow"], 1_048_576);
    assert_eq!(flash["capabilities"]["maxOutput"], 393_216);
    assert_eq!(flash["capabilities"]["thinkingFormat"], "openai");
    assert_eq!(flash["effort"]["default_level"], "high");
    assert_eq!(
        flash["reasoning"]["supported_efforts"],
        json!(["low", "high"])
    );
    assert_eq!(flash["reasoning"]["default_effort"], "high");
    assert_eq!(flash["reasoning"]["default_enabled"], true);
    assert_eq!(flash["reasoning"]["supports_max_tokens"], false);
    assert_eq!(
        flash["api_capabilities"]["anthropic_messages"]["tool_update"],
        "addition-only"
    );

    let alias = find("fast");
    assert_eq!(alias["owned_by"], "rrouter");
    assert_eq!(alias["context_length"], 1_048_576);
    assert_eq!(alias["capabilities"]["vision"], true);
    assert!(alias.get("name").is_none(), "an alias name is the id");

    let combo = find("mix");
    assert_eq!(combo["owned_by"], "rrouter");
    assert_eq!(combo["context_length"], 200_000, "smallest member window");
    assert_eq!(combo["max_completion_tokens"], 64_000);
    assert_eq!(combo["capabilities"]["vision"], true);
    assert_eq!(combo["capabilities"]["tools"], true);
    assert_eq!(combo["capabilities"]["reasoning"], false);
    assert!(
        combo.get("effort").is_none(),
        "members disagree on effort levels"
    );

    let partial = find("partial");
    assert!(
        partial.get("context_length").is_none(),
        "an unresolved member makes the combo limits unknown"
    );
}

#[tokio::test]
async fn free_form_group_name_is_a_routable_alias() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "main/oai/gpt-4.1")
        .unwrap_or_else(|| panic!("group-qualified id missing: {body}"));
    assert_eq!(listed["model"], "gpt-4.1");
    assert_eq!(listed["owned_by"], "openai");
    assert_eq!(listed["group"], "g-main");

    let (status, body) = h.get("/v1/models/main/oai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "main/oai/gpt-4.1");
    assert_eq!(body["model"], "gpt-4.1");
    assert_eq!(body["owned_by"], "openai");

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "main/oai/gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
}

#[tokio::test]
async fn group_access_scopes_discovery_lookup_and_routing() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let (allowed_secret, allowed) = h
        .state
        .store
        .create_api_key(Some("group-allowed"))
        .await
        .expect("allowed key");
    let (denied_secret, _) = h
        .state
        .store
        .create_api_key(Some("group-denied"))
        .await
        .expect("denied key");
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");
    let (status, body) = h
        .send(
            "PUT",
            "/api/model-groups/g-main/access",
            json!({"keys": [allowed.id]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["group_id"], "g-main");
    assert_eq!(body["access"]["keys"], json!([allowed.id]));

    let listed = |body: &Value| {
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "main/oai/gpt-4.1")
    };
    let (_, anonymous) = h.get("/v1/models").await;
    assert!(!listed(&anonymous), "anonymous sees no restricted group");
    let (_, permitted) = h.get_as("/v1/models", &allowed_secret).await;
    assert!(listed(&permitted), "granted key sees the group");
    let (_, denied) = h.get_as("/v1/models", &denied_secret).await;
    assert!(!listed(&denied), "ungranted key sees no restricted group");

    assert_eq!(
        h.get("/v1/models/main/oai/gpt-4.1").await.0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = h
        .get_as("/v1/models/main/oai/gpt-4.1", &allowed_secret)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "main/oai/gpt-4.1");

    let chat = json!({
        "model": "main/oai/gpt-4.1",
        "messages": [{"role": "user", "content": "ping"}],
    });
    assert_eq!(
        h.post("/v1/chat/completions", chat.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.post_as("/v1/chat/completions", &denied_secret, chat.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = h
        .post_as("/v1/chat/completions", &allowed_secret, chat)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
}

#[tokio::test]
async fn v1_models_groups_follow_the_default_preset() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let groups = body["groups"].as_array().expect("groups");
    assert!(
        groups
            .iter()
            .any(|group| group["id"] == "provider:openai" && group["name"] == "OpenAI"),
        "implicit provider buckets are the default: {groups:?}"
    );
    let gpt = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "oai/gpt-4.1" && model["owned_by"] == "openai")
        .expect("gpt-4.1");
    assert_eq!(gpt["group"], "provider:openai");

    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![
            LayoutGroup {
                id: "g-fast".into(),
                name: "Fast".into(),
                slug: None,
                provider: None,
                visible: true,
                access: None,
            },
            LayoutGroup {
                id: "provider:openai".into(),
                name: "OpenAI custom".into(),
                slug: None,
                provider: Some("openai".into()),
                visible: true,
                access: None,
            },
            LayoutGroup {
                id: "provider:anthropic".into(),
                name: "Anthropic custom".into(),
                slug: None,
                provider: Some("anthropic".into()),
                visible: true,
                access: None,
            },
        ],
        items: vec![
            LayoutItem {
                provider: "openai".into(),
                id: "gpt-4.1".into(),
                group: Some("g-fast".into()),
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-5".into(),
                group: None,
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let groups = body["groups"].as_array().expect("groups");
    assert_eq!(groups[0]["id"], "g-fast");
    assert_eq!(
        groups[0]["name"], "fast",
        "a group name is stored canonical"
    );
    assert_eq!(groups[0]["slug"], "fast");
    assert_eq!(groups[0]["provider"], Value::Null);
    assert_eq!(groups[1]["id"], "provider:openai");
    assert_eq!(groups[1]["name"], "OpenAI custom");
    assert_eq!(groups[2]["id"], "provider:anthropic");

    let data = body["data"].as_array().expect("data");
    let gpt = data
        .iter()
        .find(|model| model["id"] == "fast/oai/gpt-4.1" && model["owned_by"] == "openai")
        .expect("gpt-4.1 after grouping");
    assert_eq!(gpt["group"], "g-fast");
    let claude = data
        .iter()
        .find(|model| model["id"] == "ant/claude-sonnet-4-5" && model["owned_by"] == "anthropic")
        .expect("claude after grouping");
    assert_eq!(claude["group"], "provider:anthropic");
    assert_eq!(
        data.first().map(|model| model["id"].clone()),
        Some(Value::String("fast/oai/gpt-4.1".into())),
        "the custom group is first: {body}"
    );
    assert!(
        data.iter().all(|model| model["group"].is_string()),
        "{body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let mut stale = current.layout.clone();
    stale.groups.push(LayoutGroup {
        id: "provider:gone".into(),
        name: "Gone".into(),
        slug: None,
        provider: Some("gone".into()),
        visible: true,
        access: None,
    });
    stale.items.push(LayoutItem {
        provider: "gone".into(),
        id: "old-model".into(),
        group: None,
        position: 2,
        visible: true,
        last_visible_position: None,
        hidden_at: None,
    });
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &stale, "test")
        .await
        .expect("stale layout write");
    let (_, body) = h.get("/v1/models").await;
    assert!(
        body["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .all(|group| group["id"] != "provider:gone"),
        "a disconnected provider's bucket is not advertised: {body}"
    );
    assert!(
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .all(|model| model["id"] != "gone/old-model"),
        "a disconnected provider's stale model is not advertised: {body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let hidden = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-hidden".into(),
            name: "Hidden".into(),
            slug: None,
            provider: None,
            visible: false,
            access: None,
        }],
        items: vec![
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-5".into(),
                group: None,
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "openai".into(),
                id: "gpt-4.1".into(),
                group: None,
                position: 0,
                visible: false,
                last_visible_position: Some(1),
                hidden_at: Some(1),
            },
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-opus-4-1".into(),
                group: Some("g-hidden".into()),
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &hidden, "test")
        .await
        .expect("visibility layout write");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter().all(|model| model["id"] != "oai/gpt-4.1"),
        "a hidden item is omitted: {body}"
    );
    assert!(
        data.iter()
            .all(|model| model["id"] != "ant/claude-opus-4-1"),
        "a hidden group's models are omitted: {body}"
    );
    assert!(
        data.iter()
            .any(|model| model["id"] == "ant/claude-sonnet-4-5"),
        "a visible item remains listed: {body}"
    );
    assert!(
        body["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .all(|group| group["id"] != "g-hidden"),
        "a hidden group is not advertised: {body}"
    );

    h.state
        .store
        .upsert_alias("fast", "openai/gpt-4.1")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("duo", &["openai/gpt-4.1".to_string()])
        .await
        .expect("combo");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter()
            .any(|model| model["id"] == "fast" && model["owned_by"] == "rrouter"),
        "alias is listed: {body}"
    );
    assert!(
        data.iter()
            .any(|model| model["id"] == "duo" && model["owned_by"] == "rrouter"),
        "combo is listed: {body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let mut aliases_hidden = current.layout.clone();
    aliases_hidden.groups.push(LayoutGroup {
        id: "g-hidden-names".into(),
        name: "Hidden names".into(),
        slug: None,
        provider: None,
        visible: false,
        access: None,
    });
    aliases_hidden.items.extend([
        LayoutItem {
            provider: "rrouter".into(),
            id: "fast".into(),
            group: None,
            position: 1,
            visible: false,
            last_visible_position: Some(2),
            hidden_at: Some(1),
        },
        LayoutItem {
            provider: "rrouter".into(),
            id: "duo".into(),
            group: Some("g-hidden-names".into()),
            position: 2,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        },
    ]);
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &aliases_hidden, "test")
        .await
        .expect("alias layout write");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter().all(|model| model["id"] != "fast"),
        "hidden alias is omitted: {body}"
    );
    assert!(
        data.iter().all(|model| model["id"] != "duo"),
        "combo in a hidden group is omitted: {body}"
    );
}

#[tokio::test]
async fn custom_row_wins_over_a_catalog_id_of_the_same_provider() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({
                "provider": "codex",
                "id": "gpt-5",
                "display": "My Own GPT",
                "context": 999_999,
                "max_output": 4_096,
                "capabilities": {"vision": true},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "custom");

    let item = h.item("codex/gpt-5").await;
    assert_eq!(item["source"], "custom");
    assert_eq!(item["display"], "My Own GPT");
    assert_eq!(item["context"], 999_999);
    assert_eq!(item["max_output"], 4_096);
    assert_eq!(item["capabilities"]["vision"], true);
    assert_eq!(item["capabilities"]["tools"], true);
    assert_eq!(item["capabilities"]["pdf"], false);
    assert_eq!(
        h.models()
            .await
            .iter()
            .filter(|i| i["ref"] == "codex/gpt-5")
            .count(),
        1,
        "a custom row must not duplicate the catalog entry"
    );
}

#[tokio::test]
async fn custom_post_delete_round_trip() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({
                "provider": "openai",
                "id": "my-model",
                "display": "My Model",
                "context": 128_000,
                "max_output": 8_000,
                "capabilities": {"tools": true, "vision": true, "search": true},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ref"], "openai/my-model");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["id"], "my-model");
    assert_eq!(body["display"], "My Model");
    assert_eq!(body["context"], 128_000);
    assert_eq!(body["max_output"], 8_000);
    assert_eq!(body["source"], "custom");
    assert_eq!(body["capabilities"].as_object().expect("caps").len(), 9);
    assert_eq!(body["capabilities"]["vision"], true);
    assert_eq!(body["capabilities"]["search"], true);
    assert_eq!(body["capabilities"]["pdf"], false);

    let (status, body) = h
        .delete("/api/models/custom?provider=openai&id=my-model")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"], true);
    assert!(h
        .models()
        .await
        .iter()
        .all(|item| item["ref"] != "openai/my-model"));

    let (status, body) = h
        .delete("/api/models/custom?provider=openai&id=my-model")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"]["code"].is_string(), "{body}");
    assert!(body["error"]["message"].is_string(), "{body}");
    assert!(body["error"]["type"].is_string(), "{body}");
}

#[tokio::test]
async fn deleting_a_non_custom_row_is_a_404() {
    let h = harness();
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "synced-only".into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("row");
    let (status, _) = h
        .delete("/api/models/custom?provider=openai&id=synced-only")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        !h.models()
            .await
            .iter()
            .any(|item| item["ref"] == "openai/synced-only"),
        "a synced row must not add a model to the registry"
    );
}

#[tokio::test]
async fn disabled_models_flips_enabled_to_false() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    h.connect("openai", "http://127.0.0.1:9").await;
    for provider in ["codex", "openai"] {
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-id", "display": "Shared"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(h.item("codex/shared-id").await["enabled"], true);
    assert_eq!(h.item("openai/shared-id").await["enabled"], true);

    let (status, body) = h.send("PUT", "/api/disabled/shared-id", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.item("codex/shared-id").await["enabled"], false);
    assert_eq!(h.item("openai/shared-id").await["enabled"], false);

    let (status, _) = h
        .send("PUT", "/api/disabled/shared-id/enable", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h.item("codex/shared-id").await["enabled"], true);
}

#[tokio::test]
async fn v1_models_omits_disabled_models_and_keeps_preferred_ownership() {
    let h = harness();
    for provider in ["openai", "github"] {
        h.connect(provider, "http://127.0.0.1:9").await;
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-id"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    h.send(
        "PUT",
        "/api/models/preference",
        json!({"model": "shared-id", "provider": "github"}),
    )
    .await;

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "gh/shared-id")
        .expect("enabled shared id");
    assert_eq!(shared["owned_by"], "github", "preference still wins");

    let (status, body) = h.send("PUT", "/api/disabled/shared-id", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = h.get("/v1/models").await;
    assert!(
        !body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|row| row["id"]
                .as_str()
                .is_some_and(|id| id.ends_with("/shared-id"))),
        "a disabled model is not advertised: {body}"
    );

    let (status, _) = h
        .send("PUT", "/api/disabled/shared-id/enable", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = h.get("/v1/models").await;
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "gh/shared-id")
        .expect("re-enabled id returns");
    assert_eq!(shared["owned_by"], "github");

    h.state
        .store
        .set_connection_active(
            h.state
                .store
                .list_connections(Some("github"))
                .await
                .expect("connections")[0]
                .id,
            false,
        )
        .await
        .expect("disable connection");
    let (_, body) = h.get("/v1/models").await;
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "oai/shared-id")
        .expect("one enabled provider still lists the id");
    assert_eq!(shared["owned_by"], "openai");
}

#[tokio::test]
async fn quota_ping_api_lists_supported_accounts_and_validates_edits() {
    let h = harness();
    let openai = h.connect("openai", "http://127.0.0.1:9").await;
    let claude = h
        .state
        .store
        .create_connection(
            "claude",
            "oauth",
            Credentials {
                access_token: Some("claude-token".into()),
                ..Credentials::default()
            },
            Some("subscription"),
        )
        .await
        .expect("claude")
        .id;
    let _codex = h
        .state
        .store
        .create_connection(
            "codex",
            "oauth",
            Credentials {
                access_token: Some("codex-token".into()),
                ..Credentials::default()
            },
            Some("codex sub"),
        )
        .await
        .expect("codex")
        .id;

    let (status, body) = h.get("/api/quota-pings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("data");
    assert_eq!(rows.len(), 2, "only supported OAuth accounts: {body}");
    for row in rows {
        assert_eq!(row["mode"], "off");
        assert_eq!(row["anchor"], "09:30");
        assert_eq!(row["timezone"], "UTC");
        assert_eq!(row["window_hours"], 5.0);
        assert_eq!(row["slots_per_day"], 3);
        assert_eq!(row["smart"]["recent_requests"], 0);
    }

    let (status, body) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{claude}"),
            json!({
                "mode": "schedule",
                "anchor": "07:15",
                "timezone": "Europe/Berlin",
                "window_hours": 5,
                "slots_per_day": 4,
                "ping_model": "claude-haiku-4-5",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "schedule");
    assert_eq!(body["anchor"], "07:15");
    assert_eq!(body["timezone"], "Europe/Berlin");
    assert_eq!(body["slots_per_day"], 4);
    assert!(body["next_ping_at"].as_i64().is_some());

    for invalid in [
        json!({"timezone": "Mars/Olympus"}),
        json!({"anchor": "7:15"}),
        json!({"window_hours": 0.4}),
        json!({"slots_per_day": 5}),
        json!({"mode": "sometimes"}),
        json!({"ping_model": 7}),
    ] {
        let (status, body) = h
            .send("PUT", &format!("/api/quota-pings/{claude}"), invalid)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    let (status, body) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{claude}"),
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "off");
    assert_eq!(body["next_ping_at"], Value::Null);

    let (status, _) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{openai}"),
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an API-key provider has no quota ping"
    );

    let (status, _) = h
        .send(
            "PUT",
            "/api/quota-pings/00000000-0000-0000-0000-000000000000",
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn registry_lists_nothing_until_a_provider_is_connected() {
    let h = harness();
    assert!(h.models().await.is_empty(), "no connection means no models");

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            display: Some("GPT-4.1".into()),
            context: Some(400_000),
            max_output: Some(32_768),
            caps: json!({"vision": true}),
            cost: Some(json!({"input": 2.0, "output": 8.0})),
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("synced row");
    assert!(
        h.models().await.is_empty(),
        "a synced row must not list a model"
    );

    h.connect("openai", "http://127.0.0.1:9").await;
    let item = h.item("openai/gpt-4.1").await;
    assert_eq!(item["source"], "catalog", "the catalog is why it exists");
    assert_eq!(item["context"], 400_000);
    assert_eq!(item["max_output"], 32_768);
    assert_eq!(item["capabilities"]["vision"], true);
    assert_eq!(item["cost"]["input"], 2.0);
    assert_eq!(item["cost"]["output"], 8.0);
}

#[tokio::test]
async fn custom_row_is_hidden_until_its_provider_is_connected() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": "openai", "id": "internal-model", "context": 8_000}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ref"], "openai/internal-model");
    assert_eq!(body["available"], false);
    assert!(!h
        .models()
        .await
        .iter()
        .any(|i| i["ref"] == "openai/internal-model"));

    h.connect("openai", "http://127.0.0.1:9").await;
    assert!(h
        .models()
        .await
        .iter()
        .any(|i| i["ref"] == "openai/internal-model"));
}

#[tokio::test]
async fn providers_report_connection_and_list_support() {
    let h = harness();
    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = body["data"].as_array().expect("data");
    assert!(!data.is_empty());
    let codex = data.iter().find(|p| p["id"] == "codex").expect("codex");
    assert_eq!(codex["listed"], false);
    assert_eq!(codex["has_connection"], false);
    assert!(codex["display"]
        .as_str()
        .expect("display")
        .contains("Codex"));
    let openai = data.iter().find(|p| p["id"] == "openai").expect("openai");
    assert_eq!(openai["listed"], true);

    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let (_, body) = h.get("/api/models/providers").await;
    let openai = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|p| p["id"] == "openai")
        .expect("openai")
        .clone();
    assert_eq!(openai["has_connection"], true);
}

#[tokio::test]
async fn fetch_stores_upstream_ids_and_never_beats_custom() {
    let h = harness();
    let mock = start_mock().await;
    let connection_id = h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["status"], 200);
    assert_eq!(body["count"], 2);
    assert_eq!(body["added"], 2);
    assert_eq!(body["data"], json!(["alpha", "beta"]));

    let item = h.item("openai/alpha").await;
    assert_eq!(item["source"], "upstream");
    assert_eq!(item["available"], true);

    let (_, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(body["added"], 0);

    h.post(
        "/api/models/custom",
        json!({"provider": "openai", "id": "alpha", "display": "Alpha Custom"}),
    )
    .await;
    h.post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    let item = h.item("openai/alpha").await;
    assert_eq!(item["source"], "custom");
    assert_eq!(item["display"], "Alpha Custom");
}

#[tokio::test]
async fn fetch_for_codex_is_a_400_admin_error() {
    let h = harness();
    let mock = start_mock().await;
    let connection_id = h.connect("codex", &mock).await;
    let (status, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .expect("message")
        .contains("no model list endpoint"));
}

#[tokio::test]
async fn model_test_runs_a_real_completion() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/api/models/test", json!({"model": "openai/gpt-4.1"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["status"], 200);
    assert_eq!(body["model"], "openai/gpt-4.1");
    assert_eq!(body["reply"], "pong");
    assert!(body["latency_ms"].is_number());
    assert!(body.get("error").is_none());
}

#[tokio::test]
async fn model_test_failure_keeps_http_200_and_reports_status() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/test",
            json!({"model": "no-such-provider/ghost"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(body["status"], 404);
    assert!(body["error"].as_str().expect("error").contains("ghost"));
    assert!(body["latency_ms"].is_number());
}

#[test]
fn sync_parser_maps_models_dev_into_rows() {
    let document = json!({
        "openai": {
            "models": {
                "gpt-4.1": {
                    "name": "GPT-4.1",
                    "reasoning": false,
                    "tool_call": true,
                    "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "limit": {"context": 1_047_576, "output": 32_768}
                }
            }
        },
        "google": {
            "models": {
                "gemini-2.5-pro": {
                    "name": "Gemini 2.5 Pro",
                    "reasoning": true,
                    "tool_call": true,
                    "modalities": {"input": ["text", "image", "pdf"], "output": ["text"]},
                    "limit": {"context": 1_048_576, "output": 65_536}
                }
            }
        },
        "some-new-vendor": {
            "models": {
                "x1": {
                    "name": "X1",
                    "tool_call": false,
                    "modalities": {"input": ["text"], "output": ["text"]},
                    "limit": {"context": 1_000, "output": 100}
                }
            }
        }
    });
    let rows = parse_models_dev(&document);
    assert!(!rows.is_empty());
    assert!(
        rows.len() <= 3 * 4,
        "at most one row per mirrored provider id"
    );

    let find = |provider: &str, model: &str| {
        rows.iter()
            .find(|row| row.provider == provider && row.model == model)
            .unwrap_or_else(|| panic!("{provider}/{model} missing"))
    };

    let openai = find("openai", "gpt-4.1");
    assert_eq!(openai.source, "synced");
    assert_eq!(openai.display.as_deref(), Some("GPT-4.1"));
    assert_eq!(openai.context, Some(1_047_576));
    assert_eq!(openai.max_output, Some(32_768));
    assert_eq!(openai.caps["tools"], true);
    assert_eq!(openai.caps["reasoning"], false);
    assert_eq!(openai.caps["vision"], true);
    assert_eq!(openai.caps["pdf"], false);
    assert_eq!(openai.caps["audio_output"], false);
    assert!(
        openai.caps.get("search").is_none(),
        "search is never derived"
    );

    assert!(
        !rows.iter().any(|row| row.provider == "codex"),
        "codex must not inherit the vendor catalog"
    );
    assert_eq!(find("gemini", "gemini-2.5-pro").context, Some(1_048_576));
    assert_eq!(find("gemini", "gemini-2.5-pro").caps["pdf"], true);
    assert_eq!(find("gemini", "gemini-2.5-pro").caps["reasoning"], true);

    assert!(
        !rows.iter().any(|row| row.provider == "some-new-vendor"),
        "unroutable provider kept: {:?}",
        rows.iter().map(|r| &r.provider).collect::<Vec<_>>()
    );
}

#[test]
fn sync_parser_ignores_a_non_object_document() {
    assert!(parse_models_dev(&json!([])).is_empty());
    assert!(parse_models_dev(&json!({"p": {"no_models": 1}})).is_empty());
    assert_eq!(MAX_FETCHED_IDS, 5000);
}

#[tokio::test]
async fn providers_payload_flags_the_override_requirement() {
    let h = harness();
    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = body["data"].as_array().expect("data");
    let row = |id: &str| {
        data.iter()
            .find(|p| p["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing"))
            .clone()
    };

    let azure = row("azure");
    assert_eq!(azure["requires_base_url_override"], true);
    assert_eq!(
        azure["base_url_example"], "https://<resource>.openai.azure.com",
        "the example is the origin shape, not the manifest placeholder: {azure}"
    );
    assert_eq!(azure["kind"], "api_key");
    assert_eq!(
        azure["listed"], false,
        "Azure publishes no plain model list"
    );

    let openai = row("openai");
    assert_eq!(openai["requires_base_url_override"], false);
    assert_eq!(openai["base_url_example"], "https://api.openai.com");
    assert_eq!(openai["listed"], true);
    assert_eq!(openai["has_connection"], false);

    let text = body.to_string();
    assert!(!text.contains("api-key"), "{text}");
    assert!(!text.contains("Bearer "), "{text}");
}

#[tokio::test]
async fn an_azure_connection_needs_a_resource_url() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "credentials": {"api_key": "azure-secret"},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("requires a connection base URL"),
        "{message}"
    );
    assert!(
        !body.to_string().contains("azure-secret"),
        "the credential never echoes back: {body}"
    );

    let (status, list) = h.get("/api/connections").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list["data"].as_array().expect("data").len(),
        0,
        "a refused save writes nothing"
    );
}

#[tokio::test]
async fn an_azure_connection_accepts_a_resource_url() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "name": "contoso",
                "credentials": {
                    "api_key": "azure-secret",
                    "base_url_override": "https://contoso.openai.azure.com",
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["provider"], "azure");
    assert_eq!(
        created["base_url_override"],
        "https://contoso.openai.azure.com"
    );
    assert_eq!(created["has_api_key"], true);
    assert!(
        !created.to_string().contains("azure-secret"),
        "the row reports booleans, not the key: {created}"
    );

    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK);
    let azure = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|p| p["id"] == "azure")
        .expect("azure")
        .clone();
    assert_eq!(azure["has_connection"], true);
}

#[tokio::test]
async fn an_azure_placeholder_override_is_refused() {
    let h = harness();
    for placeholder in [
        "https://RESOURCE.openai.azure.com",
        "https://your-resource.openai.azure.com",
        "https://placeholder.openai.azure.com",
    ] {
        let (status, body) = h
            .post(
                "/api/connections",
                json!({
                    "provider": "azure",
                    "auth_type": "api_key",
                    "credentials": {
                        "api_key": "azure-secret",
                        "base_url_override": placeholder,
                    },
                }),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{placeholder}: {body}");
        let message = body["error"]["message"].as_str().expect("message");
        assert!(
            message.contains("placeholder host"),
            "{placeholder}: {message}"
        );
    }
    let (_, list) = h.get("/api/connections").await;
    assert_eq!(list["data"].as_array().expect("data").len(), 0);
}

#[tokio::test]
async fn updating_a_connection_keeps_or_replaces_the_override() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "credentials": {
                    "api_key": "azure-secret",
                    "base_url_override": "https://contoso.openai.azure.com",
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().expect("id");

    let (status, kept) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"api_key": "rotated-secret"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["base_url_override"],
        "https://contoso.openai.azure.com"
    );
    assert_eq!(kept["has_api_key"], true);

    let (status, replaced) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://fabrikam.openai.azure.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(
        replaced["base_url_override"],
        "https://fabrikam.openai.azure.com"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://RESOURCE.openai.azure.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, kept) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": null}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["base_url_override"],
        "https://fabrikam.openai.azure.com"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "  "}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(message.contains("cannot be empty"), "{message}");

    let (_, after) = h.get("/api/connections").await;
    assert_eq!(
        after["data"][0]["base_url_override"], "https://fabrikam.openai.azure.com",
        "a refused clear writes nothing"
    );
}

#[tokio::test]
async fn providers_without_the_flag_stay_unchanged() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "credentials": {"api_key": "sk-test"},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        created["base_url_override"],
        serde_json::Value::Null,
        "no override, no requirement"
    );

    let id = created["id"].as_str().expect("id");
    let mock = start_mock().await;
    let (status, override_url) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": mock}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{override_url}");
    assert_eq!(override_url["base_url_override"], mock);

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://RESOURCE.example.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn connection_create_returns_after_the_model_fetch() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "name": "catalogue",
                "credentials": {
                    "api_key": "test-key",
                    "base_url_override": mock,
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let rows = h.state.store.list_models().await.expect("models");
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "the rows exist before the response: {rows:?}"
    );
}

#[tokio::test]
async fn connection_fetch_stores_and_lists_native_model_metadata() {
    let h = harness();
    let mock = start_rich_mock().await;
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "name": "rich-catalogue",
                "credentials": {
                    "api_key": "test-key",
                    "base_url_override": mock,
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    let rows = h.state.store.list_models().await.expect("models");
    let row = rows
        .iter()
        .find(|row| row.provider == "openai" && row.model == "deepseek-flash")
        .expect("fetched row");
    assert_eq!(row.display.as_deref(), Some("DeepSeek-V4.1-Flash"));
    assert_eq!(row.context, Some(1_048_576));
    assert_eq!(row.max_output, Some(393_216));
    assert_eq!(row.caps["vision"], true);

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let model = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "oai/deepseek-flash")
        .expect("listed model");
    assert_eq!(model["model"], "deepseek-flash");
    assert_eq!(model["name"], "DeepSeek-V4.1-Flash");
    assert_eq!(model["context_length"], 1_048_576);
    assert_eq!(model["max_completion_tokens"], 393_216);
    assert_eq!(model["input_modalities"], json!(["text", "image"]));
    assert_eq!(model["capabilities"]["vision"], true);
    assert_eq!(
        model["effort"]["supported_levels"],
        json!(["low", "high", "max"])
    );
    assert_eq!(
        model["reasoning"]["supported_efforts"],
        json!(["low", "high", "max"])
    );
    assert_eq!(model["reasoning"]["default_effort"], "high");
    assert_eq!(
        model["api_capabilities"]["anthropic_messages"]["system_prompt_update"],
        "in-history"
    );
}

#[tokio::test]
async fn connection_update_refreshes_models_on_credential_change() {
    let h = harness();
    let mock = start_mock().await;
    let id = h.connect("openai", &mock).await;
    h.state
        .store
        .clear_models_by_source("upstream")
        .await
        .expect("clear");

    let (status, updated) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"name": "renamed"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert!(
        h.state
            .store
            .list_models()
            .await
            .expect("models")
            .is_empty(),
        "a name-only edit must not fetch"
    );

    let (status, updated) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"api_key": "rotated"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let rows = h.state.store.list_models().await.expect("models");
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "a credential edit refreshes before responding: {rows:?}"
    );
}

#[tokio::test]
async fn a_timed_out_initial_fetch_is_detached_not_aborted() {
    let h = harness();
    let (upstream, mock) = start_slow_mock().await;
    let id = uuid::Uuid::parse_str(&h.connect("openai", &upstream).await).expect("id");

    let waited = tokio::time::timeout(
        Duration::from_secs(1),
        rrouter_gateway::models_registry::wait_initial_fetch_within(
            Arc::clone(&h.state),
            id,
            Duration::from_millis(50),
        ),
    )
    .await;
    assert!(
        waited.is_ok(),
        "the wait must return at its bound, not the provider's pace"
    );
    mock.gate.open();

    let rows = crate::support::settle(
        "the detached initial fetch to write its rows",
        || async { h.state.store.list_models().await.expect("models") },
        |rows| {
            rows.iter()
                .any(|row| row.provider == "openai" && row.model == "alpha")
        },
    )
    .await;
    assert!(
        mock.hits.load(Ordering::SeqCst) >= 1,
        "the detached task ran"
    );
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "the detached task wrote its rows: {rows:?}"
    );
}

#[tokio::test]
async fn custom_provider_routes_by_code() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/models/providers",
            json!({
                "name": "Acme Gateway",
                "code": "acme",
                "base_url": mock,
                "dialect": "openai",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().expect("provider id").to_string();
    assert_eq!(id, "acme-gateway");
    assert_eq!(created["code"], "acme");
    assert_eq!(created["custom"], true);

    h.connect(&id, &mock).await;
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": id, "id": "acme-1"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, models) = h.get("/v1/models").await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "acme/acme-1"),
        "the custom provider advertises its code: {models}"
    );

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "acme/acme-1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/models/providers/{id}"),
            json!({"code": "ac2"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, models) = h.get("/v1/models").await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "ac2/acme-1"),
        "the renamed code is advertised: {models}"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/models/providers/{id}"),
            json!({"code": "oai"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

fn combo_row(
    provider: &str,
    model: &str,
    context: u32,
    max_output: u32,
    price: Option<(f64, f64)>,
) -> ModelRow {
    ModelRow {
        provider: provider.into(),
        model: model.into(),
        display: None,
        context: Some(context),
        max_output: Some(max_output),
        caps: json!({"vision": false, "tools": true}),
        cost: price.map(|(input, output)| json!({"input": input, "output": output})),
        source: SOURCE_UPSTREAM.into(),
        updated_at: 0,
    }
}

fn find_model<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing: {body}"))
}

fn find_combo<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|combo| combo["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing: {body}"))
}

#[tokio::test]
async fn combo_with_a_1m_member_advertises_1m_when_every_target_supports_it() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shared", 1_048_576, 393_216, None))
        .await
        .expect("openai row");
    h.state
        .store
        .upsert_model(&combo_row("anthropic", "shared", 262_144, 64_000, None))
        .await
        .expect("anthropic row");
    h.state
        .store
        .upsert_combo("pin", &["oai/shared".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "pin");
    assert_eq!(
        combo["context_length"], 1_048_576,
        "the pinned provider's window, not another provider's: {combo}"
    );
    assert_eq!(combo["max_completion_tokens"], 393_216);
    assert_eq!(combo["aggregate"]["context"]["min"], 1_048_576);
    assert_eq!(combo["aggregate"]["context"]["max"], 1_048_576);
    let member = &combo["members"][0];
    assert_eq!(member["ref"], "oai/shared");
    assert_eq!(member["state"], "exact");
    assert_eq!(member["targets"].as_array().expect("targets").len(), 1);
    assert_eq!(member["targets"][0]["ref"], "openai/shared");

    h.state
        .store
        .upsert_combo("both", &["oai/shared".into(), "ant/shared".into()])
        .await
        .expect("mixed combo");
    let (status, body) = h.get("/v1/models/both").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["context_length"], 262_144, "guaranteed floor: {body}");
    assert_eq!(body["aggregate"]["context"]["min"], 262_144);
    assert_eq!(body["aggregate"]["context"]["max"], 1_048_576);
}

#[tokio::test]
async fn fanout_combo_advertises_the_guaranteed_floor_and_the_best_case() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shared", 1_048_576, 393_216, None))
        .await
        .expect("openai row");
    h.state
        .store
        .upsert_model(&combo_row("anthropic", "shared", 262_144, 64_000, None))
        .await
        .expect("anthropic row");
    h.state
        .store
        .upsert_combo("fanned", &["shared".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "fanned");
    assert_eq!(combo["context_length"], 262_144, "flat field is the floor");
    assert_eq!(combo["aggregate"]["context"]["min"], 262_144);
    assert_eq!(combo["aggregate"]["context"]["max"], 1_048_576);
    let member = &combo["members"][0];
    assert_eq!(member["state"], "fanout");
    let targets: Vec<&str> = member["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .map(|target| target["ref"].as_str().expect("ref"))
        .collect();
    assert_eq!(
        targets,
        vec!["anthropic/shared", "openai/shared"],
        "sorted by (provider, id)"
    );
}

#[tokio::test]
async fn combo_members_carry_per_target_price_and_capabilities() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row(
            "openai",
            "priced",
            1_048_576,
            393_216,
            Some((2.5, 10.0)),
        ))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("priced-combo", &["oai/priced".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/api/combos").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_combo(&body, "priced-combo");
    let target = &combo["members"][0]["targets"][0];
    assert_eq!(target["cost"]["input"], 2.5);
    assert_eq!(target["cost"]["output"], 10.0);
    assert_eq!(target["capabilities"]["tools"], true);
    let pricing = &combo["aggregate"]["pricing"];
    assert_eq!(pricing["input"]["min"], 2.5);
    assert_eq!(pricing["input"]["max"], 2.5);
    assert_eq!(pricing["known"], 1);
    assert_eq!(pricing["total"], 1);
    assert_eq!(combo["aggregate"]["availability"], "ok");
}

#[tokio::test]
async fn unresolved_member_keeps_legacy_fields_omitted_but_lists_the_member() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row(
            "openai",
            "known",
            1_048_576,
            393_216,
            Some((1.0, 2.0)),
        ))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("partial-meta", &["oai/known".into(), "missing/zzz".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "partial-meta");
    assert!(combo.get("context_length").is_none(), "{combo}");
    assert!(combo.get("max_completion_tokens").is_none(), "{combo}");
    assert!(combo.get("capabilities").is_none(), "{combo}");
    assert!(combo["aggregate"]["context"].is_null(), "{combo}");
    assert!(combo["aggregate"]["guaranteed_capabilities"].is_null());
    assert_eq!(combo["aggregate"]["pricing"]["known"], 1);
    assert_eq!(combo["aggregate"]["pricing"]["total"], 1);
    let members = combo["members"].as_array().expect("members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["state"], "exact");
    assert_eq!(members[1]["state"], "unknown");
    assert_eq!(members[1]["ref"], "missing/zzz");
    assert_eq!(members[1]["targets"].as_array().expect("targets").len(), 0);
}

#[tokio::test]
async fn combo_named_like_a_model_is_advertised_as_the_combo() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shadowed", 1_048_576, 393_216, None))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("shadowed", &["oai/shadowed".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries: Vec<&Value> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter(|model| model["id"] == "shadowed")
        .collect();
    assert_eq!(entries.len(), 1, "one entry for the routable name: {body}");
    assert_eq!(entries[0]["owned_by"], "rrouter");
    assert_eq!(entries[0]["aggregate"]["context"]["max"], 1_048_576);

    let (status, body) = h.get("/v1/models/shadowed").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owned_by"], "rrouter");
    assert_eq!(body["members"][0]["ref"], "oai/shadowed");
}

#[tokio::test]
async fn alias_and_combo_cannot_claim_one_name() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;

    let (status, body) = h
        .post(
            "/api/aliases",
            json!({"alias": "taken", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "taken", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("alias"), "owner named in {body}");

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "owned", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "owned", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("combo"), "owner named in {body}");

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "owned", "models": ["openai/gpt-4.2"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["models"], json!(["openai/gpt-4.2"]), "{body}");
    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "taken", "target": "openai/gpt-4.2"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["target"], "openai/gpt-4.2");
}

#[tokio::test]
async fn names_are_stored_canonically_and_mixed_case_calls_still_resolve() {
    let mock = start_mock().await;
    let h = harness();
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "  Main Combo ", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], json!("main-combo"));

    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "MAIN COMBO", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = h.get("/api/combos").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&str> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|combo| combo["name"].as_str())
        .collect();
    assert_eq!(names, vec!["main-combo"]);

    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": "openai", "id": "My Model"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], json!("my-model"));
}

#[tokio::test]
async fn colliding_alias_and_combo_list_once_and_the_combo_still_routes() {
    let mock = start_mock().await;
    let h = harness();
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_alias("dual", "openai/alpha")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("dual", &["openai/alpha".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries: Vec<&Value> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter(|model| model["id"] == "dual")
        .collect();
    assert_eq!(entries.len(), 1, "one entry for one name: {body}");
    assert_eq!(entries[0]["owned_by"], "rrouter");
    assert!(
        entries[0].get("members").is_none(),
        "the alias entry, not the combo: {body}"
    );

    let (status, body) = h.get("/v1/models/dual").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owned_by"], "rrouter");
    assert!(body.get("members").is_none(), "{body}");

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({"model": "combo:dual", "messages": [{"role": "user", "content": "ping"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong", "{body}");
}

#[tokio::test]
async fn stable_group_slug_reference_also_matches_and_normalization() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");

    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    let rrouter_store::PresetUpdateOutcome::Updated(saved) = h
        .state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("save")
    else {
        panic!("expected updated");
    };
    assert_eq!(saved.layout.groups[0].slug.as_deref(), Some("main"));

    let mut renamed = saved.layout.clone();
    renamed.groups[0].name = "Primary".into();
    h.state
        .store
        .update_model_preset_layout(preset.id, saved.revision, &renamed, "test")
        .await
        .expect("rename");

    let (status, body) = h.get("/api/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("data");
    let grouped = rows
        .iter()
        .find(|row| row["provider"] == "openai" && row["id"] == "gpt-4.1")
        .expect("grouped gpt-4.1");
    assert_eq!(grouped["ref"], "openai/gpt-4.1");
    assert_eq!(grouped["reference"], "main/oai/gpt-4.1");
    let also: Vec<&str> = grouped["also_matches"]
        .as_array()
        .expect("also_matches")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(also.contains(&"main/openai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"primary/oai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"oai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"openai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"gpt-4.1"), "{also:?}");
    assert!(!also.contains(&"main/oai/gpt-4.1"), "{also:?}");

    let ungrouped = rows
        .iter()
        .find(|row| row["provider"] == "openai" && row["id"] == "gpt-4.1-mini")
        .expect("ungrouped gpt-4.1-mini");
    assert_eq!(ungrouped["ref"], "openai/gpt-4.1-mini");
    assert_eq!(ungrouped["reference"], "openai/gpt-4.1-mini");
    let ungrouped_also: Vec<&str> = ungrouped["also_matches"]
        .as_array()
        .expect("also_matches")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ungrouped_also.contains(&"oai/gpt-4.1-mini"),
        "{ungrouped_also:?}"
    );
    assert!(
        ungrouped_also.contains(&"gpt-4.1-mini"),
        "{ungrouped_also:?}"
    );

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let group_entry = body["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|g| g["id"] == "g-main")
        .expect("g-main");
    assert_eq!(
        group_entry["name"], "primary",
        "the rename is stored canonical"
    );
    assert_eq!(group_entry["slug"], "main");
    assert!(
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|m| m["id"] == "main/oai/gpt-4.1"),
        "v1/models uses stable slug: {body}"
    );

    for path in [
        "/v1/models/main/oai/gpt-4.1",
        "/v1/models/Primary/oai/gpt-4.1",
    ] {
        let (status, body) = h.get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body["id"], "main/oai/gpt-4.1");
    }

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "Primary/openai/gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = crate::support::settle(
        "the usage row for the request",
        || async {
            h.state
                .store
                .recent_usage(&rrouter_store::UsageQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .expect("usage")
        },
        |events| !events.is_empty(),
    )
    .await;
    let latest = events.first().expect("usage row");
    assert_eq!(
        latest.requested_model.as_deref(),
        Some("primary/openai/gpt-4.1"),
        "usage requested_model is the client's string in stored (canonical) spelling"
    );
    assert_eq!(
        latest.model, "main/oai/gpt-4.1",
        "routing model is normalized to canonical slug/code/id"
    );
}

#[tokio::test]
async fn key_default_group_crud_and_admit_enforcement() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset")
        .expect("default");

    let (allowed_secret, allowed_key) = h
        .state
        .store
        .create_api_key(Some("allowed"))
        .await
        .expect("allowed key");
    let (denied_secret, denied_key) = h
        .state
        .store
        .create_api_key(Some("denied"))
        .await
        .expect("denied key");

    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "Main Pool".into(),
            slug: None,
            provider: None,
            visible: true,
            access: Some(rrouter_store::GroupAccess {
                keys: vec![allowed_key.id],
                ..Default::default()
            }),
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("save layout");

    let (status, created) = h
        .post(
            "/api/keys",
            json!({ "name": "with-group", "default_group": "Main Pool" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["default_group"], "main-pool");
    let created_id = created["id"].as_str().expect("id");

    let (status, bad) = h
        .post(
            "/api/keys",
            json!({ "name": "bad-group", "default_group": "nonexistent" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, patched) = h
        .patch(
            &format!("/api/keys/{created_id}"),
            json!({ "default_group": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert!(patched["default_group"].is_null(), "{patched}");

    for id in [allowed_key.id, denied_key.id] {
        let (status, body) = h
            .patch(
                &format!("/api/keys/{id}"),
                json!({ "default_group": "main-pool" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["default_group"], "main-pool");
    }

    let (status, ok_body) = h
        .post_as(
            "/v1/chat/completions",
            &allowed_secret,
            json!({
                "model": "gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{ok_body}");

    let (status, denied_body) = h
        .post_as(
            "/v1/chat/completions",
            &denied_secret,
            json!({
                "model": "gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied_body}");
}

fn legacy_model_row(provider: &str, model: &str, source: &str) -> ModelRow {
    ModelRow {
        provider: provider.to_string(),
        model: model.to_string(),
        display: None,
        context: None,
        max_output: None,
        caps: json!({}),
        cost: None,
        source: source.to_string(),
        updated_at: 0,
    }
}

async fn legacy_endpoint(
    h: &Harness,
    protocol: &str,
    name: &str,
    base_url: &str,
) -> rrouter_store::Connection {
    h.state
        .store
        .create_connection(
            protocol,
            "api_key",
            Credentials {
                api_key: Some(format!("sk-{name}")),
                base_url_override: Some(base_url.to_string()),
                ..Credentials::default()
            },
            Some(name),
        )
        .await
        .expect("legacy connection")
}

#[tokio::test]
async fn legacy_named_endpoint_moves_onto_a_custom_provider() {
    let h = harness();
    h.state.reload_providers().await.expect("catalog");
    let free = legacy_endpoint(&h, "openai", "freellm", "https://freellm.example/v1/").await;

    for (model, source) in [
        ("endpoint-model", "custom"),
        ("discovered-model", "upstream"),
        ("gpt-4.1", "synced"),
    ] {
        h.state
            .store
            .upsert_model(&legacy_model_row("openai", model, source))
            .await
            .expect("model row");
    }
    h.state
        .store
        .upsert_free_model(&FreeModel {
            provider: "openai".into(),
            model: "free-model".into(),
            free: true,
            price: None,
            source: "provider-list".into(),
            connection_id: Some(free.id),
            discovered_at: 1,
        })
        .await
        .expect("free row");

    let report = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("migration");
    assert_eq!(
        (report.migrated, report.skipped),
        (1, 0),
        "one endpoint moves, nothing is skipped: {report:?}"
    );

    let profile = h
        .state
        .store
        .provider_profile("freellm")
        .await
        .expect("profile read")
        .expect("freellm provider");
    assert_eq!(profile.code, "freellm");
    assert_eq!(profile.display.as_deref(), Some("freellm"));
    assert_eq!(profile.dialect.as_deref(), Some("openai"));
    assert_eq!(
        profile.base_url.as_deref(),
        Some("https://freellm.example/v1"),
        "the trailing slash is normalized away, like the create route does"
    );
    assert!(h.state.provider_is_custom("freellm"));
    assert_eq!(h.state.provider_code("freellm"), "freellm");

    let moved = h
        .state
        .store
        .get_connection(free.id)
        .await
        .expect("connection read")
        .expect("connection survives");
    assert_eq!(
        moved.provider, "freellm",
        "the account now points at its own provider"
    );
    assert_eq!(
        moved.credentials.base_url_override.as_deref(),
        Some("https://freellm.example/v1/"),
        "the account keeps the address dispatch actually uses"
    );

    let models = h.state.store.list_models().await.expect("models");
    let owner = |provider: &str, model: &str| {
        models
            .iter()
            .any(|row| row.provider == provider && row.model == model)
    };
    assert!(owner("freellm", "endpoint-model"), "custom row follows");
    assert!(owner("freellm", "discovered-model"), "upstream row follows");
    assert!(
        owner("openai", "gpt-4.1"),
        "the compiled provider's catalog row stays where it belongs"
    );
    let free_rows = h.state.store.list_free_models().await.expect("free models");
    assert!(
        free_rows
            .iter()
            .any(|row| row.provider == "freellm" && row.model == "free-model"),
        "a discovered free row follows the account that proved it: {free_rows:?}"
    );

    let again = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("second migration");
    assert_eq!((again.migrated, again.skipped), (0, 0), "one-time");

    let later = legacy_endpoint(&h, "openai", "later", "https://later.example/v1").await;
    let after = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("after the marker");
    assert_eq!(after.migrated, 0, "the marker stops a second pass");
    let later = h
        .state
        .store
        .get_connection(later.id)
        .await
        .expect("read")
        .expect("row");
    assert_eq!(later.provider, "openai", "a later look-alike is left alone");
}

#[tokio::test]
async fn legacy_migration_leaves_plain_accounts_alone() {
    let h = harness();
    h.state.reload_providers().await.expect("catalog");
    let official = rrouter_auth::get("openai").expect("openai spec").base_url;

    let plain = legacy_endpoint(&h, "openai", "prod-key", official).await;
    let unnamed = h
        .state
        .store
        .create_connection(
            "openai",
            "api_key",
            Credentials {
                api_key: Some("sk-proxy".into()),
                base_url_override: Some("https://relay.example/v1".into()),
                ..Credentials::default()
            },
            None,
        )
        .await
        .expect("unnamed account");
    let broken = legacy_endpoint(&h, "openai", "Broken", "not a url").await;
    let colliding = legacy_endpoint(&h, "openai", "OpenAI", "https://second.example/v1").await;

    let report = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("migration");
    assert_eq!(
        (report.migrated, report.skipped),
        (1, 2),
        "the endpoint moves; the official-host and unusable ones are skipped: {report:?}"
    );

    for (id, provider) in [
        (plain.id, "openai"),
        (unnamed.id, "openai"),
        (broken.id, "openai"),
    ] {
        let row = h
            .state
            .store
            .get_connection(id)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(row.provider, provider, "account {id} must not move");
    }
    assert!(
        h.state
            .store
            .provider_profile("broken")
            .await
            .expect("read")
            .is_none(),
        "a skipped account creates no provider"
    );

    let moved = h
        .state
        .store
        .get_connection(colliding.id)
        .await
        .expect("read")
        .expect("row");
    assert_eq!(moved.provider, "openai-2");
    let profile = h
        .state
        .store
        .provider_profile("openai-2")
        .await
        .expect("read")
        .expect("provider");
    assert_eq!(profile.code, "openai-2");
    assert_eq!(profile.display.as_deref(), Some("OpenAI"));

    let models = h.state.store.list_models().await.expect("models");
    assert!(
        models.iter().all(|row| row.provider != "openai-2"),
        "no model row is claimed while the protocol provider is shared"
    );
}

#[tokio::test]
async fn custom_provider_connection_needs_no_base_url_override() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/models/providers",
            json!({
                "name": "Acme Gateway",
                "code": "acme",
                "base_url": mock,
                "dialect": "openai",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().expect("provider id").to_string();

    let (status, body) = h
        .post(
            "/api/connections",
            json!({"provider": id, "auth_type": "api_key", "credentials": {"api_key": "sk-1"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["base_url_override"], mock, "{body}");

    let (status, body) = h
        .post(
            "/api/connections",
            json!({
                "provider": id,
                "auth_type": "api_key",
                "credentials": {"api_key": "sk-2", "base_url_override": ""},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["base_url_override"], mock, "{body}");
}

#[tokio::test]
async fn models_count_matches_registry_list_across_states() {
    let h = harness();

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(count_body["count"], 0);
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "synced-only-model".into(),
            display: Some("Synced Only".into()),
            context: Some(128_000),
            max_output: Some(4_096),
            caps: json!({}),
            cost: None,
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("synced row");

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(count_body["count"], 0);
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    let mock = start_mock().await;
    let openai_conn = h.connect("openai", &mock).await;

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    let connected_len = list_body["data"].as_array().expect("data").len() as u64;
    assert!(connected_len > 0);
    assert_eq!(count_body["count"].as_u64(), Some(connected_len));

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "custom-model-1".into(),
            display: Some("Custom 1".into()),
            context: Some(64_000),
            max_output: Some(8_192),
            caps: json!({}),
            cost: None,
            source: "custom".into(),
            updated_at: 0,
        })
        .await
        .expect("custom row");
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "unknown-provider".into(),
            model: "ignored-upstream".into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: SOURCE_UPSTREAM.into(),
            updated_at: 0,
        })
        .await
        .expect("unknown upstream row");

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    let with_custom_len = list_body["data"].as_array().expect("data").len() as u64;
    assert_eq!(with_custom_len, connected_len + 1);
    assert_eq!(count_body["count"].as_u64(), Some(with_custom_len));

    h.state
        .store
        .set_disabled("custom-model-1", true)
        .await
        .expect("disable");
    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    let conn_id = uuid::Uuid::parse_str(&openai_conn).expect("uuid");
    h.state
        .store
        .set_connection_active(conn_id, false)
        .await
        .expect("pause");
    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    assert_eq!(count_body["count"], 0);
}

#[tokio::test]
async fn models_count_allows_non_admin_readers() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;

    let setup_code = h.state.auth.code().expect("setup code");
    let setup_req = Request::builder()
        .method("POST")
        .uri("/api/auth/setup")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "setup_code": setup_code,
                "name": "Owner",
                "email": "owner@example.com",
                "password": "correct horse battery",
            })
            .to_string(),
        ))
        .expect("setup req");
    let setup_res = h.router.clone().oneshot(setup_req).await.expect("setup");
    assert_eq!(setup_res.status(), StatusCode::CREATED);
    let owner_cookie = setup_res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .expect("owner cookie")
        .to_string();

    let invite_req = Request::builder()
        .method("POST")
        .uri("/api/users/invites")
        .header("content-type", "application/json")
        .header("cookie", &owner_cookie)
        .header("x-rrouter-csrf", "1")
        .body(Body::from(
            json!({"email": "member@example.com", "role": "member"}).to_string(),
        ))
        .expect("invite req");
    let (invite_status, invite_body) = h.call(invite_req).await;
    assert_eq!(invite_status, StatusCode::CREATED, "{invite_body}");
    let token = invite_body["token"].as_str().expect("token");

    let signup_req = Request::builder()
        .method("POST")
        .uri("/api/auth/signup")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "token": token,
                "name": "Member",
                "password": "another long password",
            })
            .to_string(),
        ))
        .expect("signup req");
    let signup_res = h.router.clone().oneshot(signup_req).await.expect("signup");
    assert_eq!(signup_res.status(), StatusCode::CREATED);
    let member_cookie = signup_res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .expect("member cookie")
        .to_string();

    let system_req = Request::builder()
        .method("GET")
        .uri("/api/system")
        .header("cookie", &member_cookie)
        .body(Body::empty())
        .expect("system req");
    let (system_status, _) = h.call(system_req).await;
    assert_eq!(system_status, StatusCode::FORBIDDEN);

    let count_req = Request::builder()
        .method("GET")
        .uri("/api/models/count")
        .header("cookie", &member_cookie)
        .body(Body::empty())
        .expect("count req");
    let (count_status, count_body) = h.call(count_req).await;
    assert_eq!(count_status, StatusCode::OK, "{count_body}");
    assert!(count_body["count"].as_u64().expect("count") > 0);
}

#[tokio::test]
async fn registry_list_benchmark_large_layout_and_count_payload() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/models/providers",
            json!({
                "name": "Bench Provider",
                "code": "bench",
                "base_url": mock,
                "dialect": "openai",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let provider_id = created["id"].as_str().expect("provider id").to_string();
    h.connect(&provider_id, &mock).await;

    for idx in 0..500usize {
        h.state
            .store
            .upsert_model(&ModelRow {
                provider: provider_id.clone(),
                model: format!("bench-model-{idx:04}"),
                display: Some(format!("Bench Model {idx}")),
                context: Some(128_000),
                max_output: Some(16_384),
                caps: json!({"vision": true, "tools": true}),
                cost: Some(json!({"input": 1.0, "output": 2.0})),
                source: "custom".into(),
                updated_at: 0,
            })
            .await
            .expect("upsert bench model");
    }

    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default preset");

    let mut groups = Vec::with_capacity(200);
    for g in 0..200usize {
        let is_free = g % 2 == 0;
        let id = if is_free {
            format!("g-{g:03}")
        } else {
            format!("provider:other-provider-{g}")
        };
        groups.push(LayoutGroup {
            id,
            name: format!("Group {g}"),
            slug: if is_free {
                Some(format!("group-{g:03}"))
            } else {
                None
            },
            provider: if is_free {
                None
            } else {
                Some(format!("other-provider-{g}"))
            },
            visible: true,
            access: None,
        });
    }

    let mut items = Vec::with_capacity(5_000);
    for i in 0..5_000usize {
        let (prov, model_id, group) = if i >= 4_500 {
            let model_idx = i - 4_500;
            let group_idx = (model_idx * 2) % 200;
            (
                provider_id.clone(),
                format!("bench-model-{model_idx:04}"),
                Some(format!("g-{group_idx:03}")),
            )
        } else {
            let g = i % 200;
            if g % 2 == 0 {
                (
                    format!("decoy-provider-{}", i % 20),
                    format!("decoy-model-{i:04}"),
                    Some(format!("g-{g:03}")),
                )
            } else {
                (
                    format!("other-provider-{g}"),
                    format!("decoy-model-{i:04}"),
                    Some(format!("provider:other-provider-{g}")),
                )
            }
        };
        items.push(LayoutItem {
            provider: prov,
            id: model_id,
            group,
            position: i as u32,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        });
    }

    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups,
        items,
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "bench")
        .await
        .expect("layout write");

    let (list_status, list_bytes, list_body) =
        tokio::time::timeout(Duration::from_secs(5), h.get_with_bytes("/api/models"))
            .await
            .expect("the model list answers within its bound");
    assert_eq!(list_status, StatusCode::OK);
    let listed = list_body["data"].as_array().expect("data");
    assert_eq!(listed.len(), 500);
    assert!(listed.iter().all(|item| {
        item["reference"]
            .as_str()
            .is_some_and(|r| r.starts_with("group-") && r.contains("/bench/bench-model-"))
    }));

    let (count_status, count_bytes, count_body) = tokio::time::timeout(
        Duration::from_secs(5),
        h.get_with_bytes("/api/models/count"),
    )
    .await
    .expect("the model count answers within its bound");
    assert_eq!(count_status, StatusCode::OK);
    assert_eq!(count_body["count"], 500);
    assert!(count_bytes < list_bytes);

    eprintln!(
        "BENCHMARK models=500 items=5000 groups=200 list_bytes={} count_bytes={}",
        list_bytes, count_bytes
    );
}
