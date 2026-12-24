use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::{app, config::Config, AppState};
use rrouter_router::{Breaker, Dispatcher};
use rrouter_store::{BudgetWindow, CompressionEvent, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;

struct H {
    state: Arc<AppState>,
    router: Router,
    _data_dir: support::TempDir,
}

fn config_with(require_api_key: bool) -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: support::temp_path("compression"),
        master_key: None,
        require_api_key,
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
    harness_with(false)
}

fn harness_with(require_api_key: bool) -> H {
    let config = config_with(require_api_key);
    let data_dir = support::TempDir::adopt(config.data_dir.clone());
    let state = Arc::new(AppState {
        dispatcher: Arc::new(Dispatcher::new(Breaker::new()).with_max_attempts(4)),
        ..AppState::new(
            Arc::new(Store::open_in_memory().expect("store")),
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("client"),
            rrouter_gateway::config::ConfigSnapshot::from(config),
            rrouter_gateway::auth::Auth::load(&data_dir, false),
        )
    });
    let router = app(Arc::clone(&state));
    H {
        state,
        router,
        _data_dir: data_dir,
    }
}

impl H {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get_with(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut builder = Request::builder().method("GET").uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::empty()).expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    async fn get_text(&self, uri: &str) -> (StatusCode, String) {
        let request = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn put(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn post_with(
        &self,
        uri: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::from(body.to_string())).expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn connect_openai(&self, mock: &MockUpstream) {
        let creds = Credentials {
            api_key: Some("test-key".into()),
            base_url_override: Some(mock.url.clone()),
            ..Credentials::default()
        };
        self.state
            .store
            .create_connection("openai", "api_key", creds, Some("mock"))
            .await
            .expect("connection");
    }

    async fn reset_compression_defaults(&self) {
        let (status, body) = self
            .put(
                "/api/settings",
                json!({
                    "compression": {
                        "rtk": true,
                        "caveman": false,
                        "caveman_level": "full",
                        "context_mode": false,
                        "context_mode_level": "balanced",
                    }
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn record(
        &self,
        ts: i64,
        key: Option<uuid::Uuid>,
        before: u64,
        after: u64,
        caveman: bool,
        context: (u64, u64),
    ) {
        let (context_before, context_after) = context;
        self.state
            .store
            .record_compression(&CompressionEvent {
                ts,
                request_id: Some(uuid::Uuid::new_v4()),
                key_id: key,
                rtk_before: before,
                rtk_after: after,
                caveman,
                context_before,
                context_after,
            })
            .await
            .expect("record");
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

#[tokio::test]
async fn stats_sums_the_window_and_estimates_tokens() {
    let h = harness();
    let now = now();
    h.record(now - 60, None, 4_000, 1_200, false, (5_000, 2_000))
        .await;
    h.record(now - 120, None, 0, 0, true, (0, 0)).await;
    h.record(now - 30 * 24 * 3600, None, 999, 1, false, (0, 0))
        .await;

    let (status, body) = h.get("/api/compression/stats?hours=24").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["hours"], 24);
    assert_eq!(body["requests"], 2, "{body}");
    assert_eq!(body["rtk_requests"], 1);
    assert_eq!(body["rtk_before"], 4_000);
    assert_eq!(body["rtk_after"], 1_200);
    assert_eq!(body["rtk_saved"], 2_800);
    assert_eq!(body["rtk_saved_tokens_estimate"], 700, "2800 bytes / 4");
    assert_eq!(body["caveman_requests"], 1);
    assert_eq!(body["context_requests"], 1);
    assert_eq!(body["context_before"], 5_000);
    assert_eq!(body["context_after"], 2_000);
    assert_eq!(body["context_saved"], 3_000);
    assert_eq!(body["context_saved_tokens_estimate"], 750, "3000 bytes / 4");

    let (status, recent) = h.get("/api/compression/stats?hours=1").await;
    assert_eq!(status, StatusCode::OK, "{recent}");
    assert_eq!(recent["requests"], 2);
}

#[tokio::test]
async fn stats_is_zero_without_events() {
    let h = harness();
    let (status, body) = h.get("/api/compression/stats").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["requests"], 0);
    assert_eq!(body["rtk_requests"], 0);
    assert_eq!(body["rtk_before"], 0);
    assert_eq!(body["rtk_after"], 0);
    assert_eq!(body["rtk_saved"], 0);
    assert_eq!(body["rtk_saved_tokens_estimate"], 0);
    assert_eq!(body["caveman_requests"], 0);
    assert_eq!(body["context_requests"], 0);
    assert_eq!(body["context_before"], 0);
    assert_eq!(body["context_after"], 0);
    assert_eq!(body["context_saved"], 0);
    assert_eq!(body["context_saved_tokens_estimate"], 0);
}

#[tokio::test]
async fn stats_narrows_to_one_team() {
    let h = harness();
    let now = now();
    let team = h
        .state
        .store
        .create_team("alpha", 0, 0, BudgetWindow::Total)
        .await
        .expect("team");
    let (_, in_team) = h
        .state
        .store
        .create_api_key_in_team(Some("a"), Some(team.id))
        .await
        .expect("team key");
    let (_, global) = h.state.store.create_api_key(Some("g")).await.expect("key");
    h.record(now - 60, Some(in_team.id), 1_000, 250, true, (800, 200))
        .await;
    h.record(now - 60, Some(global.id), 8_000, 8_000, false, (0, 0))
        .await;

    let (status, all) = h.get("/api/compression/stats").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["hours"], 168, "one week is the default window");
    assert_eq!(all["requests"], 2);

    let (status, scoped) = h
        .get(&format!("/api/compression/stats?team_id={}", team.id))
        .await;
    assert_eq!(status, StatusCode::OK, "{scoped}");
    assert_eq!(scoped["requests"], 1, "{scoped}");
    assert_eq!(scoped["rtk_before"], 1_000);
    assert_eq!(scoped["rtk_saved"], 750);
    assert_eq!(scoped["caveman_requests"], 1);
    assert_eq!(scoped["context_requests"], 1);
    assert_eq!(scoped["context_before"], 800);
    assert_eq!(scoped["context_after"], 200);
    assert_eq!(scoped["context_saved"], 600);
    assert_eq!(scoped["context_saved_tokens_estimate"], 150);

    let (status, body) = h.get("/api/compression/stats?team_id=nope").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[derive(Clone)]
struct MockUpstream {
    url: String,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl MockUpstream {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let mock = Self {
            url: format!("http://{addr}"),
            seen: Arc::new(Mutex::new(Vec::new())),
        };
        let router = Router::new()
            .route("/v1/chat/completions", post(handle_mock))
            .with_state(mock.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        mock
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().expect("seen").clone()
    }
}

async fn handle_mock(State(mock): State<MockUpstream>, req: Request<Body>) -> Response {
    let bytes = req
        .into_body()
        .collect()
        .await
        .expect("mock body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    mock.seen.lock().expect("seen").push(body);
    axum::Json(json!({
        "id": "chatcmpl-ctx",
        "object": "chat.completion",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
    }))
    .into_response()
}

fn large_tool_result() -> String {
    (0..20)
        .map(|i| {
            let label = match i {
                0 => "HEAD_SECTION",
                7 => "needle_target",
                19 => "TAIL_SECTION",
                _ => "filler_record",
            };
            format!("{i:02} {label:<496}\n")
        })
        .collect()
}

fn large_tool_chat_body(prompt: &str, tool_content: &str) -> Value {
    json!({
        "model": "openai/gpt-4.1",
        "messages": [
            {"role": "user", "content": prompt},
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_ctx_1",
                    "type": "function",
                    "function": {
                        "name": "search",
                        "arguments": "{\"query\":\"needle_target\"}"
                    }
                }]
            },
            {
                "role": "tool",
                "tool_call_id": "call_ctx_1",
                "content": tool_content
            }
        ]
    })
}

fn metric_value(text: &str, name: &str) -> u64 {
    let prefix = format!("{name} ");
    text.lines()
        .find_map(|line| line.strip_prefix(&prefix)?.trim().parse::<u64>().ok())
        .unwrap_or_else(|| panic!("missing metric {name}"))
}

#[tokio::test]
async fn context_mode_settings_round_trip_validate_and_partial_patch() {
    let _settings = support::lock_settings().await;
    let h = harness();
    h.reset_compression_defaults().await;

    let (status, body) = h.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["compression"],
        json!({
            "rtk": true,
            "caveman": false,
            "caveman_level": "full",
            "context_mode": false,
            "context_mode_level": "balanced",
        })
    );
    assert!(!rrouter_gateway::settings::context_mode());
    assert_eq!(
        rrouter_gateway::settings::context_mode_level(),
        rrouter_rtk::ContextLevel::Balanced
    );

    let (status, body) = h
        .put(
            "/api/settings",
            json!({"compression": {"context_mode": true, "context_mode_level": "aggressive"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["compression"]["context_mode"], json!(true));
    assert_eq!(
        body["compression"]["context_mode_level"],
        json!("aggressive")
    );
    assert_eq!(body["compression"]["rtk"], json!(true));
    assert_eq!(body["compression"]["caveman"], json!(false));
    assert_eq!(body["compression"]["caveman_level"], json!("full"));
    assert!(rrouter_gateway::settings::context_mode());
    assert_eq!(
        rrouter_gateway::settings::context_mode_level(),
        rrouter_rtk::ContextLevel::Aggressive
    );

    let (status, body) = h
        .put(
            "/api/settings",
            json!({"compression": {"context_mode_level": "gentle"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["compression"]["context_mode"], json!(true));
    assert_eq!(body["compression"]["context_mode_level"], json!("gentle"));
    assert_eq!(body["compression"]["rtk"], json!(true));
    assert_eq!(body["compression"]["caveman"], json!(false));
    assert_eq!(body["compression"]["caveman_level"], json!("full"));
    assert_eq!(
        rrouter_gateway::settings::context_mode_level(),
        rrouter_rtk::ContextLevel::Gentle
    );

    for bad_level in [json!("extreme"), json!("Balanced"), json!(null), json!(2)] {
        let (status, body) = h
            .put(
                "/api/settings",
                json!({"compression": {"context_mode_level": bad_level}}),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.to_string().contains(
                "compression.context_mode_level must be one of gentle, balanced, aggressive"
            ),
            "{body}"
        );
    }

    for bad_switch in [json!("on"), json!(1), json!(null)] {
        let (status, body) = h
            .put(
                "/api/settings",
                json!({"compression": {"context_mode": bad_switch}}),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.to_string()
                .contains("compression.context_mode must be true or false"),
            "{body}"
        );
    }

    let (status, after_errors) = h.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{after_errors}");
    assert_eq!(after_errors["compression"]["context_mode"], json!(true));
    assert_eq!(
        after_errors["compression"]["context_mode_level"],
        json!("gentle")
    );

    h.reset_compression_defaults().await;
}

#[tokio::test]
async fn context_mode_cuts_large_tool_results_honours_header_and_records_stats() {
    let _settings = support::lock_settings().await;
    let mock = MockUpstream::start().await;
    let h = harness();
    h.connect_openai(&mock).await;
    h.reset_compression_defaults().await;

    let payload = large_tool_result();
    assert!(payload.len() > 8192);

    let (_, metrics_before) = h.get_text("/metrics").await;
    let ctx_req0 = metric_value(&metrics_before, "rrouter_context_mode_requests_total");
    let ctx_saved0 = metric_value(&metrics_before, "rrouter_context_mode_saved_bytes_total");

    let (status, body) = h
        .put(
            "/api/settings",
            json!({"compression": {"context_mode": true, "context_mode_level": "balanced"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            large_tool_chat_body("stored-on", &payload),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let sent = mock.seen();
    let cut_first = sent[0]["messages"][2]["content"]
        .as_str()
        .expect("cut tool result");
    assert!(cut_first.len() < payload.len(), "expected cut result");
    assert!(cut_first.contains("07 needle_target"), "{cut_first}");
    assert!(
        cut_first.contains("lines omitted ...]"),
        "expected omission marker: {cut_first}"
    );
    assert!(
        cut_first.contains("[context-mode: kept "),
        "expected footer marker: {cut_first}"
    );
    let expected_first_saved = (payload.len() - cut_first.len()) as u64;

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            large_tool_chat_body("header-off", &payload),
            &[("x-rrouter-context-mode", "off")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let sent = mock.seen();
    let bypassed = sent[1]["messages"][2]["content"]
        .as_str()
        .expect("bypassed tool result");
    assert_eq!(
        bypassed, payload,
        "x-rrouter-context-mode: off must send the result whole"
    );

    let (status, body) = h
        .put(
            "/api/settings",
            json!({"compression": {"context_mode": false}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _) = h
        .post_with(
            "/v1/chat/completions",
            large_tool_chat_body("header-on", &payload),
            &[("x-rrouter-context-mode", "on")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let sent = mock.seen();
    let cut_second = sent[2]["messages"][2]["content"]
        .as_str()
        .expect("header-enabled cut tool result");
    assert_eq!(
        cut_second, cut_first,
        "header-enabled cut must match deterministic output"
    );

    let stats = crate::support::settle(
        "the compression stats to count both requests",
        || async {
            let (status, body) = h.get("/api/compression/stats?hours=1").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        },
        |stats| stats["context_requests"].as_u64().unwrap_or(0) >= 2,
    )
    .await;
    assert_eq!(stats["requests"], 2, "{stats}");
    assert_eq!(stats["rtk_requests"], 0, "{stats}");
    assert_eq!(stats["rtk_before"], 0, "{stats}");
    assert_eq!(stats["rtk_after"], 0, "{stats}");
    assert_eq!(stats["context_requests"], 2, "{stats}");
    assert_eq!(
        stats["context_before"],
        (payload.len() * 2) as u64,
        "{stats}"
    );
    assert_eq!(
        stats["context_after"],
        (cut_first.len() * 2) as u64,
        "{stats}"
    );
    assert_eq!(stats["context_saved"], expected_first_saved * 2, "{stats}");
    assert_eq!(
        stats["context_saved_tokens_estimate"],
        (expected_first_saved * 2) / 4,
        "{stats}"
    );

    let (status, metrics_after) = h.get_text("/metrics").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        metric_value(&metrics_after, "rrouter_context_mode_requests_total") >= ctx_req0 + 2,
        "{metrics_after}"
    );
    assert!(
        metric_value(&metrics_after, "rrouter_context_mode_saved_bytes_total")
            >= ctx_saved0 + expected_first_saved * 2,
        "{metrics_after}"
    );

    h.reset_compression_defaults().await;
}

fn hint_of(body: &str) -> Option<(String, bool)> {
    let line = body.lines().last()?;
    let hint = line.strip_prefix("[lines ")?.strip_suffix(']')?;
    let (_, next) = hint.split_once("; next: ")?;
    match next.split_once("&col=") {
        Some((offset, col)) => Some((format!("{offset}&col={col}"), true)),
        None => Some((next.to_string(), false)),
    }
}

fn page_body<'a>(body: &'a str, hint: Option<&(String, bool)>) -> &'a str {
    let Some((_, mid_line)) = hint else {
        return body;
    };
    let line = body.lines().last().expect("hint line");
    let mut end = body.len() - line.len() - 1;
    if *mid_line && body.as_bytes().get(end - 1) == Some(&b'\n') {
        end -= 1;
    }
    &body[..end]
}

#[tokio::test]
async fn context_mode_recovery_pages_the_cut_text_and_hides_it_from_other_keys() {
    let _settings = support::lock_settings().await;
    let mock = MockUpstream::start().await;
    let h = harness_with(true);
    h.connect_openai(&mock).await;
    h.reset_compression_defaults().await;
    let (secret, _) = h
        .state
        .store
        .create_api_key(Some("ctx-owner"))
        .await
        .expect("owner key");
    let (other, _) = h
        .state
        .store
        .create_api_key(Some("ctx-other"))
        .await
        .expect("other key");
    let owner = format!("Bearer {secret}");
    let stranger = format!("Bearer {other}");

    let payload = large_tool_result();
    let (status, body) = h
        .post_with(
            "/v1/chat/completions",
            large_tool_chat_body("recover", &payload),
            &[("authorization", &owner), ("x-rrouter-context-mode", "on")],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let sent = mock.seen();
    let marker = sent[0]["messages"][2]["content"]
        .as_str()
        .expect("cut tool result");
    let id = marker
        .split("/v1/context/")
        .nth(1)
        .and_then(|rest| rest.get(..32))
        .expect("content id in the marker");
    assert!(
        marker.contains(&format!(
            "GET /v1/context/{id}?q=<words> or ?offset=<line> on this API with the same key"
        )),
        "{marker}"
    );

    let total: usize = marker
        .split(" of ")
        .nth(1)
        .and_then(|rest| rest.split(" bytes").next())
        .and_then(|n| n.parse().ok())
        .expect("total bytes in the marker");
    assert_eq!(total, payload.len());

    let mut query = "offset=1".to_string();
    let mut walked = String::new();
    let mut pages = 0;
    loop {
        let (status, headers, body) = h
            .get_with(
                &format!("/v1/context/{id}?{query}"),
                &[("authorization", &owner)],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(
            headers.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(body.len() <= 3500, "{} bytes", body.len());
        pages += 1;
        assert!(pages <= 10, "{pages}");
        let hint = hint_of(&body);
        walked.push_str(page_body(&body, hint.as_ref()));
        match hint {
            Some((next, _)) => query = next,
            None => break,
        }
    }
    assert!(pages >= 2, "{pages}");
    assert_eq!(walked, payload);

    let (status, _, hits) = h
        .get_with(
            &format!("/v1/context/{id}?q=needle_target"),
            &[("authorization", &owner)],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(hits.contains("07 needle_target"), "{hits}");

    let (status, _, missing) = h
        .get_with(
            &format!("/v1/context/{id}"),
            &[("authorization", &stranger)],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert!(missing.contains("re-run the tool"), "{missing}");

    let (status, _, _) = h.get_with(&format!("/v1/context/{id}"), &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = h
        .get_with("/v1/context/NOT-HEX", &[("authorization", &owner)])
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) = h
        .get_with(
            "/v1/context/0123456789abcdef0123456789abcdef",
            &[("authorization", &owner)],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    h.reset_compression_defaults().await;
}

#[tokio::test]
async fn model_list_markers_stay_out_of_the_settings_api() {
    let _settings = support::lock_settings().await;
    let h = harness();
    h.state
        .store
        .set_kv_setting("models.list.claude", "{\"complete\":true,\"at\":1}")
        .await
        .expect("marker");
    let (status, body) = h.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.to_string().contains("models.list."),
        "settings must not expose provider list markers: {body}"
    );
    let (status, body) = h
        .put(
            "/api/settings",
            json!({"models.list.claude": {"complete": false}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let stored = h
        .state
        .store
        .get_kv_setting("models.list.claude")
        .await
        .expect("read marker")
        .expect("marker kept");
    assert!(stored.contains("\"complete\":true"), "{stored}");
}
