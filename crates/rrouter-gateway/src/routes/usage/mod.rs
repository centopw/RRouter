mod records;
mod replay;

pub(crate) use records::{number_clamped, whole_number};

use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/usage", get(records::list))
        .route("/usage/export.csv", get(records::export_csv))
        .route("/usage/summary", get(records::summary))
        .route("/usage/series", get(records::series))
        .route("/usage/context-waste", get(records::context_waste))
        .route("/usage/{request_id}", get(records::detail))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/usage/{request_id}",
            axum::routing::delete(records::remove),
        )
        .route("/usage/{request_id}/capture", get(records::capture))
        .route("/usage/{request_id}/replay", post(replay::replay))
        .route("/usage/requests/{request_id}/replay", post(replay::replay))
}
