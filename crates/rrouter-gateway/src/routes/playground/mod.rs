pub(crate) mod evals;
mod templates;

use std::sync::Arc;

use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/templates", get(templates::list))
        .route("/templates/{id}", get(templates::get))
        .route("/templates/{id}/versions", get(templates::versions))
        .route("/evals/suites", get(evals::list_suites))
        .route("/evals/suites/{id}", get(evals::get_suite))
        .route("/evals/runs", get(evals::list_runs))
        .route("/evals/runs/{id}", get(evals::get_run))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route("/templates", post(templates::create))
        .route(
            "/templates/{id}",
            put(templates::update).delete(templates::remove),
        )
        .route("/evals/suites", post(evals::create_suite))
        .route(
            "/evals/suites/{id}",
            patch(evals::update_suite).delete(evals::delete_suite),
        )
        .route("/evals/suites/{id}/cases", post(evals::create_case))
        .route(
            "/evals/suites/{id}/cases/{case_id}",
            axum::routing::delete(evals::delete_case),
        )
        .route("/evals/runs", post(evals::start_run))
}
