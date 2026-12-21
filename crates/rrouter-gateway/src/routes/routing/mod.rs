mod compression;
mod free_mode;

use std::sync::Arc;

use axum::routing::{get, patch, post};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new().route("/compression/stats", get(compression::stats))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/free-mode",
            get(free_mode::get)
                .patch(free_mode::patch)
                .delete(free_mode::remove),
        )
        .route("/free-mode/models", patch(free_mode::patch_model))
        .route("/free-mode/probe", post(free_mode::probe))
        .route("/free-mode/import", post(free_mode::import))
        .route("/free-mode/discover", post(free_mode::discover))
}
