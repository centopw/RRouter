use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tokio::sync::{watch, Semaphore};

const ACCEPT_BACKOFF_START: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(1);

pub const DEFAULT_MAX_CONNECTIONS: usize = 4096;
pub const DEFAULT_HTTP1_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_HTTP2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30);
pub const DEFAULT_HTTP2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct EdgeOptions {
    pub header_timeout: Option<Duration>,
    pub shutdown_grace_secs: u64,
    pub max_connections: usize,
    pub http1_idle_timeout: Duration,
    pub http2_keep_alive_interval: Duration,
    pub http2_keep_alive_timeout: Duration,
}

impl EdgeOptions {
    pub fn new(header_timeout: Option<Duration>, shutdown_grace_secs: u64) -> Self {
        Self {
            header_timeout,
            shutdown_grace_secs,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            http1_idle_timeout: DEFAULT_HTTP1_IDLE_TIMEOUT,
            http2_keep_alive_interval: DEFAULT_HTTP2_KEEP_ALIVE_INTERVAL,
            http2_keep_alive_timeout: DEFAULT_HTTP2_KEEP_ALIVE_TIMEOUT,
        }
    }
}

struct AcceptBackoff {
    next: Duration,
}

impl AcceptBackoff {
    fn new() -> Self {
        Self {
            next: ACCEPT_BACKOFF_START,
        }
    }

    fn on_error(&mut self) -> Duration {
        let wait = self.next;
        self.next = (self.next * 2).min(ACCEPT_BACKOFF_MAX);
        wait
    }

    fn on_success(&mut self) {
        self.next = ACCEPT_BACKOFF_START;
    }
}

struct ActiveConnections {
    live: watch::Sender<usize>,
}

impl ActiveConnections {
    #[cfg(test)]
    fn new() -> Self {
        Self {
            live: watch::channel(0).0,
        }
    }

    #[cfg(test)]
    fn count(&self) -> usize {
        *self.live.borrow()
    }

    #[cfg(test)]
    async fn wait_idle(&self) {
        let mut live = self.live.subscribe();
        let _ = live.wait_for(|live| *live == 0).await;
    }
}

struct ActiveGuard {
    connections: Arc<ActiveConnections>,
}

impl ActiveGuard {
    fn new(connections: Arc<ActiveConnections>) -> Self {
        connections.live.send_modify(|live| *live += 1);
        Self { connections }
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.connections.live.send_modify(|live| *live -= 1);
    }
}

async fn wait_for_shutdown(stop: &mut watch::Receiver<bool>) {
    if *stop.borrow_and_update() {
        return;
    }
    while stop.changed().await.is_ok() {
        if *stop.borrow_and_update() {
            return;
        }
    }
}

pub async fn serve_connections(
    listener: tokio::net::TcpListener,
    router: Router,
    header_timeout: Option<Duration>,
    shutdown_grace_secs: u64,
    stop: watch::Receiver<bool>,
) -> Result<(), std::io::Error> {
    serve_connections_with_options(
        listener,
        router,
        EdgeOptions::new(header_timeout, shutdown_grace_secs),
        stop,
    )
    .await
}

pub async fn serve_connections_with_options(
    listener: tokio::net::TcpListener,
    router: Router,
    options: EdgeOptions,
    stop: watch::Receiver<bool>,
) -> Result<(), std::io::Error> {
    serve_connections_inner(listener, router, options, stop, None).await
}

async fn serve_connections_inner(
    listener: tokio::net::TcpListener,
    router: Router,
    options: EdgeOptions,
    mut stop: watch::Receiver<bool>,
    active_connections: Option<Arc<ActiveConnections>>,
) -> Result<(), std::io::Error> {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;
    use hyper_util::server::graceful::GracefulShutdown;

    let effective_h1_timeout = options
        .header_timeout
        .filter(|d| !d.is_zero())
        .unwrap_or(options.http1_idle_timeout);

    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(effective_h1_timeout);
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(Some(options.http2_keep_alive_interval))
        .keep_alive_timeout(options.http2_keep_alive_timeout);

    let graceful = GracefulShutdown::new();
    let conn_limit = Arc::new(Semaphore::new(options.max_connections.max(1)));
    let (force_abort_tx, force_abort_rx) = watch::channel(false);
    let mut backoff = AcceptBackoff::new();

    loop {
        if *stop.borrow_and_update() {
            break;
        }
        let permit = tokio::select! {
            biased;
            () = wait_for_shutdown(&mut stop) => break,
            permit = Arc::clone(&conn_limit).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut stop) => {
                drop(permit);
                break;
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, remote)) => {
                    backoff.on_success();
                    if let Err(e) = stream.set_nodelay(true) {
                        tracing::debug!(error = %e, "failed to set TCP_NODELAY on accepted socket");
                    }
                    let service = router
                        .clone()
                        .layer(axum::Extension(axum::extract::ConnectInfo(remote)));
                    let builder = builder.clone();
                    let watcher = graceful.watcher();
                    let mut conn_stop = stop.clone();
                    let mut abort_rx = force_abort_rx.clone();
                    let active_guard = active_connections
                        .as_ref()
                        .map(|connections| ActiveGuard::new(Arc::clone(connections)));
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _active = active_guard;
                        let mut peek_buf = [0u8; 1];
                        let initial_ready = tokio::select! {
                            biased;
                            () = wait_for_shutdown(&mut conn_stop) => false,
                            () = wait_for_shutdown(&mut abort_rx) => false,
                            res = tokio::time::timeout(effective_h1_timeout, stream.peek(&mut peek_buf)) => {
                                matches!(res, Ok(Ok(n)) if n > 0)
                            }
                        };
                        if !initial_ready {
                            return;
                        }
                        let conn = builder
                            .serve_connection_with_upgrades(
                                TokioIo::new(stream),
                                hyper_util::service::TowerToHyperService::new(service),
                            )
                            .into_owned();
                        let watched = watcher.watch(conn);
                        tokio::select! {
                            res = watched => {
                                if let Err(e) = res {
                                    tracing::debug!(error = %e, "connection closed");
                                }
                            }
                            () = wait_for_shutdown(&mut abort_rx) => {
                                tracing::debug!("connection aborted after shutdown grace expired");
                            }
                        }
                    });
                }
                Err(error) => {
                    drop(permit);
                    let wait = backoff.on_error();
                    tracing::warn!(
                        error = %error,
                        kind = ?error.kind(),
                        backoff_ms = wait.as_millis(),
                        "accept failed; backing off instead of spinning"
                    );
                    tokio::select! {
                        biased;
                        () = wait_for_shutdown(&mut stop) => break,
                        () = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }
    }

    drop(listener);
    if options.shutdown_grace_secs == 0 {
        graceful.shutdown().await;
    } else {
        let grace = Duration::from_secs(options.shutdown_grace_secs);
        if tokio::time::timeout(grace, graceful.shutdown())
            .await
            .is_err()
        {
            tracing::warn!(
                grace_secs = options.shutdown_grace_secs,
                "edge shutdown grace expired with connections still open"
            );
            let _ = force_abort_tx.send(true);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn backoff_doubles_from_five_ms_and_caps_at_one_second() {
        let mut backoff = AcceptBackoff::new();
        let waits: Vec<Duration> = (0..10).map(|_| backoff.on_error()).collect();
        assert_eq!(waits[0], ACCEPT_BACKOFF_START);
        assert_eq!(waits[1], Duration::from_millis(10));
        assert_eq!(waits[2], Duration::from_millis(20));
        assert_eq!(*waits.last().expect("waits"), ACCEPT_BACKOFF_MAX);
        assert!(waits.iter().all(|wait| *wait <= ACCEPT_BACKOFF_MAX));
    }

    #[test]
    fn a_successful_accept_resets_the_backoff() {
        let mut backoff = AcceptBackoff::new();
        for _ in 0..4 {
            backoff.on_error();
        }
        backoff.on_success();
        assert_eq!(backoff.on_error(), ACCEPT_BACKOFF_START);
    }

    #[tokio::test]
    async fn level_triggered_shutdown_fired_before_serve_exits_immediately() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let (stop_tx, stop_rx) = watch::channel(false);
        stop_tx.send(true).expect("send stop");

        tokio::time::timeout(
            Duration::from_secs(1),
            serve_connections(
                listener,
                Router::new(),
                Some(Duration::from_secs(5)),
                10,
                stop_rx,
            ),
        )
        .await
        .expect("a pre-signaled stop must end serving without waiting for a connection")
        .expect("serve");
    }

    #[tokio::test]
    async fn shutdown_grace_zero_waits_for_active_request_without_timeout() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let entered_handler = Arc::clone(&entered);
        let release_handler = Arc::clone(&release);
        let router = Router::new().route(
            "/slow",
            axum::routing::get(move || {
                let entered = Arc::clone(&entered_handler);
                let release = Arc::clone(&release_handler);
                async move {
                    entered.notify_one();
                    release.notified().await;
                    "ok"
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = watch::channel(false);

        let server = tokio::spawn(serve_connections(
            listener,
            router,
            Some(Duration::from_secs(5)),
            0,
            stop_rx,
        ));

        let client = reqwest::Client::new();
        let req = tokio::spawn(async move {
            client
                .get(format!("http://127.0.0.1:{port}/slow"))
                .send()
                .await
                .expect("send")
                .status()
        });

        entered.notified().await;
        stop_tx.send(true).expect("stop");
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(
            !server.is_finished(),
            "shutdown must keep draining the request that is still in flight"
        );

        release.notify_one();
        let status = req.await.expect("req join");
        assert_eq!(status, reqwest::StatusCode::OK);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("server exited")
            .expect("server join")
            .expect("server ok");
    }

    #[tokio::test]
    async fn idle_http1_and_http2_connections_close_promptly_on_shutdown() {
        let router = Router::new().route("/ping", axum::routing::get(|| async { "pong" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = watch::channel(false);

        let server = tokio::spawn(serve_connections(
            listener,
            router,
            Some(Duration::from_secs(30)),
            20,
            stop_rx,
        ));

        let mut h1 = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("h1 connect");
        h1.write_all(b"GET /ping HTTP/1.1\r\nhost: localhost\r\nconnection: keep-alive\r\n\r\n")
            .await
            .expect("h1 write");
        let mut buf = [0u8; 256];
        let n = h1.read(&mut buf).await.expect("h1 read");
        assert!(String::from_utf8_lossy(&buf[..n]).contains("pong"));

        let mut h2 = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("h2 connect");
        h2.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
            .await
            .expect("h2 preface");
        h2.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0])
            .await
            .expect("h2 settings");
        let mut h2_init = [0u8; 9];
        h2.read_exact(&mut h2_init)
            .await
            .expect("server settings header");
        assert_eq!(h2_init[3], 4, "expected HTTP/2 SETTINGS frame");
        let payload_len =
            ((h2_init[0] as usize) << 16) | ((h2_init[1] as usize) << 8) | (h2_init[2] as usize);
        if payload_len > 0 {
            let mut payload = vec![0u8; payload_len];
            h2.read_exact(&mut payload)
                .await
                .expect("server settings payload");
        }
        h2.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0])
            .await
            .expect("h2 settings ack");

        stop_tx.send(true).expect("stop");

        let mut saw_goaway = false;
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let mut hdr = [0u8; 9];
                match h2.read_exact(&mut hdr).await {
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(e) => panic!("h2 read header: {e}"),
                }
                let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
                let frame_type = hdr[3];
                let flags = hdr[4];
                let mut payload = vec![0u8; len];
                if len > 0 {
                    h2.read_exact(&mut payload).await.expect("h2 read payload");
                }
                if frame_type == 7 {
                    saw_goaway = true;
                } else if frame_type == 6 && (flags & 1) == 0 && payload.len() == 8 {
                    let mut ack = [0u8; 17];
                    ack[2] = 8;
                    ack[3] = 6;
                    ack[4] = 1;
                    ack[9..17].copy_from_slice(&payload);
                    let _ = h2.write_all(&ack).await;
                }
            }
        })
        .await
        .expect("h2 socket closed within 1s");
        assert!(saw_goaway, "expected HTTP/2 GOAWAY frame on shutdown");

        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .expect("idle connections must close within 1s of shutdown")
            .expect("server join")
            .expect("server ok");
        drop(h1);
    }

    #[tokio::test]
    async fn http1_idle_timeout_closes_idle_keep_alive_socket() {
        let router = Router::new().route("/ping", axum::routing::get(|| async { "pong" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = watch::channel(false);

        let mut options = EdgeOptions::new(None, 5);
        options.http1_idle_timeout = Duration::from_millis(200);
        let server = tokio::spawn(serve_connections_with_options(
            listener, router, options, stop_rx,
        ));

        let mut h1 = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("h1 connect");
        h1.write_all(b"GET /ping HTTP/1.1\r\nhost: localhost\r\nconnection: keep-alive\r\n\r\n")
            .await
            .expect("h1 write");
        let mut buf = [0u8; 256];
        let n = h1.read(&mut buf).await.expect("h1 read");
        assert!(String::from_utf8_lossy(&buf[..n]).contains("pong"));

        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            let mut eof = [0u8; 1];
            matches!(h1.read(&mut eof).await, Ok(0) | Err(_))
        })
        .await
        .expect("idle keep-alive socket must close after idle timeout");
        assert!(closed);

        let _ = stop_tx.send(true);
        let _ = server.await;
    }

    #[tokio::test]
    async fn churn_reaps_completed_connections_with_constant_active_count() {
        let router = Router::new().route("/ok", axum::routing::get(|| async { "ok" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = watch::channel(false);
        let active = Arc::new(ActiveConnections::new());

        let server = tokio::spawn(serve_connections_inner(
            listener,
            router,
            EdgeOptions::new(Some(Duration::from_secs(5)), 5),
            stop_rx,
            Some(Arc::clone(&active)),
        ));

        let mut max_seen = 0usize;
        for _ in 0..2000 {
            let mut stream = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            stream
                .write_all(b"GET /ok HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
                .await
                .expect("write");
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.expect("read");
            assert!(String::from_utf8_lossy(&resp).contains("200 OK"));
            max_seen = max_seen.max(active.count());
        }

        tokio::time::timeout(Duration::from_secs(2), active.wait_idle())
            .await
            .expect("active connections must return to zero");
        assert!(max_seen <= 8, "unexpected active spike: {max_seen}");

        let _ = stop_tx.send(true);
        server.await.expect("join").expect("ok");
    }

    #[derive(Clone, Copy, Default)]
    struct Gate {
        in_flight: usize,
        open: bool,
    }

    #[tokio::test]
    async fn concurrent_connection_cap_enforces_bound_without_spinning() {
        let (gate_tx, mut gate) = watch::channel(Gate::default());
        let peak_in_handler = Arc::new(AtomicUsize::new(0));
        let handler_gate = gate_tx.clone();
        let peak_cl = Arc::clone(&peak_in_handler);
        let router = Router::new().route(
            "/work",
            axum::routing::get(move || {
                let gate = handler_gate.clone();
                let peak = Arc::clone(&peak_cl);
                async move {
                    gate.send_modify(|gate| {
                        gate.in_flight += 1;
                    });
                    let current = gate.borrow().in_flight;
                    peak.fetch_max(current, Ordering::SeqCst);
                    let mut open = gate.subscribe();
                    let _ = open.wait_for(|gate| gate.open).await;
                    gate.send_modify(|gate| {
                        gate.in_flight -= 1;
                    });
                    "done"
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (stop_tx, stop_rx) = watch::channel(false);
        let active = Arc::new(ActiveConnections::new());

        let cap = 4usize;
        let mut options = EdgeOptions::new(Some(Duration::from_secs(5)), 5);
        options.max_connections = cap;
        let server = tokio::spawn(serve_connections_inner(
            listener,
            router,
            options,
            stop_rx,
            Some(Arc::clone(&active)),
        ));

        let mut tasks = Vec::new();
        for _ in 0..12 {
            tasks.push(tokio::spawn(async move {
                let mut stream = TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("connect");
                stream
                    .write_all(
                        b"GET /work HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n",
                    )
                    .await
                    .expect("write");
                let mut resp = Vec::new();
                stream.read_to_end(&mut resp).await.expect("read");
                assert!(String::from_utf8_lossy(&resp).contains("done"));
            }));
        }

        tokio::time::timeout(
            Duration::from_secs(5),
            gate.wait_for(|gate| gate.in_flight == cap),
        )
        .await
        .expect("the cap must allow cap requests to run at once")
        .expect("gate");
        gate_tx.send_modify(|gate| gate.open = true);

        for task in tasks {
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("request completed")
                .expect("request ok");
        }

        assert!(
            peak_in_handler.load(Ordering::SeqCst) <= cap,
            "peak concurrent handlers {} exceeded cap {}",
            peak_in_handler.load(Ordering::SeqCst),
            cap
        );
        assert!(peak_in_handler.load(Ordering::SeqCst) >= 2);

        let _ = stop_tx.send(true);
        server.await.expect("join").expect("ok");
        assert_eq!(active.count(), 0);
    }
}
