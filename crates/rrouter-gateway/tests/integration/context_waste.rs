use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_store::ModelRow;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support;
use crate::support::chaos::{Chaos, Fault};
use crate::support::gateway::Gateway;

const MODEL: &str = "gpt-4.1";

fn chat_ok() -> Value {
    json!({
        "id": "chatcmpl-context",
        "object": "chat.completion",
        "created": 1,
        "model": MODEL,
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 10}
    })
}

fn mcp_body(session: &str) -> Value {
    json!({
        "model": MODEL,
        "stream": false,
        "messages": [
            {"role": "user", "content": format!("session {session}")},
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "mcp__linear__issue", "arguments": "{}"}
                }]
            },
            {"role": "tool", "tool_call_id": "call_1", "content": "x".repeat(9000)}
        ],
        "tools": [
            {"type": "function", "function": {"name": "mcp__linear__issue", "description": "issue", "parameters": {"type": "object"}}},
            {"type": "function", "function": {"name": "mcp__github__search", "description": "search", "parameters": {"type": "object"}}},
            {"type": "function", "function": {"name": "bash", "description": "shell", "parameters": {"type": "object"}}}
        ]
    })
}

async fn request(
    gateway: &Gateway,
    method: &str,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = match body {
        Some(body) => builder.body(Body::from(body.to_string())).expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    };
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        gateway.router.clone().oneshot(request),
    )
    .await
    .expect("gateway answered")
    .expect("oneshot");
    let status = response.status();
    let response_headers = response.headers().clone();
    let bytes = tokio::time::timeout(Duration::from_secs(5), response.into_body().collect())
        .await
        .expect("body")
        .expect("frames")
        .to_bytes();
    (
        status,
        response_headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(gateway: &Gateway, path: &str) -> (StatusCode, Value) {
    let (status, _, body) = request(gateway, "GET", path, None, &[]).await;
    (status, body)
}

async fn wait_context_waste(
    gateway: &Gateway,
    hours: i64,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get(gateway, &format!("/api/usage/context-waste?hours={hours}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if ready(&body) || std::time::Instant::now() >= deadline {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .map(|pair| pair.trim().to_string())
        .filter(|pair| pair.starts_with("rrouter_session="))
}

async fn model_cost(gateway: &Gateway) {
    gateway
        .state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".to_string(),
            model: MODEL.to_string(),
            display: None,
            context: Some(200_000),
            max_output: None,
            caps: json!({}),
            cost: Some(json!({
                "input": 2.0,
                "output": 8.0,
                "cache_read": 0.5
            })),
            source: "custom".to_string(),
            updated_at: 0,
        })
        .await
        .expect("model row");
}

#[tokio::test]
async fn setting_round_trips_validates_and_mirrors_atomic() {
    let _settings = support::lock_settings().await;
    let gateway = Gateway::new();
    let (status, body) = get(&gateway, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["context_analytics"], true, "{body}");

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"context_analytics": false})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["context_analytics"], false);
    assert!(!rrouter_gateway::settings::context_analytics());

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"context_analytics": true})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["context_analytics"], true);
    assert!(rrouter_gateway::settings::context_analytics());

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"context_analytics": "yes"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("context_analytics must be true or false"),
        "{body}"
    );
    assert!(rrouter_gateway::settings::context_analytics());
}

#[tokio::test]
async fn mcp_requests_report_unused_groups_findings_and_capture_stays_off() {
    let _settings = support::lock_settings().await;
    let gateway = Gateway::new();
    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"capture_bodies": false, "context_analytics": true})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    model_cost(&gateway).await;
    let chaos = Chaos::repeating(Fault::json(200, chat_ok())).await;
    gateway.connect("openai", &chaos).await;
    assert!(!rrouter_gateway::settings::capture_bodies());

    for index in 0..5 {
        let session = format!("session-{index}");
        let (status, _, body) = request(
            &gateway,
            "POST",
            "/v1/chat/completions",
            Some(mcp_body(&session)),
            &[
                ("x-session-id", session.as_str()),
                ("user-agent", "codex_cli_rs/0.177.3"),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let usage = gateway.settled_usage(5).await;
    assert_eq!(usage.len(), 5, "five usage rows");
    for row in &usage {
        let request_id = row.request_id.expect("request id");
        assert!(
            gateway
                .state
                .store
                .capture_by_request(request_id)
                .await
                .expect("capture lookup")
                .is_none(),
            "body capture is off"
        );
    }

    let body = wait_context_waste(&gateway, 1, |body| {
        body["requests"].as_u64().unwrap_or(0) >= 5
    })
    .await;
    assert_eq!(body["hours"], 1);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["requests"], 5, "{body}");
    assert_eq!(body["sessions"], 5, "{body}");
    assert!(body["avg_tools_tokens"].as_u64().unwrap_or(0) > 0);
    assert!(body["tool_share_median"].as_f64().unwrap_or(0.0) > 0.0);
    assert_eq!(body["oversized_results"]["requests"], 5, "{body}");
    assert_eq!(body["oversized_results"]["tokens"], 11_250, "{body}");

    let groups = body["tool_groups"].as_array().expect("tool_groups");
    let linear = groups
        .iter()
        .find(|group| group["name"] == "linear")
        .expect("linear group");
    assert_eq!(linear["kind"], "mcp");
    assert_eq!(linear["requests"], 5);
    assert_eq!(linear["sessions"], 5);
    assert_eq!(linear["declared_tools"], 1);
    assert_eq!(linear["calls"], 5);
    assert_eq!(linear["called_sessions"], 5);
    assert_eq!(linear["unused"], false);
    let github = groups
        .iter()
        .find(|group| group["name"] == "github")
        .expect("github group");
    assert_eq!(github["kind"], "mcp");
    assert_eq!(github["unused"], true);
    assert_eq!(github["calls"], 0);
    assert_eq!(github["called_sessions"], 0);
    let builtin = groups
        .iter()
        .find(|group| group["name"] == "builtin")
        .expect("builtin group");
    assert_eq!(builtin["kind"], "builtin");
    assert_eq!(builtin["unused"], true);

    let unused_tokens: u64 = groups
        .iter()
        .filter(|group| group["unused"] == true)
        .map(|group| group["total_tokens"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(body["unused_group_tokens"], unused_tokens, "{body}");
    assert!(body["est_wasted_usd_cached"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(body["est_wasted_usd_uncached"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(
        body["est_wasted_usd_uncached"].as_f64().unwrap_or(0.0)
            > body["est_wasted_usd_cached"].as_f64().unwrap_or(0.0)
    );

    let findings = body["findings"].as_array().expect("findings");
    assert_eq!(findings[0]["kind"], "oversized_results", "{findings:?}");
    assert_eq!(findings[0]["severity"], "warn");
    assert_eq!(findings[0]["context_mode"], false);
    assert_eq!(findings[0]["requests"], 5);
    assert_eq!(findings[0]["tokens"], 11_250);
    assert!(findings.iter().any(|finding| {
        finding["kind"] == "unused_group"
            && finding["severity"] == "info"
            && (finding["group"] == "github" || finding["group"] == "builtin")
    }));

    let clients = body["by_client"].as_array().expect("by_client");
    let codex = clients
        .iter()
        .find(|client| client["client"] == "codex")
        .expect("codex client");
    assert_eq!(codex["requests"], 5);
    assert_eq!(codex["sessions"], 5);
    assert_eq!(codex["unused_group_tokens"], unused_tokens);
}

#[tokio::test]
async fn capture_on_keeps_capture_anatomy_and_analytics() {
    let _settings = support::lock_settings().await;
    let gateway = Gateway::new();
    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"capture_bodies": true, "context_analytics": true})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    model_cost(&gateway).await;
    let chaos = Chaos::repeating(Fault::json(200, chat_ok())).await;
    gateway.connect("openai", &chaos).await;

    let (status, _, body) = request(
        &gateway,
        "POST",
        "/v1/chat/completions",
        Some(mcp_body("cap-1")),
        &[
            ("x-session-id", "cap-1"),
            ("user-agent", "codex_cli_rs/0.177.3"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let usage = gateway.settled_usage(1).await;
    let request_id = usage[0].request_id.expect("request id");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let capture = loop {
        if let Some(capture) = gateway
            .state
            .store
            .capture_by_request(request_id)
            .await
            .expect("capture lookup")
        {
            break capture;
        }
        assert!(std::time::Instant::now() < deadline, "capture was written");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let anatomy: Value =
        serde_json::from_str(capture.request_anatomy.as_deref().expect("capture anatomy"))
            .expect("anatomy json");
    assert!(anatomy["tools"]["groups"]
        .as_array()
        .is_some_and(|groups| !groups.is_empty()));
    assert!(anatomy["oversized_results"]["count"].as_u64().unwrap_or(0) == 1);

    let body = wait_context_waste(&gateway, 1, |body| {
        body["requests"].as_u64().unwrap_or(0) >= 1
    })
    .await;
    assert_eq!(body["requests"], 1, "{body}");
    let rows = gateway
        .state
        .store
        .context_snapshot_rows(0, None, None, None)
        .await
        .expect("snapshots");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_key.len(), 16);
    assert!(rows[0].session_key.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(rows[0].session_key, "cap-1");

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"capture_bodies": false, "context_analytics": true})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn disabled_analytics_return_zero_shape_and_bad_team_is_403() {
    let _settings = support::lock_settings().await;
    let gateway = Gateway::new();
    let (status, headers, _) = request(
        &gateway,
        "POST",
        "/api/auth/setup",
        Some(json!({
            "setup_code": gateway.state.auth.code().unwrap_or_default(),
            "name": "Ada Lovelace",
            "email": "ada@example.com",
            "password": "correct horse battery"
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{status}");
    let owner = cookie_of(&headers).expect("owner cookie");
    let (status, _, team) = request(
        &gateway,
        "POST",
        "/api/teams",
        Some(json!({"name": "Core"})),
        &[("cookie", owner.as_str()), ("x-rrouter-csrf", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let team_id = team["data"]["id"].as_str().expect("team id").to_string();

    let (status, _, invite) = request(
        &gateway,
        "POST",
        "/api/users/invites",
        Some(json!({"email": "reader@example.com", "role": "member"})),
        &[("cookie", owner.as_str()), ("x-rrouter-csrf", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{invite}");
    let token = invite["token"].as_str().expect("invite token").to_string();
    let (status, headers, signed) = request(
        &gateway,
        "POST",
        "/api/auth/signup",
        Some(json!({
            "token": token,
            "name": "Reader",
            "password": "another long password"
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{signed}");
    let reader = cookie_of(&headers).expect("reader cookie");

    let (status, _, body) = request(
        &gateway,
        "GET",
        &format!("/api/usage/context-waste?team_id={team_id}"),
        None,
        &[("cookie", reader.as_str())],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "team_forbidden");

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"context_analytics": false})),
        &[("cookie", owner.as_str()), ("x-rrouter-csrf", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = get(&gateway, "/api/usage/context-waste?hours=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["hours"], 2);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["requests"], 0);
    assert_eq!(body["sessions"], 0);
    assert_eq!(body["avg_total_tokens"], 0);
    assert_eq!(body["avg_system_tokens"], 0);
    assert_eq!(body["avg_tools_tokens"], 0);
    assert_eq!(body["tool_share_median"], 0.0);
    assert_eq!(body["unused_group_tokens"], 0);
    assert_eq!(body["est_wasted_usd_cached"], 0.0);
    assert_eq!(body["est_wasted_usd_uncached"], 0.0);
    assert_eq!(
        body["oversized_results"],
        json!({"requests": 0, "tokens": 0})
    );
    assert_eq!(body["tool_groups"], json!([]));
    assert_eq!(body["by_client"], json!([]));
    assert_eq!(body["findings"], json!([]));

    let (status, body) = get(&gateway, "/api/usage/context-waste?hours=nope").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, _, body) = request(
        &gateway,
        "PUT",
        "/api/settings",
        Some(json!({"context_analytics": true})),
        &[("cookie", owner.as_str()), ("x-rrouter-csrf", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
