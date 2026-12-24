use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::response::Response;
use rrouter_core::Error;
use rrouter_store::{WebhookEndpoint, WebhookPatch};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::events::EventType;
use crate::routes::{
    admin_error, body_json, ok_json, refuse_create_fields, refuse_patch_fields, str_field,
};
use crate::state::AppState;

const RECENT_LIMIT: usize = 50;

const WEBHOOK_FIELDS: &[&str] = &["url", "event_types", "secret_env"];

const WEBHOOK_PATCH_FIELDS: &[&str] = &["url", "event_types", "secret_env", "enabled"];

const WEBHOOK_READ_ONLY_FIELDS: &[&str] = &[
    "id",
    "has_secret",
    "secret_configured",
    "ready",
    "created_at",
    "updated_at",
];

fn project(row: &WebhookEndpoint) -> Value {
    let secret_configured = row
        .secret_env
        .as_deref()
        .is_some_and(crate::webhooks::secret_configured);
    json!({
        "id": row.id.to_string(),
        "url": row.url,
        "event_types": row.event_types,
        "secret_env": row.secret_env,
        "has_secret": row.secret_env.is_some(),
        "secret_configured": secret_configured,
        "ready": secret_configured && row.enabled,
        "enabled": row.enabled,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

fn accepted_types() -> Vec<&'static str> {
    let mut names: Vec<&str> = EventType::ALL.iter().map(|kind| kind.as_str()).collect();
    names.push("*");
    names
}

fn parse_event_types(value: &Value) -> Result<Vec<String>, Error> {
    let Some(array) = value.get("event_types") else {
        return Err(Error::BadRequest(
            "event_types is required (an array of event names, or [\"*\"])".into(),
        ));
    };
    let Some(array) = array.as_array() else {
        return Err(Error::BadRequest("event_types must be an array".into()));
    };
    let mut out: Vec<String> = Vec::with_capacity(array.len());
    for item in array {
        let Some(name) = item.as_str() else {
            return Err(Error::BadRequest(
                "every event type must be a string".into(),
            ));
        };
        if name == "*" {
            if !out.iter().any(|seen| seen == "*") {
                out.push("*".to_string());
            }
            continue;
        }
        let Some(kind) = EventType::parse(name) else {
            return Err(Error::BadRequest(format!(
                "unknown event type {name:?}; accepted: {}",
                accepted_types().join(", ")
            )));
        };
        let wire = kind.as_str().to_string();
        if !out.iter().any(|seen| seen == &wire) {
            out.push(wire);
        }
    }
    Ok(out)
}

fn parse_id(raw: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(raw).map_err(|_| Error::NotFound(format!("webhook {raw}")))
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_webhooks().await {
        Ok(rows) => ok_json(json!({
            "webhooks": rows.iter().map(project).collect::<Vec<_>>(),
            "max": rrouter_store::MAX_WEBHOOKS,
            "event_types": accepted_types(),
            "event_types_csv": accepted_types().join(", "),
        })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn create(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_create_fields(&value, &[WEBHOOK_FIELDS], WEBHOOK_FIELDS, "webhook") {
        return admin_error(&e);
    }
    let Some(url) = str_field(&value, "url") else {
        return admin_error(&Error::BadRequest("url is required".into()));
    };
    let event_types = match parse_event_types(&value) {
        Ok(types) => types,
        Err(e) => return admin_error(&e),
    };
    let Some(secret_env) = str_field(&value, "secret_env") else {
        return admin_error(&Error::BadRequest(
            "secret_env is required: deliveries are always signed".into(),
        ));
    };
    match state
        .store
        .create_webhook(&url, event_types, Some(&secret_env), crate::now_unix())
        .await
    {
        Ok(row) => ok_json(json!({ "webhook": project(&row) })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let id = match parse_id(&id) {
        Ok(id) => id,
        Err(e) => return admin_error(&e),
    };
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_patch_fields(
        &value,
        &[WEBHOOK_PATCH_FIELDS, WEBHOOK_READ_ONLY_FIELDS],
        WEBHOOK_PATCH_FIELDS,
        "webhook",
    ) {
        return admin_error(&e);
    }
    let mut patch = WebhookPatch::default();
    if value.get("url").is_some() {
        match str_field(&value, "url") {
            Some(url) => patch.url = Some(url),
            None => return admin_error(&Error::BadRequest("url must be a string".into())),
        }
    }
    if value.get("event_types").is_some() {
        match parse_event_types(&value) {
            Ok(types) => patch.event_types = Some(types),
            Err(e) => return admin_error(&e),
        }
    }
    if value.get("secret_env").is_some() {
        match str_field(&value, "secret_env") {
            Some(name) => patch.secret_env = Some(Some(name)),
            None => {
                return admin_error(&Error::BadRequest(
                    "secret_env cannot be cleared: deliveries are always signed".into(),
                ))
            }
        }
    }
    if value.get("enabled").is_some() {
        match value.get("enabled").and_then(Value::as_bool) {
            Some(enabled) => patch.enabled = Some(enabled),
            None => return admin_error(&Error::BadRequest("enabled must be a boolean".into())),
        }
    }
    match state
        .store
        .update_webhook(id, &patch, crate::now_unix())
        .await
    {
        Ok(Some(row)) => ok_json(json!({ "webhook": project(&row) })),
        Ok(None) => admin_error(&Error::NotFound(format!("webhook {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let id = match parse_id(&id) {
        Ok(id) => id,
        Err(e) => return admin_error(&e),
    };
    match state.store.delete_webhook(id).await {
        Ok(true) => ok_json(json!({ "deleted": true, "id": id.to_string() })),
        Ok(false) => admin_error(&Error::NotFound(format!("webhook {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn status(State(state): State<Arc<AppState>>) -> Response {
    let counts = match state.store.outbox_status().await {
        Ok(counts) => counts,
        Err(e) => return admin_error(&e),
    };
    let recent = match state.store.recent_events(RECENT_LIMIT).await {
        Ok(rows) => rows,
        Err(e) => return admin_error(&e),
    };
    let recent: Vec<Value> = recent
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "type": row.event_type,
                "status": row.status,
                "attempts": row.attempts,
                "created_at": row.created_at,
                "next_attempt_at": row.next_attempt_at,
                "last_error": row.last_error,
                "delivered_at": row.delivered_at,
            })
        })
        .collect();
    ok_json(json!({
        "outbox": {
            "pending": counts.pending,
            "delivering": counts.delivering,
            "delivered": counts.delivered,
            "unmatched": counts.unmatched,
            "dead": counts.dead,
        },
        "recent": recent,
    }))
}
