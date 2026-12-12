use std::time::Duration;

use crate::support::chaos::*;
use crate::support::gateway::*;
use serde_json::Value;

const LIMIT: Duration = Duration::from_secs(2);

struct Probe {
    gw: Gateway,
    chaos: Chaos,
    ex: Exchange,
}

async fn run(provider: &str, path: &str, body: Value, fault: Fault) -> Probe {
    run_within(provider, path, body, fault, LIMIT).await
}

async fn run_within(
    provider: &str,
    path: &str,
    body: Value,
    fault: Fault,
    limit: Duration,
) -> Probe {
    run_tuned(provider, path, body, fault, |_| {}, limit).await
}

async fn run_tuned(
    provider: &str,
    path: &str,
    body: Value,
    fault: Fault,
    tweak: impl FnOnce(&mut rrouter_gateway::config::Config),
    limit: Duration,
) -> Probe {
    let chaos = Chaos::repeating(fault).await;
    let gw = Gateway::with(tweak);
    gw.connect(provider, &chaos).await;
    let ex = gw.exchange(path, body, limit).await;
    Probe { gw, chaos, ex }
}

fn impatient(config: &mut rrouter_gateway::config::Config) {
    config.stream_first_byte_timeout_secs = 1;
    config.stream_idle_timeout_secs = 1;
}

fn chat(stream: bool) -> Value {
    openai_chat("gpt-4.1", stream)
}

#[tokio::test]
async fn a_healthy_stream_completes_cleanly() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::sse(frames::openai_complete("hi")),
    )
    .await;
    assert_eq!(p.ex.status, 200);
    assert!(p.ex.is_clean(), "{:?}", p.ex.body_error);
    assert!(p.ex.text().contains("[DONE]"), "{}", p.ex.text());
    assert_eq!(p.chaos.hits(), 1);
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
}

#[tokio::test]
async fn an_openai_error_frame_before_content_is_an_error() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::sse(vec![frames::openai_error()]),
    )
    .await;
    assert_ne!(p.ex.status, 200, "{}", p.ex.text());
    assert!(
        !p.ex.text().contains("\"finish_reason\":\"stop\""),
        "{}",
        p.ex.text()
    );
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn an_openai_error_frame_after_content_is_an_error() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::sse(vec![frames::openai_chunk("hi"), frames::openai_error()]),
    )
    .await;
    let body = p.ex.text();
    assert!(!body.contains("\"finish_reason\":\"stop\""), "{body}");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn an_anthropic_overloaded_error_before_content_fails_over() {
    let p = run(
        "claude",
        MESSAGES_PATH,
        anthropic_messages("claude-sonnet-4-5", true),
        Fault::sse(vec![frames::anthropic_overloaded()]),
    )
    .await;
    assert!(p.ex.status.is_server_error() || p.ex.status.is_client_error());
    assert!(
        !p.ex.text().contains("event: message_start"),
        "{}",
        p.ex.text()
    );
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn an_anthropic_overloaded_error_after_content_is_an_error() {
    let p = run(
        "claude",
        MESSAGES_PATH,
        anthropic_messages("claude-sonnet-4-5", true),
        Fault::sse(vec![
            frames::anthropic_start(),
            frames::anthropic_overloaded(),
        ]),
    )
    .await;
    let body = p.ex.text();
    assert!(!body.contains("event: message_start"), "{body}");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn a_responses_failure_is_reported_as_an_error() {
    let p = run(
        "openai",
        RESPONSES_PATH,
        responses("gpt-4.1", true),
        Fault::sse(vec![
            frames::responses_created(),
            frames::responses_failed(),
        ]),
    )
    .await;
    let body = p.ex.text();
    assert!(!body.contains("response.completed"), "{body}");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn a_stream_without_its_terminal_frame_is_not_a_clean_stop() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::sse(vec![frames::openai_chunk("hi")]),
    )
    .await;
    let body = p.ex.text();
    assert!(!body.contains("\"finish_reason\":\"stop\""), "{body}");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn a_reset_mid_stream_reaches_the_client_as_an_error() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::reset_after(vec![frames::openai_chunk("hi")]),
    )
    .await;
    assert!(p.ex.text().contains("transport failure"), "{}", p.ex.text());
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 502);
    assert!(rows[0]
        .error
        .as_deref()
        .is_some_and(|e| e.contains("transport")));
}

#[tokio::test]
async fn a_truncated_chunked_body_reaches_the_client_as_an_error() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::truncated(vec![frames::openai_chunk("hi")]),
    )
    .await;
    assert!(p.ex.text().contains("transport failure"), "{}", p.ex.text());
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].status, 200);
}

#[tokio::test]
async fn a_stall_before_headers_is_answered_within_the_first_byte_timeout() {
    let p = run_tuned(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::stall_before_headers(),
        impatient,
        Duration::from_millis(3500),
    )
    .await;
    assert!(!p.ex.timed_out, "the gateway never answered the client");
    assert!(p.ex.status.is_server_error(), "{}", p.ex.status);
}

#[tokio::test]
async fn a_stall_after_the_first_frame_closes_with_an_error() {
    let p = run_tuned(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::stall_after(vec![frames::openai_chunk("hi")]),
        impatient,
        Duration::from_millis(3500),
    )
    .await;
    assert!(!p.ex.timed_out, "the idle stream was never closed");
    let body = p.ex.text();
    assert!(!body.contains("\"finish_reason\":\"stop\""), "{body}");
}

#[tokio::test]
async fn a_single_huge_frame_is_capped() {
    let p = run_within(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::huge_frame(8 << 20, End::Complete),
        Duration::from_secs(2),
    )
    .await;
    assert!(!p.ex.timed_out, "the huge frame was never rejected");
    assert_ne!(p.ex.status, 200, "{}", p.ex.body_len);
}

#[tokio::test]
async fn an_oversized_non_stream_body_answers_with_a_bounded_error() {
    let p = run("openai", CHAT_PATH, chat(false), Fault::huge_body(8 << 20)).await;
    assert!(p.ex.status.is_client_error() || p.ex.status.is_server_error());
    assert!(
        p.ex.body_len < 64 << 10,
        "client body grew to {}",
        p.ex.body_len
    );
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].status, 200);
}

#[tokio::test]
async fn an_oversized_error_body_is_truncated() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(false),
        Fault::huge_error_body(500, 8 << 20),
    )
    .await;
    assert_eq!(p.ex.status, 500);
    assert!(
        p.ex.body_len < 8 << 10,
        "client body grew to {}",
        p.ex.body_len
    );
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 500);
}

#[tokio::test]
async fn an_html_200_on_a_stream_is_an_error() {
    let p = run("openai", CHAT_PATH, chat(true), Fault::html_ok()).await;
    assert_ne!(p.ex.status, 200, "the HTML page was served as a stream");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn an_html_200_on_a_non_stream_body_is_a_gateway_error() {
    let p = run("openai", CHAT_PATH, chat(false), Fault::html_ok()).await;
    assert_eq!(p.ex.status, 502);
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].status, 200);
}

#[tokio::test]
async fn a_json_body_on_a_stream_request_is_an_error() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::wrong_content_type("application/json", "{\"a\":1}"),
    )
    .await;
    let body = p.ex.text();
    assert!(!body.contains("\"finish_reason\":\"stop\""), "{body}");
    let rows = p.gw.settled_usage(1).await;
    assert_ne!(rows.first().map(|r| r.status), Some(200));
}

#[tokio::test]
async fn a_rate_limited_account_is_sent_exactly_one_request() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(false),
        Fault::retry_after_secs(429, 2),
    )
    .await;
    assert_eq!(p.ex.status, 429);
    assert_eq!(
        p.chaos.hits(),
        1,
        "429 must not be retried on the same account"
    );
    let rows = p.gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 429);
}

#[tokio::test]
async fn retry_after_seconds_reaches_the_client() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(false),
        Fault::retry_after_secs(429, 2),
    )
    .await;
    assert_eq!(p.ex.header("retry-after").as_deref(), Some("2"));
}

#[tokio::test]
async fn retry_after_http_date_reaches_the_client_as_seconds() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(false),
        Fault::retry_after_date(429, Duration::from_secs(60)),
    )
    .await;
    let value = p.ex.header("retry-after").unwrap_or_default();
    let secs = value.parse::<u64>().unwrap_or(0);
    assert!((50..=70).contains(&secs), "retry-after was {value:?}");
}

#[tokio::test]
async fn retry_after_beyond_a_day_is_capped() {
    let p = run(
        "openai",
        CHAT_PATH,
        chat(false),
        Fault::retry_after(429, "99999999999"),
    )
    .await;
    let value = p.ex.header("retry-after").unwrap_or_default();
    let secs = value.parse::<u64>().unwrap_or(u64::MAX);
    assert!(secs <= 86_400, "retry-after was {value:?}");
}

#[tokio::test]
async fn an_error_after_a_200_fails_over_to_the_next_account() {
    let chaos = Chaos::start(vec![
        Fault::sse(vec![frames::anthropic_overloaded()]),
        Fault::sse(frames::anthropic_complete("from backup")),
    ])
    .await;
    let gw = Gateway::new();
    let first = gw.connect_at("claude", &chaos, 0).await;
    let second = gw.connect_at("claude", &chaos, 10).await;
    assert_ne!(first, second);
    let ex = gw
        .exchange(
            MESSAGES_PATH,
            anthropic_messages("claude-sonnet-4-5", true),
            LIMIT,
        )
        .await;
    assert_eq!(ex.status, 200, "{}", ex.text());
    assert!(ex.text().contains("from backup"), "{}", ex.text());
    assert_eq!(chaos.hits(), 2, "the first account was not replaced");
}

#[tokio::test]
async fn a_client_timeout_cancels_the_upstream_connection() {
    let p = run_within(
        "openai",
        CHAT_PATH,
        chat(true),
        Fault::stall_after(vec![frames::openai_chunk("hi")]),
        Duration::from_millis(400),
    )
    .await;
    assert!(p.ex.timed_out);
    let chaos = p.chaos.clone();
    chaos
        .wait_until("the upstream socket to close", |c| c.open() == 0)
        .await;
    assert!(chaos.cancelled() >= 1, "the mock never saw the cancel");
}

#[tokio::test]
async fn a_503_answer_carries_a_retry_after() {
    let p = run("openai", CHAT_PATH, chat(false), Fault::status(503)).await;
    assert_eq!(p.ex.status, 503, "{}", p.ex.text());
    let value = p.ex.header("retry-after");
    assert_eq!(value.as_deref(), Some("1"), "retry-after was {value:?}");
}
