use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::{LayoutDocument, ModelPreset, PresetUpdateOutcome};
use serde_json::{json, Value};
use uuid::Uuid;

use super::auth::{actor, audit, current_user};
use super::{admin_error, body_json, ok_json};
use crate::state::AppState;

const PRUNE_ACTOR: &str = "system:preset-prune";

pub(crate) fn serves_without_connection(provider: &str) -> bool {
    rrouter_router::free_mode::supports_anonymous_free(provider)
}

pub(crate) async fn preset_universe(state: &AppState) -> Option<HashSet<(String, String)>> {
    let mut pairs = HashSet::new();
    for info in state.catalog.all() {
        pairs.insert((info.provider, info.id));
    }
    match state.store.list_models().await {
        Ok(rows) => {
            for row in rows {
                if row.source == crate::models_registry::SOURCE_CUSTOM {
                    pairs.insert((row.provider, row.model));
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading model rows for a preset sweep failed; keeping boards as stored");
            return None;
        }
    }
    match state.store.list_aliases().await {
        Ok(aliases) => {
            for alias in aliases {
                pairs.insert(("rrouter".to_string(), alias.alias));
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading aliases for a preset sweep failed; keeping boards as stored");
            return None;
        }
    }
    match state.store.list_combos().await {
        Ok(combos) => {
            for combo in combos {
                pairs.insert(("rrouter".to_string(), combo.name));
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading combos for a preset sweep failed; keeping boards as stored");
            return None;
        }
    }
    Some(pairs)
}

pub(crate) async fn sweep_preset_rows(state: &AppState, only: Option<&str>) {
    let presets = match state.store.list_model_presets().await {
        Ok(presets) => presets,
        Err(e) => {
            tracing::warn!(error = %e, "reading presets for a sweep failed; serving as stored");
            return;
        }
    };
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(e) => {
            tracing::warn!(error = %e, "reading connections for a sweep failed; serving as stored");
            return;
        }
    };
    let connected: HashSet<&str> = connections
        .iter()
        .map(|conn| conn.provider.as_str())
        .collect();
    let mut candidates: HashSet<String> = HashSet::new();
    for preset in &presets {
        for item in &preset.layout.items {
            let provider = item.provider.trim();
            if only.is_some_and(|want| want != provider) {
                continue;
            }
            if connected.contains(provider) || serves_without_connection(provider) {
                continue;
            }
            candidates.insert(provider.to_string());
        }
    }
    if candidates.is_empty() {
        return;
    }
    let Some(universe) = preset_universe(state).await else {
        return;
    };
    let mut entries: HashSet<(String, String)> = HashSet::new();
    for preset in &presets {
        for item in &preset.layout.items {
            let provider = item.provider.trim();
            if !candidates.contains(provider) {
                continue;
            }
            let pair = (provider.to_string(), item.id.trim().to_string());
            if !universe.contains(&pair) {
                entries.insert(pair);
            }
        }
    }
    let live_providers: HashSet<&str> = universe
        .iter()
        .map(|(provider, _)| provider.as_str())
        .collect();
    let gone: HashSet<String> = candidates
        .iter()
        .filter(|provider| !live_providers.contains(provider.as_str()))
        .cloned()
        .collect();
    if entries.is_empty() && gone.is_empty() {
        return;
    }
    match state
        .store
        .prune_preset_entries(&entries, &gone, PRUNE_ACTOR)
        .await
    {
        Ok(changed) if !changed.is_empty() => tracing::info!(
            entries = entries.len(),
            providers = gone.len(),
            presets = changed.len(),
            "pruned preset rows no provider can serve"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "pruning unserved preset rows failed"),
    }
}

fn preset_json(preset: &ModelPreset) -> Result<Value, Error> {
    let mut value = serde_json::to_value(preset)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("id".into(), json!(preset.id.to_string()));
    }
    Ok(value)
}

fn metadata_json(preset: &ModelPreset) -> Result<Value, Error> {
    let mut value = preset_json(preset)?;
    let entry_count = preset.layout.items.len();
    let visible_count = preset
        .layout
        .items
        .iter()
        .filter(|item| item.visible)
        .count();
    if let Some(object) = value.as_object_mut() {
        object.remove("layout");
        object.insert("entry_count".into(), json!(entry_count));
        object.insert("visible_count".into(), json!(visible_count));
    }
    Ok(value)
}

fn fail(status: StatusCode, code: &str, message: &str) -> Response {
    let kind = match status {
        StatusCode::NOT_FOUND => "not_found_error",
        StatusCode::CONFLICT => "conflict_error",
        StatusCode::FORBIDDEN => "permission_error",
        _ => "invalid_request_error",
    };
    (
        status,
        axum::Json(json!({ "error": { "message": message, "type": kind, "code": code } })),
    )
        .into_response()
}

fn conflict(current_revision: i64) -> Response {
    (
        StatusCode::CONFLICT,
        axum::Json(json!({"error": {
            "message": format!(
                "layout revision {current_revision} is current; re-read the preset and retry"
            ),
            "type": "conflict_error",
            "code": "preset_conflict",
            "current_revision": current_revision,
        }})),
    )
        .into_response()
}

fn id_or_404(raw: &str) -> Result<Uuid, Box<Response>> {
    Uuid::parse_str(raw).map_err(|_| {
        Box::new(fail(
            StatusCode::NOT_FOUND,
            "preset_not_found",
            &format!("model preset {raw}"),
        ))
    })
}

fn not_found(id: Uuid) -> Response {
    fail(
        StatusCode::NOT_FOUND,
        "preset_not_found",
        &format!("model preset {id}"),
    )
}

fn bad_request(message: &str) -> Response {
    fail(StatusCode::BAD_REQUEST, "invalid_request", message)
}

fn layout_field(value: &Value) -> Result<LayoutDocument, Box<Response>> {
    match value.get("layout") {
        None | Some(Value::Null) => Ok(LayoutDocument::default()),
        Some(layout) => {
            let document: LayoutDocument = serde_json::from_value(layout.clone()).map_err(|e| {
                Box::new(fail(
                    StatusCode::BAD_REQUEST,
                    "layout_invalid",
                    &format!("layout is not a valid layout document: {e}"),
                ))
            })?;
            if document.schema_version != rrouter_store::LAYOUT_SCHEMA_VERSION {
                return Err(Box::new(fail(
                    StatusCode::BAD_REQUEST,
                    "layout_invalid",
                    &format!(
                        "layout schema_version must be {}",
                        rrouter_store::LAYOUT_SCHEMA_VERSION
                    ),
                )));
            }
            Ok(document)
        }
    }
}

pub async fn list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = current_user(&state, &headers).await;
    sweep_preset_rows(&state, None).await;
    let presets = match state.store.list_model_presets().await {
        Ok(presets) => presets,
        Err(e) => return admin_error(&e),
    };
    let default_id = match state.store.default_model_preset().await {
        Ok(default) => default.map(|preset| preset.id),
        Err(e) => return admin_error(&e),
    };
    let active_id = match state
        .store
        .active_model_preset(user.as_ref().map(|user| user.id))
        .await
    {
        Ok(active) => Some(active.id),
        Err(Error::Store(_)) if default_id.is_none() => default_id,
        Err(e) => return admin_error(&e),
    };

    let mut data = Vec::with_capacity(presets.len());
    for preset in &presets {
        match metadata_json(preset) {
            Ok(value) => data.push(value),
            Err(e) => return admin_error(&e),
        }
    }
    ok_json(json!({
        "data": data,
        "active_id": active_id.map(|id| id.to_string()),
        "default_id": default_id.map(|id| id.to_string()),
    }))
}

pub async fn active(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = current_user(&state, &headers).await;
    sweep_preset_rows(&state, None).await;
    match state
        .store
        .active_model_preset(user.as_ref().map(|user| user.id))
        .await
    {
        Ok(preset) => match preset_json(&preset) {
            Ok(value) => ok_json(value),
            Err(e) => admin_error(&e),
        },
        Err(e) => admin_error(&e),
    }
}

pub async fn get(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    sweep_preset_rows(&state, None).await;
    match state.store.get_model_preset(id).await {
        Ok(Some(preset)) => match preset_json(&preset) {
            Ok(value) => ok_json(value),
            Err(e) => admin_error(&e),
        },
        Ok(None) => not_found(id),
        Err(e) => admin_error(&e),
    }
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(name) = super::models::str_field(&value, "name") else {
        return bad_request("name is required");
    };
    let description = super::models::str_field(&value, "description");
    let layout = match layout_field(&value) {
        Ok(layout) => layout,
        Err(response) => return *response,
    };
    let actor = actor(&state, &headers).await;
    match state
        .store
        .create_model_preset(&name, description.as_deref(), &layout, &actor)
        .await
    {
        Ok(created) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_created",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {} · name {}", created.id, created.name),
            )
            .await;
            match preset_json(&created) {
                Ok(value) => (StatusCode::CREATED, axum::Json(value)).into_response(),
                Err(e) => admin_error(&e),
            }
        }
        Err(e) => admin_error(&e),
    }
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let name = super::models::str_field(&value, "name");
    let description: Option<Option<String>> = match value.get("description") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(text)) => Some(Some(text.trim().to_string())),
        Some(_) => return bad_request("description must be a string or null"),
    };
    let actor = actor(&state, &headers).await;
    match state
        .store
        .update_model_preset_meta(
            id,
            name.as_deref(),
            description.as_ref().map(|text| text.as_deref()),
            &actor,
        )
        .await
    {
        Ok(Some(preset)) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_updated",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {id} · name {}", preset.name),
            )
            .await;
            match preset_json(&preset) {
                Ok(value) => ok_json(value),
                Err(e) => admin_error(&e),
            }
        }
        Ok(None) => not_found(id),
        Err(e) => admin_error(&e),
    }
}

pub async fn remove(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    match state.store.get_model_preset(id).await {
        Ok(Some(preset)) if preset.is_default => {
            return fail(
                StatusCode::CONFLICT,
                "preset_is_default",
                "the default model preset cannot be deleted; make another preset the \
                 default first",
            )
        }
        Ok(Some(_)) => {}
        Ok(None) => return not_found(id),
        Err(e) => return admin_error(&e),
    }
    let actor = actor(&state, &headers).await;
    match state.store.delete_model_preset(id, &actor).await {
        Ok(true) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_deleted",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {id}"),
            )
            .await;
            ok_json(json!({ "deleted": true, "id": id.to_string() }))
        }
        Ok(false) => not_found(id),
        Err(e) => admin_error(&e),
    }
}

pub async fn duplicate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(name) = super::models::str_field(&value, "name") else {
        return bad_request("name is required");
    };
    let actor = actor(&state, &headers).await;
    match state.store.duplicate_model_preset(id, &name, &actor).await {
        Ok(copy) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_created",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!(
                    "preset {} · duplicated from {id} · name {}",
                    copy.id, copy.name
                ),
            )
            .await;
            match preset_json(&copy) {
                Ok(value) => (StatusCode::CREATED, axum::Json(value)).into_response(),
                Err(e) => admin_error(&e),
            }
        }
        Err(Error::NotFound(_)) => not_found(id),
        Err(e) => admin_error(&e),
    }
}

pub async fn activate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let Some(user) = current_user(&state, &headers).await else {
        return match state.store.active_model_preset(None).await {
            Ok(preset) => ok_json(json!({
                "active_id": preset.id.to_string(),
                "persisted": false,
            })),
            Err(e) => admin_error(&e),
        };
    };
    if !crate::auth::csrf_ok(&headers) {
        return fail(
            StatusCode::FORBIDDEN,
            "csrf_required",
            "the x-rrouter-csrf header is required for this request",
        );
    }
    match state.store.get_model_preset(id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(id),
        Err(e) => return admin_error(&e),
    }
    match state.store.set_active_model_preset(user.id, id).await {
        Ok(()) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_activated",
                Some(&user.email),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {id} · account {}", user.email),
            )
            .await;
            ok_json(json!({ "active_id": id.to_string(), "persisted": true }))
        }
        Err(e) => admin_error(&e),
    }
}

pub async fn save_layout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(revision) = value.get("revision").and_then(Value::as_i64) else {
        return bad_request("revision is required");
    };
    let Some(layout) = value.get("layout") else {
        return bad_request("layout is required");
    };
    let layout = match layout_field(&json!({ "layout": layout })) {
        Ok(layout) => layout,
        Err(response) => return *response,
    };
    let actor = actor(&state, &headers).await;
    match state
        .store
        .update_model_preset_layout(id, revision, &layout, &actor)
        .await
    {
        Ok(PresetUpdateOutcome::Updated(preset)) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_layout_saved",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {id} · revision {}", preset.revision),
            )
            .await;
            match preset_json(&preset) {
                Ok(value) => ok_json(value),
                Err(e) => admin_error(&e),
            }
        }
        Ok(PresetUpdateOutcome::Conflict { current_revision }) => conflict(current_revision),
        Ok(PresetUpdateOutcome::NotFound) => not_found(id),
        Err(e) => admin_error(&e),
    }
}

pub async fn set_group_access(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(group_id): Path<String>,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let access = match group_access_field(&value) {
        Ok(access) => access,
        Err(response) => return *response,
    };
    let Some(preset) = state.store.default_model_preset().await.ok().flatten() else {
        return admin_error(&Error::NotFound("no default model preset".into()));
    };
    let mut layout = preset.layout.clone();
    let Some(group) = layout.groups.iter_mut().find(|group| group.id == group_id) else {
        return admin_error(&Error::NotFound(format!("model group {group_id}")));
    };
    group.access = access;
    let actor = actor(&state, &headers).await;
    match state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, &actor)
        .await
    {
        Ok(PresetUpdateOutcome::Updated(updated)) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "group_access_saved",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("group {group_id} · preset {}", updated.id),
            )
            .await;
            let group = updated
                .layout
                .groups
                .iter()
                .find(|group| group.id == group_id);
            ok_json(json!({
                "group_id": group_id,
                "access": group.and_then(|group| group.access.clone()),
            }))
        }
        Ok(PresetUpdateOutcome::Conflict { current_revision }) => conflict(current_revision),
        Ok(PresetUpdateOutcome::NotFound) => {
            admin_error(&Error::NotFound(format!("model group {group_id}")))
        }
        Err(e) => admin_error(&e),
    }
}

fn group_access_field(value: &Value) -> Result<Option<rrouter_store::GroupAccess>, Box<Response>> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(Box::new(bad_request("access body must be an object")));
    };
    if object.get("all").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let list = |key: &str| -> Result<Vec<Uuid>, Box<Response>> {
        let Some(raw) = object.get(key) else {
            return Ok(Vec::new());
        };
        let Some(items) = raw.as_array() else {
            return Err(Box::new(bad_request(&format!(
                "{key} must be an array of uuids"
            ))));
        };
        let mut ids = Vec::with_capacity(items.len());
        for item in items {
            let Some(id) = item.as_str().and_then(|id| Uuid::parse_str(id).ok()) else {
                return Err(Box::new(bad_request(&format!("{key} must contain uuids"))));
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    Ok(Some(rrouter_store::GroupAccess {
        teams: list("teams")?,
        keys: list("keys")?,
        users: list("users")?,
    }))
}

pub async fn set_default(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let id = match id_or_404(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let actor = actor(&state, &headers).await;
    match state.store.set_default_model_preset(id, &actor).await {
        Ok(preset) => {
            state.auth.cache.invalidate_config();
            audit(
                &state,
                "preset_default_set",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("preset {} · name {}", preset.id, preset.name),
            )
            .await;
            match preset_json(&preset) {
                Ok(value) => ok_json(value),
                Err(e) => admin_error(&e),
            }
        }
        Err(Error::NotFound(_)) => not_found(id),
        Err(e) => admin_error(&e),
    }
}
