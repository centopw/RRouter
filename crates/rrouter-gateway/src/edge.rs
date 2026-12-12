use std::sync::Arc;
use std::time::Duration;

use axum::Router;

const ACCEPT_BACKOFF_START: Duration = Duration::from_millis(5);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(1);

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

pub async fn serve_connections(
    listener: tokio::net::TcpListener,
    router: Router,
    header_timeout: Option<Duration>,
    stop: Arc<tokio::sync::Notify>,
) -> Result<(), std::io::Error> {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;

    let mut conns: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    let mut backoff = AcceptBackoff::new();
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, remote)) => {
                    backoff.on_success();
                    if let Err(e) = stream.set_nodelay(true) {
                        tracing::debug!(error = %e, "failed to set TCP_NODELAY on accepted socket");
                    }
                    let service = router
                        .clone()
                        .layer(axum::Extension(axum::extract::ConnectInfo(remote)));
                    conns.spawn(async move {
                        let mut builder = Builder::new(TokioExecutor::new());
                        builder.http1().timer(TokioTimer::new());
                        if let Some(timeout) = header_timeout {
                            builder.http1().header_read_timeout(timeout);
                        }
                        let conn = builder.serve_connection_with_upgrades(
                            TokioIo::new(stream),
                            hyper_util::service::TowerToHyperService::new(service),
                        );
                        if let Err(e) = conn.await {
                            tracing::debug!(error = %e, "connection closed");
                        }
                    });
                }
                Err(error) => {
                    let wait = backoff.on_error();
                    tracing::warn!(
                        error = %error,
                        kind = ?error.kind(),
                        backoff_ms = wait.as_millis(),
                        "accept failed; backing off instead of spinning"
                    );
                    tokio::select! {
                        _ = stop.notified() => break,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while conns.join_next().await.is_some() {}
    })
    .await;
    conns.abort_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
