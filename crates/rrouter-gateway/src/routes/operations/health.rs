use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

pub(super) async fn health(State(state): State<Arc<AppState>>) -> Response {
    axum::Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": state.uptime_secs(),
    }))
    .into_response()
}

pub(super) async fn ready(State(state): State<Arc<AppState>>) -> Response {
    if let Err(e) = state.store.users_exist().await {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "ready": false, "error": e.to_string() })),
        )
            .into_response();
    }
    if let Some(redis) = state.redis() {
        if let Err(e) = redis.ping().await {
            if redis.failure_policy() == crate::config::RedisFailurePolicy::FailClosed {
                return (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(serde_json::json!({
                        "ready": false,
                        "redis": "unavailable",
                        "error": e,
                    })),
                )
                    .into_response();
            }
            return (
                axum::http::StatusCode::OK,
                axum::Json(serde_json::json!({
                    "ready": true,
                    "redis": "degraded",
                    "version": env!("CARGO_PKG_VERSION"),
                })),
            )
                .into_response();
        }
    }
    (
        axum::http::StatusCode::OK,
        axum::Json(serde_json::json!({ "ready": true, "version": env!("CARGO_PKG_VERSION") })),
    )
        .into_response()
}
