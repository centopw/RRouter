mod batches;
mod files;
pub(crate) mod native;
pub(crate) mod ollama;
mod rerank;
mod search;

use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

pub(crate) fn public() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/models/search", get(search::models))
        .route("/v1/rerank", post(rerank::rerank))
        .route("/v1/search", post(search::search))
        .route("/v1/files", post(files::upload).get(files::list))
        .route("/v1/files/{id}", get(files::get))
        .route("/v1/files/{id}/content", get(files::content))
        .route("/v1/batches", post(batches::create).get(batches::list))
        .route("/v1/batches/{id}", get(batches::get))
        .route("/v1/batches/{id}/cancel", post(batches::cancel))
}
