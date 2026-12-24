use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use rrouter_store::AuditCategory;
use serde_json::json;

use crate::routes::usage::{number_clamped, whole_number};
use crate::routes::{admin_error, ok_json, refuse_unknown_params};
use crate::state::AppState;

const FILTERS: &[&str] = &["kind", "category", "limit", "before"];

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, FILTERS, "GET /api/audit") {
        return admin_error(&e);
    }
    let param = |key: &str| -> Option<&str> {
        query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let kind = param("kind").filter(|kind| !kind.is_empty());
    let category = match param("category") {
        Some(raw) => match AuditCategory::parse(raw) {
            Ok(parsed) => parsed,
            Err(e) => return admin_error(&e),
        },
        None => None,
    };
    let limit = match number_clamped(&query, "limit", 1, 500) {
        Ok(Some(limit)) => limit as usize,
        Ok(None) => 100,
        Err(e) => return admin_error(&e),
    };
    let before = match whole_number(&query, "before") {
        Ok(value) => value,
        Err(e) => return admin_error(&e),
    };
    match state
        .store
        .audit_events(kind, category, limit, before)
        .await
    {
        Ok(events) => ok_json(json!({
            "data": events.iter().map(|event| json!({
                "id": event.id,
                "ts": event.ts,
                "kind": event.kind,
                "actor": event.actor,
                "ip": event.ip,
                "detail": event.detail,
            })).collect::<Vec<_>>(),
        })),
        Err(e) => admin_error(&e),
    }
}
