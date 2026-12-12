use std::time::Duration;

use crate::support::chaos::*;
use crate::support::gateway::*;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_store::ModelRow;
use serde_json::{json, Value};
use tower::ServiceExt;

const LIMIT: Duration = Duration::from_secs(5);

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

async fn post(gw: &Gateway, path: &str, body: &Value, headers: &[(&str, &str)]) -> Reply {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_string())).expect("request");
    let response = tokio::time::timeout(LIMIT, gw.router.clone().oneshot(request))
        .await
        .expect("gateway answered")
        .expect("oneshot");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = tokio::time::timeout(LIMIT, response.into_body().collect())
        .await
        .expect("body")
        .expect("frames")
        .to_bytes();
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn chat_body(model: &str, prompt: &str) -> Value {
    json!({
        "model": model,
        "stream": false,
        "messages": [{"role": "user", "content": prompt}]
    })
}

fn openai_ok() -> Value {
    json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    })
}

fn anthropic_ok() -> Value {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4-5",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 7, "output_tokens": 3}
    })
}

async fn model_row(gw: &Gateway, provider: &str, model: &str, context: u32) {
    gw.state
        .store
        .upsert_model(&ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: Some(context),
            max_output: None,
            caps: json!({}),
            cost: None,
            source: "test".to_string(),
            updated_at: 0,
        })
        .await
        .expect("model row");
}

#[tokio::test]
async fn a_prompt_over_the_largest_window_is_400_context_length_exceeded() {
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;
    model_row(&gw, "openai", "gpt-4.1", 1_000).await;

    let prompt = "x".repeat(8_000);
    let mut body = chat_body("gpt-4.1", &prompt);
    body["max_tokens"] = json!(500);
    let reply = post(&gw, CHAT_PATH, &body, &[]).await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_eq!(reply.body["error"]["type"], "invalid_request_error");
    assert_eq!(reply.body["error"]["code"], "context_length_exceeded");
    let message = reply.body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(message.contains("context_length_exceeded"), "{message}");
    assert!(message.contains("1000"), "{message}");
    assert!(message.contains("openai/gpt-4.1"), "{message}");
    assert_eq!(chaos.hits(), 0, "the upstream must not be asked");
}

#[tokio::test]
async fn a_prompt_that_fits_falls_through_to_the_requested_model() {
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;
    model_row(&gw, "openai", "gpt-4.1", 100_000).await;

    let reply = post(&gw, CHAT_PATH, &chat_body("gpt-4.1", "hello"), &[]).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(chaos.hits(), 1);
}

#[tokio::test]
async fn provider_sort_latency_puts_the_faster_account_first() {
    let slow = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let fast = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    let slow_id = gw.connect("openai", &slow).await;
    let fast_id = gw.connect("openai", &fast).await;
    gw.state
        .store
        .record_connection_latency(slow_id, 900)
        .await
        .expect("slow latency");
    gw.state
        .store
        .record_connection_latency(fast_id, 5)
        .await
        .expect("fast latency");

    let mut body = chat_body("gpt-4.1", "hello");
    body["provider"] = json!({"sort": "latency"});
    let reply = post(&gw, CHAT_PATH, &body, &[]).await;

    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(fast.hits(), 1, "the faster account must serve");
    assert_eq!(slow.hits(), 0, "the slower account must not be asked");
}

#[tokio::test]
async fn an_unknown_provider_preference_is_a_400() {
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;

    let mut body = chat_body("gpt-4.1", "hello");
    body["provider"] = json!({"sortt": "price"});
    let reply = post(&gw, CHAT_PATH, &body, &[]).await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert!(
        reply.body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("sortt"),
        "{:?}",
        reply.body
    );
    assert_eq!(chaos.hits(), 0);
}

#[tokio::test]
async fn a_translated_anthropic_request_carries_cache_breakpoints() {
    let chaos = Chaos::repeating(Fault::json(200, anthropic_ok())).await;
    let gw = Gateway::new();
    gw.connect("claude", &chaos).await;

    let filler = "cacheable prompt text ".repeat(300);
    let body = json!({
        "model": "claude-sonnet-4-5",
        "stream": false,
        "messages": [
            {"role": "user", "content": filler},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "and now?"}
        ]
    });
    let reply = post(&gw, CHAT_PATH, &body, &[]).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);

    let seen = chaos.requests();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/messages");
    let upstream = String::from_utf8_lossy(&seen[0].body).to_string();
    assert!(
        upstream.contains("cache_control"),
        "no cache breakpoint in {upstream}"
    );
}

#[tokio::test]
async fn attribution_headers_land_on_the_usage_row() {
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;

    let reply = post(
        &gw,
        CHAT_PATH,
        &chat_body("gpt-4.1", "hello"),
        &[
            ("x-rrouter-user", "alice@example.com"),
            ("x-rrouter-tag", "billing"),
        ],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);

    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].end_user.as_deref(), Some("alice@example.com"));
    assert_eq!(rows[0].tag.as_deref(), Some("billing"));
}

#[tokio::test]
async fn attribution_headers_with_controls_are_dropped() {
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;

    let long = "t".repeat(400);
    let reply = post(
        &gw,
        CHAT_PATH,
        &chat_body("gpt-4.1", "hello"),
        &[
            ("x-rrouter-user", "  alice  "),
            ("x-rrouter-tag", long.as_str()),
        ],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);

    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].end_user.as_deref(), Some("alice"));
    assert_eq!(rows[0].tag, None, "over-long tags are dropped");
}

#[tokio::test]
async fn a_429_reply_carries_the_upstream_retry_after_seconds() {
    let chaos = Chaos::repeating(Fault::retry_after_secs(429, 2)).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;

    let reply = post(&gw, CHAT_PATH, &chat_body("gpt-4.1", "hello"), &[]).await;
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{:?}",
        reply.body
    );
    assert_eq!(
        reply
            .headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("2")
    );
}
