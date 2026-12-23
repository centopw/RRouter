use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::maintenance::{sweep_now as run_sweep, StartError};
use crate::routes::{admin_error, body_json, ok_json};
use crate::state::AppState;

pub(super) async fn get_settings(State(state): State<Arc<AppState>>) -> Response {
    match crate::settings::load(&state).await {
        Ok(mut value) => {
            crate::settings::redact_secrets(&mut value);
            ok_json(value)
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn put_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    body: Body,
) -> Response {
    let patch = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let keys = patched_keys(&patch);
    match crate::settings::merge(&state, patch).await {
        Ok(mut value) => {
            crate::settings::redact_secrets(&mut value);
            let actor = crate::routes::access::auth::actor(&state, &headers).await;
            crate::routes::access::auth::audit(
                &state,
                "settings_updated",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("settings · keys {keys}"),
            )
            .await;
            ok_json(value)
        }
        Err(e) => admin_error(&e),
    }
}

fn patched_keys(patch: &serde_json::Value) -> String {
    let Some(map) = patch.as_object() else {
        return "none".to_string();
    };
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys.is_empty() {
        "none".to_string()
    } else {
        keys.join(", ")
    }
}

pub(super) async fn retention_status(State(state): State<Arc<AppState>>) -> Response {
    match crate::maintenance::retention_status(&state).await {
        Ok(value) => ok_json(value),
        Err(e) => admin_error(&e),
    }
}

fn sweep_error(status: StatusCode, code: &'static str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({
            "error": crate::error::error_object_with(status.as_u16(), message, Some(code)),
        })),
    )
        .into_response()
}

pub(super) async fn sweep_now(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
) -> Response {
    let report =
        match run_sweep(&state).await {
            Ok(report) => report,
            Err(StartError::Busy) => {
                return sweep_error(
                    StatusCode::CONFLICT,
                    "retention_running",
                    "a retention run is already in progress; wait for it to finish, its result appears under Settings > Runtime",
                )
            }
            Err(StartError::NotLeader) => {
                return sweep_error(
                    StatusCode::CONFLICT,
                    "retention_running_elsewhere",
                    "another instance is running the cleanup, wait for it",
                )
            }
            Err(StartError::Stopping) => {
                return sweep_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "shutting_down",
                    "the gateway is shutting down, try again once it is back",
                )
            }
        };
    let actor = crate::routes::access::auth::actor(&state, &headers).await;
    crate::routes::access::auth::audit(
        &state,
        "retention_swept",
        Some(&actor),
        &crate::auth::client_ip(&headers, peer.0),
        &format!(
            "usage {} · attempts {} · captures {} · audit {} · logs {} · cache {} · sessions {} · errors {}",
            report.usage,
            report.attempts,
            report.captures,
            report.audit,
            report.system_logs,
            report.cache,
            report.sessions,
            report.errors.len()
        ),
    )
    .await;
    ok_json(report)
}
