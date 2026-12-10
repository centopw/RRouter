use std::sync::Arc;
use std::time::Duration;

use axum::Router;

pub async fn serve_connections(
    listener: tokio::net::TcpListener,
    router: Router,
    header_timeout: Option<Duration>,
    stop: Arc<tokio::sync::Notify>,
) -> Result<(), std::io::Error> {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;

    let mut conns: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            accepted = listener.accept() => {
                let Ok((stream, remote)) = accepted else { continue };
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
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while conns.join_next().await.is_some() {}
    })
    .await;
    conns.abort_all();
    Ok(())
}
