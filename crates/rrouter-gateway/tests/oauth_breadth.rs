use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::Store;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

const GEMINI_ACCESS: &str = "GEMINI-ACCESS-TOKEN";
const GEMINI_REFRESH: &str = "GEMINI-REFRESH-TOKEN";
const QWEN_ACCESS: &str = "QWEN-ACCESS-TOKEN";
const QWEN_REFRESH: &str = "QWEN-REFRESH-TOKEN";
const PROJECT: &str = "gemini-cli-project";
const ID_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImdlbWluaUBleGFtcGxlLnRlc3QifQ.";
const GEMINI_CLIENT_ID: &str = "test-client-id";
const GEMINI_CLIENT_SECRET: &str = "test-client-secret";

static GEMINI_ENV: Mutex<()> = Mutex::new(());

struct Recorded {
    device_forms: Mutex<Vec<String>>,
    token_forms: Mutex<Vec<String>>,
    load_code_assist: AtomicUsize,
}

static MOCK: LazyLock<Arc<Recorded>> = LazyLock::new(|| {
    let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("mock listener");
    let addr = std_listener.local_addr().expect("mock address");
    std_listener
        .set_nonblocking(true)
        .expect("mock nonblocking");
    let recorded = Arc::new(Recorded {
        device_forms: Mutex::new(Vec::new()),
        token_forms: Mutex::new(Vec::new()),
        load_code_assist: AtomicUsize::new(0),
    });
    let router = Router::new()
        .route("/device", post(device))
        .route("/token", post(token))
        .route("/cca/v1internal:loadCodeAssist", post(load_code_assist))
        .route("/cca/v1internal:onboardUser", post(onboard_user))
        .with_state(Arc::clone(&recorded));
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        runtime.block_on(async move {
            let listener = TcpListener::from_std(std_listener).expect("tokio listener");
            axum::serve(listener, router).await.expect("mock server");
        });
    });

    std::env::set_var("RROUTER_ALLOW_INSECURE_OAUTH", "1");
    std::env::set_var(
        "RROUTER_OAUTH_OVERRIDE_GEMINI_CLI_AUTHORIZE",
        format!("http://{addr}/authorize"),
    );
    std::env::set_var(
        "RROUTER_OAUTH_OVERRIDE_GEMINI_CLI_TOKEN",
        format!("http://{addr}/token"),
    );
    std::env::set_var("RROUTER_GEMINI_CCA_HOST", format!("http://{addr}/cca"));
    std::env::set_var("RROUTER_GEMINI_CLI_CLIENT_ID", GEMINI_CLIENT_ID);
    std::env::set_var("RROUTER_GEMINI_CLI_CLIENT_SECRET", GEMINI_CLIENT_SECRET);
    std::env::set_var(
        "RROUTER_OAUTH_OVERRIDE_QWEN_CODE_DEVICE",
        format!("http://{addr}/device"),
    );
    std::env::set_var(
        "RROUTER_OAUTH_OVERRIDE_QWEN_CODE_TOKEN",
        format!("http://{addr}/token"),
    );
    rrouter_auth::reload_overrides();

    recorded
});

fn mock() -> Arc<Recorded> {
    Arc::clone(&MOCK)
}

async fn device(State(recorded): State<Arc<Recorded>>, body: String) -> Json<Value> {
    recorded.device_forms.lock().unwrap().push(body);
    Json(json!({
        "device_code": "DEVICE-CODE",
        "user_code": "USER-CODE",
        "verification_uri": "https://chat.qwen.ai/device",
        "verification_uri_complete": "https://chat.qwen.ai/device?code=USER-CODE",
        "expires_in": 900,
        "interval": 1,
    }))
}

async fn token(State(recorded): State<Arc<Recorded>>, body: String) -> impl IntoResponse {
    let form = url::form_decode(&body);
    if form.iter().any(|(k, _)| k == "device_code") {
        recorded.token_forms.lock().unwrap().push(body.clone());
        let verifier = form
            .iter()
            .find(|(k, _)| k == "code_verifier")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        if verifier.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_request", "error_description": "code_verifier"})),
            );
        }
        return (
            StatusCode::OK,
            Json(json!({
                "access_token": QWEN_ACCESS,
                "refresh_token": QWEN_REFRESH,
                "expires_in": 3600,
                "token_type": "Bearer",
                "resource_url": "https://portal.qwen.ai",
            })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "access_token": GEMINI_ACCESS,
            "refresh_token": GEMINI_REFRESH,
            "id_token": ID_TOKEN,
            "expires_in": 3600,
            "token_type": "Bearer",
        })),
    )
}

async fn load_code_assist(State(recorded): State<Arc<Recorded>>) -> Json<Value> {
    recorded.load_code_assist.fetch_add(1, Ordering::SeqCst);
    Json(json!({
        "currentTier": {"id": "free-tier", "name": "Free"},
        "allowedTiers": [{"id": "free-tier", "isDefault": true}],
        "cloudaicompanionProject": PROJECT,
    }))
}

async fn onboard_user() -> Json<Value> {
    Json(json!({"done": true, "response": {"cloudaicompanionProject": PROJECT}}))
}

mod url {
    pub fn form_decode(body: &str) -> Vec<(String, String)> {
        body.split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                (decode(key), decode(value))
            })
            .collect()
    }

    fn decode(value: &str) -> String {
        let bytes = value.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len() => {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                    out.push(b'%');
                }
                byte => out.push(byte),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn test_state() -> Arc<AppState> {
    Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("client"),
        )),
        planner: Arc::new(Planner::new()),
        dispatcher: Arc::new(Dispatcher::new(Breaker::new())),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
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

async fn post_json(state: Arc<AppState>, uri: &str, body: Value) -> (StatusCode, Value) {
    let response = app(state)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

fn query_param(url: &str, key: &str) -> String {
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    url::form_decode(query)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .unwrap_or_default()
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_cli_start_offers_the_google_installed_app_authorization() {
    let _env = GEMINI_ENV
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let _mock = mock();
    let state = test_state();
    let (status, value) = post_json(
        state.clone(),
        "/api/oauth/gemini-cli/start",
        json!({"manual": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["provider"], "gemini-cli");
    assert_eq!(value["flow"], "pkce");
    let challenge = &value["challenge"];
    assert_eq!(challenge["kind"], "pkce");
    assert_eq!(
        challenge["redirect_uri"],
        "http://127.0.0.1:54545/oauth2callback"
    );
    let authorize = challenge["authorize_url"].as_str().expect("authorize url");
    assert!(
        authorize.starts_with("http://127.0.0.1") || authorize.starts_with("https://"),
        "{authorize}"
    );
    assert_eq!(query_param(authorize, "client_id"), GEMINI_CLIENT_ID);
    assert_eq!(
        query_param(authorize, "redirect_uri"),
        "http://127.0.0.1:54545/oauth2callback"
    );
    assert_eq!(query_param(authorize, "access_type"), "offline");
    assert_eq!(query_param(authorize, "code_challenge_method"), "S256");
    assert!(
        query_param(authorize, "scope").contains("cloud-platform"),
        "{authorize}"
    );
    assert!(!query_param(authorize, "state").is_empty());
}

struct GeminiClientEnv;

impl GeminiClientEnv {
    fn unset() -> Self {
        std::env::remove_var("RROUTER_GEMINI_CLI_CLIENT_ID");
        std::env::remove_var("RROUTER_GEMINI_CLI_CLIENT_SECRET");
        Self
    }
}

impl Drop for GeminiClientEnv {
    fn drop(&mut self) {
        std::env::set_var("RROUTER_GEMINI_CLI_CLIENT_ID", GEMINI_CLIENT_ID);
        std::env::set_var("RROUTER_GEMINI_CLI_CLIENT_SECRET", GEMINI_CLIENT_SECRET);
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_cli_sign_in_without_env_returns_a_clear_400() {
    let _env = GEMINI_ENV
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let _mock = mock();
    let _unset = GeminiClientEnv::unset();
    let state = test_state();
    let (status, value) = post_json(
        state,
        "/api/oauth/gemini-cli/start",
        json!({"manual": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    let message = value["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("RROUTER_GEMINI_CLI_CLIENT_ID")
            && message.contains("RROUTER_GEMINI_CLI_CLIENT_SECRET"),
        "{value}"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn gemini_cli_sign_in_stores_the_discovered_code_assist_project() {
    let _env = GEMINI_ENV
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let mock = mock();
    let state = test_state();
    let (status, started) = post_json(
        state.clone(),
        "/api/oauth/gemini-cli/start",
        json!({"manual": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let id = started["id"].as_str().expect("id");
    let state_param = query_param(
        started["challenge"]["authorize_url"].as_str().expect("url"),
        "state",
    );
    let callback =
        format!("http://127.0.0.1:54545/oauth2callback?code=GEMINI-CODE&state={state_param}");
    let (status, done) = post_json(
        state.clone(),
        "/api/oauth/gemini-cli/complete",
        json!({"id": id, "callback_url": callback}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["provider"], "gemini-cli");

    assert_eq!(
        mock.load_code_assist.load(Ordering::SeqCst),
        1,
        "the sign-in must discover the Code Assist project"
    );
    let connection = state
        .store
        .get_connection(uuid::Uuid::parse_str(done["id"].as_str().expect("id")).expect("uuid"))
        .await
        .expect("connection")
        .expect("stored connection");
    assert_eq!(connection.auth_type, "oauth");
    assert_eq!(
        connection.credentials.extra.get("project_id"),
        Some(&Value::String(PROJECT.into()))
    );
    assert_eq!(
        connection.credentials.refresh_token.as_deref(),
        Some(GEMINI_REFRESH)
    );
}

#[tokio::test]
async fn qwen_code_device_sign_in_polls_with_pkce_and_stores_the_connection() {
    let mock = mock();
    mock.device_forms.lock().unwrap().clear();
    mock.token_forms.lock().unwrap().clear();
    let state = test_state();
    let (status, started) = post_json(state.clone(), "/api/oauth/qwen-code/start", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["provider"], "qwen-code");
    assert_eq!(started["flow"], "device_code");
    assert_eq!(started["challenge"]["kind"], "device_code");
    assert_eq!(started["challenge"]["user_code"], "USER-CODE");
    assert_eq!(
        started["challenge"]["verification_uri"],
        "https://chat.qwen.ai/device"
    );
    let id = started["id"].as_str().expect("id");

    let (status, done) = post_json(
        state.clone(),
        "/api/oauth/qwen-code/complete",
        json!({"id": id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["provider"], "qwen-code");

    {
        let device_forms = mock.device_forms.lock().unwrap();
        assert_eq!(device_forms.len(), 1, "one device request");
        assert!(
            device_forms[0].contains("code_challenge="),
            "device request must carry a PKCE challenge: {}",
            device_forms[0]
        );
        drop(device_forms);
        let token_forms = mock.token_forms.lock().unwrap();
        assert!(
            !token_forms.is_empty(),
            "the device sign-in must poll the token endpoint"
        );
        assert!(
            token_forms[0].contains("code_verifier="),
            "token poll must carry the PKCE verifier: {}",
            token_forms[0]
        );
    }

    let connection = state
        .store
        .get_connection(uuid::Uuid::parse_str(done["id"].as_str().expect("id")).expect("uuid"))
        .await
        .expect("connection")
        .expect("stored connection");
    assert_eq!(connection.auth_type, "oauth");
    assert_eq!(
        connection.credentials.access_token.as_deref(),
        Some(QWEN_ACCESS)
    );
    assert_eq!(
        connection.credentials.refresh_token.as_deref(),
        Some(QWEN_REFRESH)
    );
    assert_eq!(
        connection.credentials.extra.get("resource_url"),
        Some(&Value::String("https://portal.qwen.ai".into()))
    );
}

#[tokio::test]
async fn qwen_code_rejects_the_manual_callback_mode() {
    let _mock = mock();
    let state = test_state();
    let (status, value) =
        post_json(state, "/api/oauth/qwen-code/start", json!({"manual": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("device code"),
        "{value}"
    );
}

#[tokio::test]
async fn providers_without_a_published_third_party_flow_stay_unregistered() {
    let _mock = mock();
    let state = test_state();
    let response = app(state)
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/oauth/providers")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    let ids: Vec<&str> = value["data"]
        .as_array()
        .expect("providers")
        .iter()
        .filter_map(|provider| provider["id"].as_str())
        .collect();
    for unsupported in ["kimi", "grok", "kiro", "cursor"] {
        assert!(
            !ids.contains(&unsupported),
            "{unsupported} has no first-party flow third-party clients may use"
        );
        assert!(
            rrouter_auth::registry::get(unsupported).is_none()
                || rrouter_auth::login_flow_for(unsupported).is_none(),
            "{unsupported} must not advertise OAuth sign-in"
        );
    }
    assert!(ids.contains(&"gemini-cli"));
    assert!(ids.contains(&"qwen-code"));
}
