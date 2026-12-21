use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;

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

pub(super) async fn sweep_now(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
) -> Response {
    let report = crate::maintenance::retention_sweep(&state).await;
    let actor = crate::routes::access::auth::actor(&state, &headers).await;
    crate::routes::access::auth::audit(
        &state,
        "retention_swept",
        Some(&actor),
        &crate::auth::client_ip(&headers, peer.0),
        &format!(
            "usage {} · attempts {} · captures {} · audit {} · logs {} · cache {} · sessions {}",
            report.usage,
            report.attempts,
            report.captures,
            report.audit,
            report.system_logs,
            report.cache,
            report.sessions
        ),
    )
    .await;
    ok_json(serde_json::to_value(report).unwrap_or_else(|_| serde_json::json!({})))
}
