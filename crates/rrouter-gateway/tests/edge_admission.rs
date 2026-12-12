mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use rrouter_gateway::config::Config;
use serde_json::{json, Value};
use support::chaos::*;
use support::gateway::*;
use tower::ServiceExt;

const LIMIT: Duration = Duration::from_secs(10);

fn openai_chat(stream: bool) -> Value {
    json!({"model": "gpt-4.1", "stream": stream, "messages": [{"role": "user", "content": "hi"}]})
}

async fn authenticated_gateway(tweak: impl FnOnce(&mut Config)) -> (Gateway, String) {
    let config = config_with(|config| {
        config.require_api_key = true;
        tweak(config);
    });
    let gw = Gateway::from_config(config);
    let key = gw
        .state
        .store
        .create_api_key(Some("edge"))
        .await
        .expect("api key")
        .0;
    (gw, key)
}

async fn send(gw: &Gateway, path: &str, body: Value, headers: &[(&str, &str)]) -> Exchange {
    let started = std::time::Instant::now();
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body.to_string())).expect("request");
    let response = match tokio::time::timeout(LIMIT, gw.router.clone().oneshot(request)).await {
        Ok(response) => response.expect("oneshot"),
        Err(_) => {
            return Exchange {
                status: StatusCode::REQUEST_TIMEOUT,
                headers: HeaderMap::new(),
                body: Vec::new(),
                body_len: 0,
                body_error: None,
                timed_out: true,
                first_byte: None,
                elapsed: started.elapsed(),
            }
        }
    };
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("body")
        .to_bytes();
    Exchange {
        status,
        headers,
        body: bytes.to_vec(),
        body_len: bytes.len(),
        body_error: None,
        timed_out: false,
        first_byte: None,
        elapsed: started.elapsed(),
    }
}

#[tokio::test]
async fn an_unauthenticated_request_never_reaches_the_provider() {
    let chaos = Chaos::repeating(Fault::sse(frames::openai_complete("hi"))).await;
    let (gw, _) = authenticated_gateway(|_| {}).await;
    gw.connect("openai", &chaos).await;

    let ex = send(&gw, CHAT_PATH, openai_chat(false), &[]).await;

    assert_eq!(ex.status, StatusCode::UNAUTHORIZED, "{}", ex.text());
    assert_eq!(
        chaos.hits(),
        0,
        "an unauthenticated body must not be proxied"
    );
}

#[tokio::test]
async fn an_authenticated_request_still_proxies() {
    let chaos = Chaos::repeating(Fault::json(
        200,
        json!({"id": "c1", "model": "gpt-4.1", "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 4, "completion_tokens": 2}}),
    ))
    .await;
    let (gw, key) = authenticated_gateway(|_| {}).await;
    gw.connect("openai", &chaos).await;
    let auth = format!("Bearer {key}");

    let ex = send(
        &gw,
        CHAT_PATH,
        openai_chat(false),
        &[("authorization", auth.as_str())],
    )
    .await;

    assert_eq!(ex.status, StatusCode::OK, "{}", ex.text());
    assert_eq!(gw.settled_usage(1).await[0].status, 200);
}

#[tokio::test]
async fn a_client_disconnect_on_a_non_streaming_request_writes_a_client_closed_row() {
    let chaos = Chaos::repeating(Fault::delayed(
        Duration::from_millis(600),
        Fault::json(
            200,
            json!({"id": "c1", "model": "gpt-4.1", "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 4, "completion_tokens": 2}}),
        ),
    ))
    .await;
    let (gw, key) = authenticated_gateway(|_| {}).await;
    gw.connect("openai", &chaos).await;
    let auth = format!("Bearer {key}");
    let router = gw.router.clone();

    let client = tokio::spawn(async move {
        let request = Request::builder()
            .method("POST")
            .uri(CHAT_PATH)
            .header("content-type", "application/json")
            .header("authorization", auth)
            .body(Body::from(openai_chat(false).to_string()))
            .expect("request");
        router.oneshot(request).await
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    client.abort();
    let _ = client.await;

    tokio::time::sleep(Duration::from_millis(700)).await;
    let rows = gw.settled_usage(1).await;
    assert_eq!(
        rows.len(),
        1,
        "a disconnect must still account for the request"
    );
    assert_eq!(rows[0].status, 499, "{:?}", rows[0].error);
}

#[tokio::test]
async fn a_client_disconnect_mid_stream_records_499_and_tokens() {
    let chaos = Chaos::repeating(
        Fault::stream(
            vec![
                frames::openai_chunk("hello world"),
                frames::openai_chunk("tail"),
            ],
            End::Complete,
        )
        .paced(Duration::from_millis(800)),
    )
    .await;
    let (gw, key) = authenticated_gateway(|_| {}).await;
    gw.connect("openai", &chaos).await;
    let auth = format!("Bearer {key}");

    let request = Request::builder()
        .method("POST")
        .uri(CHAT_PATH)
        .header("content-type", "application/json")
        .header("authorization", auth)
        .body(Body::from(openai_chat(true).to_string()))
        .expect("request");
    let response = gw.router.clone().oneshot(request).await.expect("oneshot");
    let mut body = response.into_body();
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        http_body_util::BodyExt::frame(&mut body),
    )
    .await;
    drop(body);

    let rows = gw.settled_usage(1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 499, "{:?}", rows[0].error);
    assert!(
        rows[0].output_tokens > 0,
        "estimated tokens must be recorded"
    );
}

#[tokio::test]
async fn a_config_reload_that_shortens_the_request_timeout_updates_the_retry_budget() {
    let (gw, _) = authenticated_gateway(|config| config.request_timeout_secs = 30).await;
    let before = gw.state.dispatcher.retry_policy().budget.expect("budget");
    assert_eq!(before, Duration::from_secs(30));

    let mut candidate = (*gw.state.config.load()).clone();
    candidate.request_timeout_secs = 3;
    gw.state.apply_reload(&candidate);

    let after = gw.state.dispatcher.retry_policy().budget.expect("budget");
    assert_eq!(
        after,
        Duration::from_secs(3),
        "the retry budget follows request_timeout_secs"
    );
}

#[tokio::test]
async fn an_unset_max_concurrency_resolves_to_a_finite_default() {
    let config = Config::resolve(
        &|name: &str| match name {
            "RROUTER_DATA_DIR" => Some("/tmp/edge-default".into()),
            _ => None,
        },
        None,
    )
    .expect("config")
    .config;
    assert!(
        config.max_concurrency > 0,
        "an unset max_concurrency must still bound concurrency"
    );
}

#[tokio::test]
async fn a_queued_usage_row_survives_a_bounded_drain() {
    let (gw, key) = authenticated_gateway(|_| {}).await;
    let key_id = gw
        .state
        .store
        .verify_api_key(&key)
        .await
        .expect("verify")
        .expect("key")
        .id;
    let request_id = uuid::Uuid::new_v4();
    let record = rrouter_store::UsageRecord {
        id: None,
        ts: rrouter_gateway::now_unix(),
        request_id: Some(request_id),
        trace_id: None,
        provider: "openai".into(),
        model: "gpt-4.1".into(),
        connection_id: None,
        endpoint: Some("/v1/chat/completions".into()),
        key_id: Some(key_id),
        cost_micros: 0,
        input_tokens: 1,
        output_tokens: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 1,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 499,
        streamed: false,
        error: None,
        requested_model: None,
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
        end_user: None,
        tag: None,
    };
    assert!(gw.state.store.try_queue_usage(&record));
    assert!(gw.state.drain_usage(Duration::from_secs(2)).await);
    let rows = gw.settled_usage(1).await;
    assert_eq!(rows[0].request_id, Some(request_id));
}

#[tokio::test]
async fn an_oversized_success_body_is_refused() {
    let chaos = Chaos::repeating(Fault::huge_body(48 * 1024 * 1024)).await;
    let gw = Gateway::new();
    gw.connect("openai", &chaos).await;

    let ex = gw
        .exchange(CHAT_PATH, openai_chat(false), Duration::from_secs(30))
        .await;

    assert!(ex.status.is_server_error(), "{}", ex.status);
    assert!(ex.body_len < 1024 * 1024, "the body was not buffered");
}

#[tokio::test]
async fn a_body_that_never_arrives_is_cut_by_the_body_deadline() {
    let gw = Gateway::with(|config| config.request_timeout_secs = 1);
    use futures_util::StreamExt as _;
    let body = futures_util::stream::once(async {
        Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"{"))
    })
    .chain(futures_util::stream::pending());
    let request = Request::builder()
        .method("POST")
        .uri(CHAT_PATH)
        .header("content-type", "application/json")
        .header("content-length", "4096")
        .body(Body::from_stream(body))
        .expect("request");

    let started = std::time::Instant::now();
    let response =
        tokio::time::timeout(Duration::from_secs(10), gw.router.clone().oneshot(request))
            .await
            .expect("the read must be bounded")
            .expect("oneshot");

    assert_eq!(
        response.status(),
        StatusCode::GATEWAY_TIMEOUT,
        "a stalled body is a timeout, not a parse error"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_stalled_request_head_is_cut_at_the_connection() {
    use tokio::io::AsyncWriteExt as _;
    use tokio::net::TcpStream;

    let gw = Gateway::with(|config| config.request_timeout_secs = 1);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let stop = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(rrouter_gateway::edge::serve_connections(
        listener,
        rrouter_gateway::app(Arc::clone(&gw.state)),
        gw.state.header_read_timeout(),
        Arc::clone(&stop),
    ));

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream
        .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nhost: localhost\r\n")
        .await
        .expect("partial head");

    let closed = tokio::time::timeout(Duration::from_secs(20), async {
        let mut buf = [0u8; 1];
        let read = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
        read.unwrap_or(0) == 0
    })
    .await
    .expect("the head must be timed out, not held open");
    assert!(closed, "the server closed the stalled connection");

    stop.notify_waiters();
}

#[tokio::test]
async fn a_chunked_stream_flushes_without_nagle_delay() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;

    let router = axum::Router::new().route(
        "/stream",
        axum::routing::get(|| async {
            let body = Body::from_stream(futures_util::stream::unfold(0u8, |step| async move {
                if step >= 8 {
                    return None;
                }
                tokio::task::yield_now().await;
                let frame = if step == 7 {
                    bytes::Bytes::from_static(b"data: [DONE]\n\n")
                } else {
                    bytes::Bytes::from(format!("data: chunk-{step}\n\n"))
                };
                Some((Ok::<_, std::io::Error>(frame), step + 1))
            }));
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(body)
                .expect("response")
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let stop = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(rrouter_gateway::edge::serve_connections(
        listener,
        router,
        Some(Duration::from_secs(5)),
        Arc::clone(&stop),
    ));

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");

    for attempt in 0..3 {
        let req = b"GET /stream HTTP/1.1\r\nhost: localhost\r\nconnection: keep-alive\r\n\r\n";
        let started = std::time::Instant::now();
        stream.write_all(req).await.expect("request");

        let mut buf = Vec::new();
        let mut scratch = [0u8; 4096];
        loop {
            let n = stream.read(&mut scratch).await.expect("response");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&scratch[..n]);
            if buf.windows(5).any(|w| w == b"0\r\n\r\n") {
                break;
            }
        }
        let elapsed = started.elapsed();
        let text = String::from_utf8(buf).expect("utf8");
        assert!(text.contains("data: chunk-0\n\n"), "{text}");
        assert!(text.contains("data: [DONE]\n\n"), "{text}");
        assert!(
            elapsed < Duration::from_millis(20),
            "attempt {attempt} stalled for {elapsed:?}; TCP_NODELAY may be disabled"
        );
    }

    stop.notify_waiters();
}
