use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use rrouter_gateway::{app, auth::Auth, config::Config, AppState};
use rrouter_router::{Breaker, Catalog, Dispatcher, Planner};
use rrouter_store::{Credentials, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;

struct Mock {
    hits: AtomicUsize,
    last_body: std::sync::Mutex<String>,
}

async fn mock_chat(State(mock): State<Arc<Mock>>, body: String) -> Response {
    mock.hits.fetch_add(1, Ordering::SeqCst);
    *mock.last_body.lock().expect("body lock") = body.clone();
    let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

    let content = value
        .pointer("/messages/0/content")
        .cloned()
        .unwrap_or(Value::Null);
    let prompt_chars = match &content {
        Value::String(text) => text.len(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .map(str::len)
            .sum(),
        _ => 0,
    };
    if prompt_chars > 32 * 1024 * 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "maximum context length exceeded"}})),
        )
            .into_response();
    }

    let text = content_text(&content);
    let lower = text.to_ascii_lowercase();
    let prompt_tokens = (prompt_chars / 4).max(1);

    if lower.contains("what single color") {
        return completion("red", prompt_tokens, 1, "stop", None);
    }
    if lower.contains("probe-") {
        if let Some(needle) = find_needle(&text) {
            return completion(&needle, prompt_tokens, 3, "stop", None);
        }
        return completion("none", prompt_tokens, 1, "stop", None);
    }
    if lower.contains("how many krells") {
        return completion("54", prompt_tokens, 8, "stop", Some(120));
    }
    if lower.contains("fictional article") {
        let document = json!({
            "title": "A field guide to nothing",
            "tags": ["probe", "test"],
            "rating": 4,
            "status": "draft",
        })
        .to_string();
        return completion(&document, prompt_tokens, 30, "stop", None);
    }
    if let Some(tools) = value.get("tools").and_then(Value::as_array) {
        if tools.is_empty() {
            return completion("4", prompt_tokens, 2, "stop", None);
        }
        if lower.contains("tokyo and paris") {
            return tool_response(json!([
                {"function": {"name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}},
                {"function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}},
            ]));
        }
        if lower.contains("2+2") || lower.contains("2 + 2") {
            return completion("4", prompt_tokens, 2, "stop", None);
        }
        return tool_response(json!([
            {"function": {"name": "get_weather", "arguments": "{\"city\":\"Tokyo\",\"unit\":\"celsius\"}"}},
        ]));
    }
    completion("1\n2\n3", prompt_tokens, 3, "length", None)
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn find_needle(text: &str) -> Option<String> {
    let start = text.find("PROBE-")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn completion(
    text: &str,
    prompt_tokens: usize,
    completion_tokens: u32,
    finish_reason: &str,
    reasoning_tokens: Option<u32>,
) -> Response {
    let mut usage = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
    });
    if let Some(tokens) = reasoning_tokens {
        usage["completion_tokens_details"] = json!({ "reasoning_tokens": tokens });
    }
    Json(json!({
        "id": "chatcmpl-probe",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": text },
            "finish_reason": finish_reason,
        }],
        "usage": usage,
    }))
    .into_response()
}

fn tool_response(calls: Value) -> Response {
    Json(json!({
        "id": "chatcmpl-probe",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": null, "tool_calls": calls },
            "finish_reason": "tool_calls",
        }],
        "usage": { "prompt_tokens": 60, "completion_tokens": 20 },
    }))
    .into_response()
}

async fn start_mock() -> (Arc<Mock>, String) {
    let mock = Arc::new(Mock {
        hits: AtomicUsize::new(0),
        last_body: std::sync::Mutex::new(String::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    let router = Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .with_state(Arc::clone(&mock));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (mock, format!("http://{addr}"))
}

struct H {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

fn config() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("probes"),
        master_key: None,
        require_api_key: false,
        request_timeout_secs: 60,
        stream_first_byte_timeout_secs: 60,
        stream_idle_timeout_secs: 120,
        max_response_bytes: 32 * 1024 * 1024,
        max_error_body_bytes: 64 * 1024,
        connect_timeout_secs: 5,
        log_filter: "rrouter=error".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: Some("adm-test".into()),
        max_concurrency: 0,
        max_attempts: 4,
        retry_attempts: 1,
        retry_base_ms: 10,
        retry_max_ms: 50,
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
        dispatcher: Arc::new(Dispatcher::new(Breaker::new()).with_max_attempts(4)),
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
        let (status, _, value) = self.call(Method::POST, uri, Some(body), headers).await;
        (status, value)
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

    async fn invite(&self, owner: &str, email: &str, role: &str) -> String {
        let (status, body) = self
            .post(
                "/api/users/invites",
                json!({"email": email, "role": role}),
                &csrf(owner),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "invite: {body}");
        let token = body["token"].as_str().expect("token").to_string();
        let (status, headers, signed) = self
            .call(
                Method::POST,
                "/api/auth/signup",
                Some(
                    json!({"token": token, "name": "Reader", "password": "another long password"}),
                ),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "signup: {signed}");
        cookie_of(&headers).expect("session cookie")
    }

    async fn connect(&self, provider: &str, base_url: &str) {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            base_url_override: Some(base_url.to_string()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection(provider, "api_key", creds, Some("mock"))
            .await
            .expect("connection");
    }

    async fn run_to_completion(&self, owner: &str, body: Value) -> Value {
        let (status, started) = self.post("/api/probes", body, &csrf(owner)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "start: {started}");
        let runs = started["runs"].as_array().expect("runs").clone();
        assert!(!runs.is_empty(), "{started}");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut finished = Vec::with_capacity(runs.len());
        for run in runs {
            let id = run["id"].as_str().expect("run id").to_string();
            loop {
                let (status, body) = self
                    .get(&format!("/api/probes/runs/{id}"), &auth(owner))
                    .await;
                assert_eq!(status, StatusCode::OK, "{body}");
                let state = body["status"].as_str().unwrap_or("");
                if state == "done" || state == "failed" {
                    finished.push(body.clone());
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "run stuck: {body}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Value::Array(finished)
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

fn auth(cookie: &str) -> [(&str, &str); 1] {
    [("cookie", cookie)]
}

fn csrf(cookie: &str) -> [(&str, &str); 2] {
    [("cookie", cookie), ("x-rrouter-csrf", "1")]
}

fn result_of<'a>(run: &'a Value, kind: &str) -> &'a Value {
    run["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|result| result["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} result in {run}"))
}

#[tokio::test]
async fn probe_batch_records_every_capability_and_applies_the_chosen_facts() {
    let (_mock, url) = start_mock().await;
    let h = harness();
    h.connect("openai", &url).await;
    let owner = h.setup().await;

    let finished = h
        .run_to_completion(
            &owner,
            json!({
                "models": ["openai/gpt-4.1"],
                "kinds": ["max_output", "vision", "tools", "reasoning", "structured"],
                "ceiling": 65536,
            }),
        )
        .await;
    let run = &finished[0];
    assert_eq!(run["model"], "openai/gpt-4.1");
    assert_eq!(run["status"], "done");
    assert_eq!(run["kinds"].as_array().expect("kinds").len(), 5);

    let vision = result_of(run, "vision");
    assert_eq!(vision["status"], "pass");
    assert_eq!(vision["data"]["supported"], true);
    assert_eq!(vision["data"]["passed"], true);
    let tools = result_of(run, "tools");
    assert_eq!(tools["status"], "pass", "{tools}");
    assert_eq!(tools["data"]["single"], true);
    assert_eq!(tools["data"]["no_call"], true);
    assert_eq!(tools["data"]["parallel"], true);
    let reasoning = result_of(run, "reasoning");
    assert_eq!(reasoning["status"], "pass", "{reasoning}");
    assert_eq!(reasoning["data"]["reasoning_tokens"], 120);
    let structured = result_of(run, "structured");
    assert_eq!(structured["status"], "pass", "{structured}");
    let output = result_of(run, "max_output");
    assert_eq!(output["data"]["completion_tokens"], 3);
    assert_eq!(output["data"]["hit_limit"], true);

    let detected = &run["detected"];
    assert_eq!(detected["vision"], true);
    assert_eq!(detected["tools"], true);
    assert_eq!(detected["reasoning"], true);
    assert_eq!(detected["structured"], true);
    assert_eq!(detected["max_output"], 3);

    let run_id = run["id"].as_str().expect("run id");
    let (status, body) = h
        .post(
            &format!("/api/probes/runs/{run_id}/apply"),
            json!({"fields": ["vision", "max_output"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["capabilities"]["vision"], true);
    assert_eq!(body["max_output"], 3);
    assert_eq!(body["capabilities"]["tools"], true, "untouched");
    assert_eq!(body["capabilities"]["reasoning"], false, "untouched");

    let (status, body) = h
        .post(
            &format!("/api/probes/runs/{run_id}/apply"),
            json!({"fields": ["structured"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let rows = h.state.store.list_models().await.expect("rows");
    let row = rows
        .iter()
        .find(|row| row.provider == "openai" && row.model == "gpt-4.1")
        .expect("applied row");
    assert_eq!(row.source, "probe");
    assert_eq!(row.max_output, Some(3));
    assert_eq!(row.caps["vision"], true);
}

#[tokio::test]
async fn probe_context_bisects_and_recall_uses_the_accepted_window() {
    let (_mock, url) = start_mock().await;
    let h = harness();
    h.connect("openai", &url).await;
    let owner = h.setup().await;

    let finished = h
        .run_to_completion(
            &owner,
            json!({
                "models": ["openai/gpt-4.1"],
                "kinds": ["context", "recall"],
                "ceiling": 131072,
            }),
        )
        .await;
    let run = &finished[0];
    assert_eq!(run["status"], "done", "{run}");
    let context = result_of(run, "context");
    assert_eq!(context["status"], "pass", "{context}");
    let accepted = context["data"]["accepted_tokens"]
        .as_u64()
        .expect("accepted");

    assert!(
        accepted > 8_192 && accepted <= 32_768,
        "accepted {accepted}"
    );
    let rejected = context["data"]["rejected_tokens"]
        .as_u64()
        .expect("rejected");
    assert!(
        rejected > accepted,
        "rejected {rejected} > accepted {accepted}"
    );
    assert!(context["data"]["calls"].as_u64().unwrap_or(0) >= 4);

    let recall = result_of(run, "recall");
    assert_eq!(recall["status"], "pass", "{recall}");
    assert_eq!(recall["data"]["depths"].as_array().map(Vec::len), Some(3));
    assert_eq!(run["detected"]["context"], accepted);
}

#[tokio::test]
async fn probe_request_validates_its_body() {
    let h = harness();
    let owner = h.setup().await;

    for (body, why) in [
        (json!({"kinds": ["vision"]}), "missing models"),
        (json!({"models": [], "kinds": ["vision"]}), "empty models"),
        (
            json!({"models": ["openai/gpt-4.1"], "kinds": []}),
            "empty kinds",
        ),
        (
            json!({"models": ["openai/gpt-4.1"], "kinds": ["telepathy"]}),
            "unknown kind",
        ),
        (
            json!({"models": ["openai/gpt-4.1"], "kinds": ["vision"], "ceiling": 2_000_000}),
            "ceiling too large",
        ),
    ] {
        let (status, response) = h.post("/api/probes", body, &csrf(&owner)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {response}");
    }
}

#[tokio::test]
async fn probe_latest_returns_one_run_per_model_and_unknown_ids_are_404() {
    let (_mock, url) = start_mock().await;
    let h = harness();
    h.connect("openai", &url).await;
    let owner = h.setup().await;

    h.run_to_completion(
        &owner,
        json!({
            "models": ["openai/gpt-4.1", "openai/gpt-4.1-mini"],
            "kinds": ["max_output"],
        }),
    )
    .await;

    let (status, body) = h
        .get(
            "/api/probes/latest?models=openai/gpt-4.1,openai/gpt-4.1-mini,openai/none",
            &auth(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["runs"].as_array().expect("runs").len(), 2);
    for run in body["runs"].as_array().expect("runs") {
        assert_eq!(run["status"], "done");
    }

    let (status, body) = h.get("/api/probes/latest", &auth(&owner)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "models required: {body}");
    let (status, _) = h
        .get(
            "/api/probes/runs/00000000-0000-0000-0000-000000000000",
            &auth(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h.get("/api/probes/runs/not-a-uuid", &auth(&owner)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn probe_upstream_rejecting_everything_records_a_failed_run() {
    let h = harness();
    let owner = h.setup().await;
    let (status, started) = h
        .post(
            "/api/probes",
            json!({"models": ["openai/gpt-4.1"], "kinds": ["vision"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let id = started["runs"][0]["id"]
        .as_str()
        .expect("run id")
        .to_string();

    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let finished = loop {
        let (_, body) = h
            .get(&format!("/api/probes/runs/{id}"), &auth(&owner))
            .await;
        let state = body["status"].as_str().unwrap_or("");
        if state == "done" || state == "failed" {
            break body.clone();
        }
        assert!(std::time::Instant::now() < deadline, "run stuck: {body}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(finished["status"], "failed");
    assert_eq!(result_of(&finished, "vision")["status"], "error");

    let (status, body) = h
        .post(
            &format!("/api/probes/runs/{id}/apply"),
            json!({"fields": ["vision"]}),
            &csrf(&owner),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let rows = h.state.store.list_models().await.expect("rows");
    assert!(
        rows.iter().all(|row| row.source != "probe"),
        "no facts applied: {rows:?}"
    );
}

#[tokio::test]
async fn probe_reader_can_read_runs_but_not_start_or_apply() {
    let (_mock, url) = start_mock().await;
    let h = harness();
    h.connect("openai", &url).await;
    let owner = h.setup().await;
    let finished = h
        .run_to_completion(
            &owner,
            json!({"models": ["openai/gpt-4.1"], "kinds": ["vision"]}),
        )
        .await;
    let run = &finished[0];
    let id = run["id"].as_str().expect("run id");
    let reader = h.invite(&owner, "reader@example.com", "member").await;

    let (status, body) = h
        .get(&format!("/api/probes/runs/{id}"), &auth(&reader))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], id);
    let (status, body) = h
        .get("/api/probes/latest?models=openai/gpt-4.1", &auth(&reader))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["runs"].as_array().expect("runs").len(), 1);

    let (status, _) = h
        .post(
            "/api/probes",
            json!({"models": ["openai/gpt-4.1"], "kinds": ["vision"]}),
            &csrf(&reader),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a reader may not start a run"
    );
    let (status, _) = h
        .post(
            &format!("/api/probes/runs/{id}/apply"),
            json!({"fields": ["vision"]}),
            &csrf(&reader),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a reader may not apply a run"
    );
    let rows = h.state.store.list_models().await.expect("rows");
    assert!(rows.iter().all(|row| row.source != "probe"));
}
