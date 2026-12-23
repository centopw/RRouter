use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

const CONTENT_TYPE: &str = "text/plain; version=0.0.4";

pub(super) async fn scrape(State(state): State<Arc<AppState>>) -> Response {
    let connections = match state.store.list_connections(None).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "metrics: connection list unavailable");
            Vec::new()
        }
    };
    let breaker = state.dispatcher.breaker();
    let open: Vec<(String, bool)> = connections
        .iter()
        .map(|c| (c.id.to_string(), breaker.check(c.id).is_some()))
        .collect();
    let sample = state.resources.current().await;
    let database = state.resources.database(&state.store).await;
    let gauges = crate::metrics::ResourceGauges {
        cpu_cores: sample.and_then(|sample| sample.cpu.cores_used),
        memory_used_bytes: sample.and_then(|sample| sample.memory.used_bytes),
        memory_limit_bytes: sample.and_then(|sample| sample.memory.limit_bytes),
        network_received_bytes_total: sample.and_then(|sample| sample.network.received_bytes_total),
        network_sent_bytes_total: sample.and_then(|sample| sample.network.sent_bytes_total),
        database_bytes: database.and_then(|database| database.total_bytes),
    };
    let body = crate::metrics::render(env!("CARGO_PKG_VERSION"), &open, &gauges);
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    resp
}
