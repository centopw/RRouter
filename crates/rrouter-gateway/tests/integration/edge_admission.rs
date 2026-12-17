use std::sync::Arc;
use std::time::Duration;

use crate::support::chaos::*;
use crate::support::gateway::*;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use rrouter_gateway::config::Config;
use serde_json::{json, Value};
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
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(rrouter_gateway::edge::serve_connections(
        listener,
        rrouter_gateway::app(Arc::clone(&gw.state)),
        gw.state.header_read_timeout(),
        5,
        stop_rx,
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

    let _ = stop_tx.send(true);
}

fn sent(stream: &[u8], needle: &[u8]) -> bool {
    stream.windows(needle.len()).any(|window| window == needle)
}

#[tokio::test]
async fn a_chunked_stream_flushes_each_frame_before_writing_the_next() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;

    const FIRST: &[u8] = b"data: chunk-0\n\n";
    const SECOND: &[u8] = b"data: chunk-1\n\n";
    const DONE: &[u8] = b"data: [DONE]\n\n";
    const ATTEMPTS: usize = 3;

    for attempt in 0..ATTEMPTS {
        let released = Arc::new(tokio::sync::Notify::new());
        let router = axum::Router::new().route(
            "/stream",
            axum::routing::get({
                let released = Arc::clone(&released);
                move || {
                    let released = Arc::clone(&released);
                    async move {
                        let body =
                            Body::from_stream(futures_util::stream::unfold(0u8, move |step| {
                                let released = Arc::clone(&released);
                                async move {
                                    let frame = match step {
                                        0 => FIRST,
                                        2 => DONE,
                                        _ => SECOND,
                                    };
                                    if step == 1 {
                                        released.notified().await;
                                    }
                                    if step >= 3 {
                                        return None;
                                    }
                                    Some((
                                        Ok::<_, std::io::Error>(bytes::Bytes::from_static(frame)),
                                        step + 1,
                                    ))
                                }
                            }));
                        axum::response::Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(body)
                            .expect("response")
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        tokio::spawn(rrouter_gateway::edge::serve_connections(
            listener,
            router,
            Some(Duration::from_secs(5)),
            5,
            stop_rx,
        ));

        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        let req = b"GET /stream HTTP/1.1\r\nhost: localhost\r\nconnection: keep-alive\r\n\r\n";
        let mut buf = Vec::new();
        let mut scratch = [0u8; 4096];
        stream.write_all(req).await.expect("request");

        tokio::time::timeout(Duration::from_secs(5), async {
            while !sent(&buf, FIRST) {
                let n = stream.read(&mut scratch).await.expect("first chunk");
                assert!(n > 0, "attempt {attempt} closed before the first chunk");
                buf.extend_from_slice(&scratch[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("attempt {attempt} buffered the first chunk until the body was released")
        });
        assert!(
            !sent(&buf, SECOND),
            "attempt {attempt} had the second chunk before the first one was flushed"
        );

        released.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !sent(&buf, b"0\r\n\r\n") {
                let n = stream.read(&mut scratch).await.expect("rest of body");
                assert!(n > 0, "attempt {attempt} closed before the terminator");
                buf.extend_from_slice(&scratch[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("attempt {attempt} never finished the body"));
        assert!(
            sent(&buf, SECOND),
            "attempt {attempt} lost the second chunk"
        );
        assert!(sent(&buf, DONE), "attempt {attempt} lost the final chunk");

        let _ = stop_tx.send(true);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_drains_in_flight_requests_within_shutdown_grace_secs() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ChildGuard {
        child: Option<std::process::Child>,
        dir: std::path::PathBuf,
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    let arrived = Arc::new(AtomicUsize::new(0));
    let all_arrived = Arc::new(tokio::sync::Notify::new());
    let arrived_cl = Arc::clone(&arrived);
    let all_arrived_cl = Arc::clone(&all_arrived);

    let upstream_router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let arrived = Arc::clone(&arrived_cl);
            let all_arrived = Arc::clone(&all_arrived_cl);
            async move {
                if arrived.fetch_add(1, Ordering::SeqCst) + 1 >= 5 {
                    all_arrived.notify_waiters();
                }
                tokio::time::sleep(Duration::from_secs(6)).await;
                axum::Json(json!({
                    "id": "cmpl-drain",
                    "object": "chat.completion",
                    "model": "gpt-4.1",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "drained"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4}
                }))
            }
        }),
    );

    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let upstream_port = upstream_listener
        .local_addr()
        .expect("upstream addr")
        .port();
    let (up_stop_tx, up_stop_rx) = tokio::sync::watch::channel(false);
    let upstream_task = tokio::spawn(rrouter_gateway::edge::serve_connections(
        upstream_listener,
        upstream_router,
        Some(Duration::from_secs(10)),
        10,
        up_stop_rx,
    ));

    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
    let gw_port = probe.local_addr().expect("gw addr").port();
    drop(probe);

    let data_dir = std::env::temp_dir().join(format!("rrouter-sigterm-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&data_dir).expect("create temp dir");

    let child = std::process::Command::new(env!("CARGO_BIN_EXE_rrouter"))
        .env("RROUTER_HOST", "127.0.0.1")
        .env("RROUTER_PORT", gw_port.to_string())
        .env("RROUTER_DATA_DIR", &data_dir)
        .env("RROUTER_SHUTDOWN_GRACE_SECS", "10")
        .env("RROUTER_REQUIRE_API_KEY", "false")
        .env("RUST_LOG", "rrouter=warn")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn rrouter binary");
    let pid = child.id();
    let mut guard = ChildGuard {
        child: Some(child),
        dir: data_dir,
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("client");

    let health_url = format!("http://127.0.0.1:{gw_port}/health");
    let mut ready = false;
    for _ in 0..100 {
        if let Ok(resp) = client.get(&health_url).send().await {
            if resp.status() == reqwest::StatusCode::OK {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "rrouter binary did not become healthy");

    let conn_resp = client
        .post(format!("http://127.0.0.1:{gw_port}/api/connections"))
        .json(&json!({
            "provider": "openai",
            "auth_type": "api_key",
            "name": "drain-upstream",
            "priority": 10,
            "credentials": {
                "api_key": "test-key",
                "base_url_override": format!("http://127.0.0.1:{upstream_port}/v1/chat/completions")
            }
        }))
        .send()
        .await
        .expect("register connection");
    assert!(
        conn_resp.status().is_success(),
        "register connection failed: {}",
        conn_resp.status()
    );

    let mut inflight = Vec::new();
    for _ in 0..5 {
        let client = client.clone();
        let url = format!("http://127.0.0.1:{gw_port}/v1/chat/completions");
        inflight.push(tokio::spawn(async move {
            let resp = client
                .post(url)
                .json(&openai_chat(false))
                .send()
                .await
                .expect("chat request");
            resp.status()
        }));
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        while arrived.load(Ordering::SeqCst) < 5 {
            all_arrived.notified().await;
        }
    })
    .await
    .expect("all 5 requests reached upstream");

    let kill_status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("send SIGTERM");
    assert!(kill_status.success(), "kill -TERM failed");

    for (idx, handle) in inflight.into_iter().enumerate() {
        let status = tokio::time::timeout(Duration::from_secs(12), handle)
            .await
            .expect("in-flight request finished")
            .expect("join request");
        assert_eq!(
            status,
            reqwest::StatusCode::OK,
            "request {idx} failed during SIGTERM drain"
        );
    }

    let mut child = guard.child.take().expect("child");
    let exit_status = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "rrouter did not exit cleanly after draining"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    })
    .await
    .expect("wait child");
    assert!(exit_status.success(), "rrouter exited with {exit_status}");

    let _ = up_stop_tx.send(true);
    let _ = upstream_task.await;
}
