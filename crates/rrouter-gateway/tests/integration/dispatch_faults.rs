use std::time::Duration;

use crate::support::chaos::{frames, Chaos, Fault};
use crate::support::gateway::{
    anthropic_messages, openai_chat, responses, Gateway, CHAT_PATH, MESSAGES_PATH, RESPONSES_PATH,
};
use axum::http::StatusCode;
use serde_json::json;

fn openai_completion(text: &str) -> Fault {
    Fault::json(
        200,
        json!({
            "id": "c1",
            "object": "chat.completion",
            "model": "gpt-4.1",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": text},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }),
    )
}

fn function_call_frame(name: &str, arguments: &str) -> Vec<u8> {
    let data = json!({
        "type": "response.output_item.added",
        "item_id": "fc_1",
        "output_index": 0,
        "item": {
            "type": "function_call",
            "id": "fc_1",
            "call_id": "call_1",
            "name": name,
            "arguments": arguments
        }
    });
    format!("event: response.output_item.added\ndata: {data}\n\n").into_bytes()
}

#[tokio::test]
async fn an_openai_error_frame_before_the_first_content_fails_over() {
    let chaos = Chaos::start(vec![
        Fault::sse(vec![frames::openai_error()]),
        Fault::sse(frames::openai_complete("second")),
    ])
    .await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;
    let ex = gw
        .exchange(
            CHAT_PATH,
            openai_chat("gpt-4.1", true),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(ex.status, StatusCode::OK);
    assert!(ex.is_clean(), "{}", ex.text());
    assert_eq!(chaos.hits(), 2, "the failed first frame must be retried");
    assert!(ex.text().contains("second"), "{}", ex.text());
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
}

#[tokio::test]
async fn a_failed_responses_event_before_the_first_content_fails_over() {
    let chaos = Chaos::start(vec![
        Fault::sse(vec![frames::responses_failed()]),
        Fault::sse(frames::responses_complete("second")),
    ])
    .await;
    let gw = Gateway::new();
    gw.connect("codex", &chaos).await;
    let ex = gw
        .exchange(
            RESPONSES_PATH,
            responses("codex/gpt-5", true),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(ex.status, StatusCode::OK);
    assert!(ex.is_clean(), "{}", ex.text());
    assert_eq!(
        chaos.hits(),
        2,
        "body={} usage={:?}",
        ex.text(),
        gw.usage_rows()
            .await
            .iter()
            .map(|r| (r.status, r.error.clone()))
            .collect::<Vec<_>>()
    );
    assert!(ex.text().contains("second"), "{}", ex.text());
}

#[tokio::test]
async fn a_stalled_stream_trips_the_idle_timeout_and_records_a_failure() {
    let chaos = Chaos::repeating(Fault::stall_after(vec![frames::openai_chunk("hi")])).await;
    let gw = Gateway::with(|config| {
        config.stream_idle_timeout_secs = 1;
        config.max_attempts = 1;
    });
    gw.connect("openai", &chaos).await;
    let started = std::time::Instant::now();
    let ex = gw
        .exchange(
            CHAT_PATH,
            openai_chat("gpt-4.1", true),
            Duration::from_secs(10),
        )
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "idle timeout did not fire"
    );
    let text = ex.text();
    assert!(
        text.contains("hi"),
        "the committed prefix must reach the client: {text}"
    );
    assert!(
        text.contains("no data") || text.contains("timeout"),
        "the client must see the idle failure: {text}"
    );
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].status, 200, "an idle timeout is not a success");
}

#[tokio::test]
async fn a_stall_before_headers_trips_the_first_byte_timeout() {
    let chaos = Chaos::repeating(Fault::stall_before_headers()).await;
    let gw = Gateway::with(|config| {
        config.stream_first_byte_timeout_secs = 1;
        config.request_timeout_secs = 30;
        config.max_attempts = 1;
    });
    gw.connect("openai", &chaos).await;
    let started = std::time::Instant::now();
    let _ = gw
        .exchange(
            CHAT_PATH,
            openai_chat("gpt-4.1", true),
            Duration::from_secs(20),
        )
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "first-byte timeout did not fire: {:?}",
        started.elapsed()
    );
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 504);
}

#[tokio::test]
async fn an_html_page_on_a_stream_fails_over() {
    let chaos = Chaos::start(vec![
        Fault::html_ok(),
        Fault::sse(frames::anthropic_complete("second")),
    ])
    .await;
    let gw = Gateway::new();
    gw.connect("anthropic", &chaos).await;
    let ex = gw
        .exchange(
            MESSAGES_PATH,
            anthropic_messages("claude-sonnet-4-5", true),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(ex.status, StatusCode::OK);
    assert!(ex.is_clean(), "{}", ex.text());
    assert_eq!(chaos.hits(), 2);
    assert!(ex.text().contains("second"), "{}", ex.text());
}

#[tokio::test]
async fn an_html_page_on_a_json_request_is_a_retryable_upstream_failure() {
    let chaos = Chaos::start(vec![Fault::html_ok(), openai_completion("second")]).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;
    let ex = gw
        .exchange(
            CHAT_PATH,
            openai_chat("gpt-4.1", false),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(ex.status, StatusCode::OK);
    assert_eq!(chaos.hits(), 2);
    assert!(ex.text().contains("second"), "{}", ex.text());
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
}

#[tokio::test]
async fn a_tool_call_without_arguments_reassembles_to_empty_input() {
    let chaos = Chaos::repeating(Fault::sse(vec![
        frames::responses_created(),
        function_call_frame("get_weather", ""),
        frames::responses_completed(),
    ]))
    .await;
    let gw = Gateway::with(|config| config.max_attempts = 1);
    gw.connect("codex", &chaos).await;
    let ex = gw
        .exchange(
            RESPONSES_PATH,
            responses("codex/gpt-5", false),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(ex.status, StatusCode::OK, "{}", ex.text());
    let body = ex.json();
    assert_eq!(
        body.pointer("/output/0/arguments")
            .and_then(|value| value.as_str()),
        Some("{}"),
        "{}",
        ex.text()
    );
}

#[tokio::test]
async fn an_oversized_success_body_fails_without_buffering_it_all() {
    let chaos = Chaos::repeating(Fault::huge_body(4 << 20)).await;
    let gw = Gateway::with(|config| {
        config.max_response_bytes = 1024;
        config.max_attempts = 1;
    });
    gw.connect("openai", &chaos).await;
    let started = std::time::Instant::now();
    let ex = gw
        .exchange(
            CHAT_PATH,
            openai_chat("gpt-4.1", false),
            Duration::from_secs(10),
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(ex.status, StatusCode::BAD_GATEWAY);
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 502);
    assert!(
        rows[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("exceeds"),
        "{:?}",
        rows[0].error
    );
}
