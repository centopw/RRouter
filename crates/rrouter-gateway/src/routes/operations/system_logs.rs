use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::routes::{admin_error, body_json, ok_json};
use crate::state::AppState;

pub(super) async fn list(Query(query): Query<Vec<(String, String)>>) -> Response {
    let param = |key: &str| {
        query
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.parse::<u64>().ok())
    };
    let after = param("after").unwrap_or(0);
    let limit = param("limit")
        .unwrap_or(500)
        .clamp(1, crate::syslog::CAPACITY as u64) as usize;
    ok_json(json!({
        "enabled": crate::syslog::enabled(),
        "entries": crate::syslog::snapshot(after, limit),
        "capacity": crate::syslog::CAPACITY,
    }))
}

pub(super) async fn update(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let Some(enabled) = value.get("enabled").and_then(serde_json::Value::as_bool) else {
        return admin_error(&rrouter_core::Error::BadRequest(
            "enabled (boolean) is required".into(),
        ));
    };
    if let Err(e) = crate::settings::merge(&state, json!({ "system_logs": enabled })).await {
        return admin_error(&e);
    }
    if !enabled {
        crate::syslog::clear();
    }
    ok_json(json!({ "enabled": enabled }))
}

pub(super) async fn clear() -> Response {
    crate::syslog::clear();
    ok_json(json!({ "cleared": true }))
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    peer: crate::auth::Peer,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let Ok(id) = id.parse::<u64>() else {
        return admin_error(&rrouter_core::Error::BadRequest(format!(
            "system log id {id} is not a number"
        )));
    };
    if !crate::syslog::remove(id) {
        return admin_error(&rrouter_core::Error::NotFound(format!(
            "unknown system log entry {id}"
        )));
    }
    let actor = crate::routes::access::auth::actor(&state, &headers).await;
    let ip = crate::auth::client_ip(&headers, peer.0);
    crate::routes::access::auth::audit(
        &state,
        "log_deleted",
        Some(&actor),
        &ip,
        &format!("system log · entry {id}"),
    )
    .await;
    axum::http::StatusCode::NO_CONTENT.into_response()
}
