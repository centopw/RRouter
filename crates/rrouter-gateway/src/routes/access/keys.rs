use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use rrouter_core::Error;
use rrouter_store::{
    window_start, ApiKey, ApiKeyPatch, BudgetWindow, KeyKind, KeyModel, KeyScope, MAX_API_KEY_NAME,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::routes::{
    admin_error, body_json, ok_json, refuse_unknown_params, str_field, unknown_field,
};
use crate::state::AppState;

const LIST_FILTERS: &[&str] = &["team_id"];

fn row(
    key: &ApiKey,
    spent: u64,
    spent_micros: u64,
    models: &[KeyModel],
    team_id: Option<Uuid>,
) -> Value {
    json!({
        "id": key.id.to_string(),
        "name": key.name,
        "created_at": key.created_at,
        "is_active": key.is_active,
        "scope": key.scope.as_str(),
        "rpm": key.rpm,
        "tpm": key.tpm,
        "budget_tokens": key.budget_tokens,
        "budget_window": key.budget_window.as_str(),
        "spent_tokens": spent,
        "budget_micros": key.budget_micros,
        "spent_micros": spent_micros,
        "allowed_models": key.allowed_models,
        "expires_at": key.expires_at,
        "guardrails": key.guardrails,
        "team_id": team_id.map(|team| team.to_string()),
        "owner_user_id": key.owner_user_id.map(|user| user.to_string()),
        "kind": key.kind.as_str(),
        "last_used_at": key.last_used_at,
        "default_group": key.default_group,
        "models": models_value(models),
    })
}

fn models_value(models: &[KeyModel]) -> Value {
    Value::Array(
        models
            .iter()
            .map(|m| json!({ "from": m.from, "to": m.to }))
            .collect(),
    )
}

async fn view(state: &AppState, key: &ApiKey) -> Value {
    let team_id = state.store.key_team(key.id).await.ok().flatten();
    let since = window_start(key.budget_window, crate::now_unix());
    let spent = state.store.api_key_spend(key.id, since).await.unwrap_or(0);
    let spent_micros = state
        .store
        .api_key_cost_spend(key.id, since)
        .await
        .unwrap_or(0);
    let models = state.store.key_models(key.id).await.unwrap_or_default();
    row(key, spent, spent_micros, &models, team_id)
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, LIST_FILTERS, "GET /api/keys") {
        return admin_error(&e);
    }
    let team = query
        .iter()
        .find(|(key, _)| key == "team_id")
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty());
    let keys = match team {
        None => state.store.list_api_keys().await,
        Some(raw) => match uuid::Uuid::parse_str(raw) {
            Ok(team) => state.store.list_api_keys_in_team(team).await,
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let keys = match keys {
        Ok(keys) => keys,
        Err(e) => return admin_error(&e),
    };
    match project(&state, &keys).await {
        Ok(data) => ok_json(json!({ "data": data })),
        Err(e) => admin_error(&e),
    }
}

async fn project(state: &AppState, keys: &[ApiKey]) -> Result<Vec<Value>, Error> {
    let now = crate::now_unix();
    let mut spend: HashMap<Option<i64>, HashMap<Uuid, u64>> = HashMap::new();
    let mut cost: HashMap<Option<i64>, HashMap<Uuid, u64>> = HashMap::new();
    for key in keys {
        let since = window_start(key.budget_window, now);
        if spend.contains_key(&since) {
            continue;
        }
        spend.insert(since, state.store.api_key_spend_all(since).await?);
        cost.insert(since, state.store.api_key_cost_spend_all(since).await?);
    }
    let models = state.store.key_models_all().await?;
    let teams = state.store.key_teams().await?;
    Ok(keys
        .iter()
        .map(|k| {
            let since = window_start(k.budget_window, now);
            row(
                k,
                spend
                    .get(&since)
                    .and_then(|m| m.get(&k.id))
                    .copied()
                    .unwrap_or(0),
                cost.get(&since)
                    .and_then(|m| m.get(&k.id))
                    .copied()
                    .unwrap_or(0),
                models.get(&k.id).map(Vec::as_slice).unwrap_or_default(),
                teams.get(&k.id).copied().flatten(),
            )
        })
        .collect())
}

pub(crate) async fn rows_for_team(state: &AppState, team_id: Uuid) -> Result<Vec<Value>, Error> {
    let keys = state.store.list_api_keys_in_team(team_id).await?;
    project(state, &keys).await
}

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = check_create_fields(&value) {
        return admin_error(&e);
    }
    let name = str_field(&value, "name");
    let team_id = match cut_team_id(&value) {
        Ok(team) => team.flatten(),
        Err(e) => return admin_error(&e),
    };
    let owner_user_id = match value.get("owner_user_id") {
        Some(Value::Null) => None,
        Some(raw) => match raw.as_str().and_then(|id| uuid::Uuid::parse_str(id).ok()) {
            Some(user) => Some(user),
            None => {
                return admin_error(&Error::BadRequest(
                    "owner_user_id must be a uuid or null".into(),
                ))
            }
        },
        None => state
            .auth
            .current_user(&state.store, &headers)
            .await
            .map(|user| user.id),
    };
    let default_group = match default_group_field_opt(&value) {
        Ok(Some(raw)) => match resolve_default_group(&state, &raw).await {
            Ok(slug) => Some(slug),
            Err(e) => return admin_error(&e),
        },
        Ok(None) => None,
        Err(e) => return admin_error(&e),
    };
    match state
        .store
        .create_api_key_with_group(
            name.as_deref(),
            team_id,
            owner_user_id,
            default_group.as_deref(),
        )
        .await
    {
        Ok((plaintext, key)) => {
            state.auth.access_changed();
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "key_created",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!(
                    "key {} · name {} · scope {}{}",
                    key.id,
                    key.name.as_deref().unwrap_or("—"),
                    key.scope.as_str(),
                    team_id
                        .map(|team| format!(" · team {team}"))
                        .unwrap_or_default()
                ),
            )
            .await;
            ok_json(json!({
                "key": plaintext,
                "id": key.id.to_string(),
                "name": key.name,
                "default_group": key.default_group,
                "created_at": key.created_at,
                "notice": "store this key now; it cannot be shown again",
            }))
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("key id must be a uuid".into()));
    };
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let mut patch = match patch_from(&value) {
        Ok(patch) => patch,
        Err(e) => return admin_error(&e),
    };
    if let Some(Some(raw)) = patch.default_group.as_ref().map(|g| g.as_deref()) {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            patch.default_group = Some(None);
        } else {
            match resolve_default_group(&state, &trimmed).await {
                Ok(slug) => patch.default_group = Some(Some(slug)),
                Err(e) => return admin_error(&e),
            }
        }
    }
    let team_change = match cut_team_id(&value) {
        Ok(team) => team,
        Err(e) => return admin_error(&e),
    };
    if let Some(Some(team)) = team_change {
        match state.store.team(team).await {
            Ok(Some(_)) => {}
            Ok(None) => return admin_error(&Error::NotFound(format!("team {team}"))),
            Err(e) => return admin_error(&e),
        }
    }
    match state.store.update_api_key(uuid, &patch).await {
        Ok(Some(key)) => {
            state.auth.key_changed(uuid);
            if let Some(team) = team_change {
                match state.store.set_api_key_team(uuid, team).await {
                    Ok(true) => {}
                    Ok(false) => return admin_error(&Error::NotFound(format!("key {uuid}"))),
                    Err(e) => return admin_error(&e),
                }
            }
            let actor = super::auth::actor(&state, &headers).await;
            let mut detail = format!(
                "key {} · {}",
                key.id,
                describe_patch(&patch, key.scope, key.budget_window)
            );
            match team_change {
                Some(Some(team)) => detail.push_str(&format!(" · team {team}")),
                Some(None) => detail.push_str(" · team cleared"),
                None => {}
            }
            super::auth::audit(
                &state,
                "key_updated",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &detail,
            )
            .await;
            ok_json(view(&state, &key).await)
        }
        Ok(None) => admin_error(&Error::NotFound(format!("key {uuid}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("key id must be a uuid".into()));
    };
    let name = state
        .store
        .get_api_key(uuid)
        .await
        .ok()
        .flatten()
        .and_then(|key| key.name);
    match state.store.delete_api_key(uuid).await {
        Ok(true) => {
            state.auth.key_changed(uuid);
            state.counters.forget(uuid);
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "key_deleted",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("key {uuid} · name {}", name.as_deref().unwrap_or("—")),
            )
            .await;
            ok_json(json!({ "deleted": true, "id": uuid.to_string() }))
        }
        Ok(false) => admin_error(&Error::NotFound(format!("key {uuid}"))),
        Err(e) => admin_error(&e),
    }
}

const PLAYGROUND_KEY_NAME: &str = "Playground";

pub(super) async fn ensure_playground(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
) -> Response {
    match state
        .store
        .ensure_system_api_key(KeyKind::Playground, PLAYGROUND_KEY_NAME)
        .await
    {
        Ok((plaintext, key, created)) => {
            if created {
                state.auth.access_changed();
                let actor = super::auth::actor(&state, &headers).await;
                super::auth::audit(
                    &state,
                    "key_created",
                    Some(&actor),
                    &crate::auth::client_ip(&headers, peer.0),
                    &format!("key {} · kind {}", key.id, key.kind.as_str()),
                )
                .await;
            }
            ok_json(json!({
                "key": plaintext,
                "id": key.id.to_string(),
                "created": created,
            }))
        }
        Err(e) => admin_error(&e),
    }
}

fn describe_patch(patch: &ApiKeyPatch, scope: KeyScope, window: BudgetWindow) -> String {
    let mut fields: Vec<&str> = Vec::new();
    for (present, name) in [
        (patch.is_active.is_some(), "is_active"),
        (patch.name.is_some(), "name"),
        (patch.scope.is_some(), "scope"),
        (patch.rpm.is_some(), "rpm"),
        (patch.tpm.is_some(), "tpm"),
        (patch.budget_tokens.is_some(), "budget_tokens"),
        (patch.budget_micros.is_some(), "budget_micros"),
        (patch.budget_window.is_some(), "budget_window"),
        (patch.allowed_models.is_some(), "allowed_models"),
        (patch.expires_at.is_some(), "expires_at"),
        (patch.guardrails.is_some(), "guardrails"),
        (patch.default_group.is_some(), "default_group"),
    ] {
        if present {
            fields.push(name);
        }
    }
    let changed = if fields.is_empty() {
        "no changes".to_string()
    } else {
        fields.join(", ")
    };
    format!(
        "{changed} · now scope {} window {}",
        scope.as_str(),
        window.as_str()
    )
}

pub(super) async fn list_models(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("key id must be a uuid".into()));
    };
    match state.store.get_api_key(uuid).await {
        Ok(Some(_)) => {}
        Ok(None) => return admin_error(&Error::NotFound(format!("key {uuid}"))),
        Err(e) => return admin_error(&e),
    }
    match state.store.key_models(uuid).await {
        Ok(models) => ok_json(json!({ "data": models_value(&models) })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn put_models(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("key id must be a uuid".into()));
    };
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let models = match models_from(&state, &value) {
        Ok(models) => models,
        Err(e) => return admin_error(&e),
    };
    match state.store.replace_key_models(uuid, &models).await {
        Ok(true) => {
            state.auth.key_changed(uuid);
            ok_json(json!({ "data": models_value(&models) }))
        }
        Ok(false) => admin_error(&Error::NotFound(format!("key {uuid}"))),
        Err(e) => admin_error(&e),
    }
}

fn models_from(state: &AppState, value: &Value) -> Result<Vec<KeyModel>, Error> {
    let items = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::BadRequest("body must be {\"models\": [...]}".into()))?;
    let mut out: Vec<KeyModel> = Vec::with_capacity(items.len());
    for item in items {
        let from = item
            .get("from")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::BadRequest("each mapping needs a non-empty \"from\"".into()))?;
        let to = item
            .get("to")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| Error::BadRequest("each mapping needs a \"to\" ref".into()))?;
        let (provider, model) = to.split_once('/').ok_or_else(|| {
            Error::BadRequest(format!("\"to\" must be provider/model, got {to:?}"))
        })?;
        let provider = match state.provider_by_ref(provider) {
            Some(provider) if !model.is_empty() => provider,
            _ => {
                return Err(Error::BadRequest(format!(
                    "\"to\" must name a registered provider and a model, got {to:?}"
                )))
            }
        };
        if out.iter().any(|m| m.from == from) {
            return Err(Error::BadRequest(format!("duplicate mapping for {from:?}")));
        }
        out.push(KeyModel {
            from: from.to_string(),
            to: format!("{provider}/{model}"),
        });
    }
    Ok(out)
}

fn cut_team_id(value: &Value) -> Result<Option<Option<Uuid>>, Error> {
    let Some(raw) = value.get("team_id") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(None));
    }
    let Some(text) = raw.as_str() else {
        return Err(Error::BadRequest("team_id must be a uuid or null".into()));
    };
    match Uuid::parse_str(text) {
        Ok(id) => Ok(Some(Some(id))),
        Err(_) => Err(Error::BadRequest("team_id must be a uuid or null".into())),
    }
}

fn patch_from(value: &Value) -> Result<ApiKeyPatch, Error> {
    let Some(object) = value.as_object() else {
        if value.is_null() {
            return Ok(ApiKeyPatch::default());
        }
        return Err(Error::BadRequest("patch body must be a JSON object".into()));
    };
    let mut patch = ApiKeyPatch::default();
    for (name, raw) in object {
        match name.as_str() {
            "is_active" => {
                patch.is_active = Some(
                    raw.as_bool()
                        .ok_or_else(|| Error::BadRequest("is_active must be a boolean".into()))?,
                );
            }
            "name" => patch.name = Some(name_field(raw)?),

            "rpm" => patch.rpm = Some(u32_field(raw, "rpm")?),
            "scope" => {
                let raw = raw.as_str().unwrap_or_default();
                patch.scope =
                    Some(KeyScope::parse(raw).ok_or_else(|| {
                        Error::BadRequest("scope must be inference or admin".into())
                    })?);
            }
            "budget_window" => {
                let raw = raw.as_str().unwrap_or_default();
                patch.budget_window = Some(BudgetWindow::parse(raw).ok_or_else(|| {
                    Error::BadRequest(
                        "budget_window must be one of total, daily, weekly, monthly".into(),
                    )
                })?);
            }
            "tpm" => patch.tpm = Some(u32_field(raw, "tpm")?),
            "budget_tokens" => patch.budget_tokens = Some(uint(raw, "budget_tokens")?),
            "budget_micros" => patch.budget_micros = Some(uint(raw, "budget_micros")?),
            "allowed_models" => {
                patch.allowed_models = Some(match raw {
                    Value::Null => None,
                    Value::Array(items) => {
                        let mut models = Vec::with_capacity(items.len());
                        for item in items {
                            let model = item.as_str().ok_or_else(|| {
                                Error::BadRequest(
                                    "allowed_models must be an array of model refs".into(),
                                )
                            })?;
                            models.push(model.to_string());
                        }
                        Some(models)
                    }
                    _ => {
                        return Err(Error::BadRequest(
                            "allowed_models must be an array of model refs or null".into(),
                        ))
                    }
                });
            }
            "expires_at" => {
                patch.expires_at = Some(match raw {
                    Value::Null => None,
                    other => Some(i64_field(other, "expires_at")?),
                });
            }
            "owner_user_id" => {
                patch.owner_user_id = Some(match raw {
                    Value::Null => None,
                    Value::String(id) => Some(uuid::Uuid::parse_str(id).map_err(|_| {
                        Error::BadRequest("owner_user_id must be a uuid or null".into())
                    })?),
                    _ => {
                        return Err(Error::BadRequest(
                            "owner_user_id must be a uuid or null".into(),
                        ))
                    }
                });
            }
            "guardrails" => {
                patch.guardrails = Some(match raw {
                    Value::Null => None,
                    other => Some(
                        serde_json::from_value(other.clone())
                            .map_err(|e| Error::BadRequest(format!("guardrails: {e}")))?,
                    ),
                });
            }
            "default_group" => {
                patch.default_group = Some(match raw {
                    Value::Null => None,
                    Value::String(group) => Some(group.trim().to_string()),
                    _ => {
                        return Err(Error::BadRequest(
                            "default_group must be a string or null".into(),
                        ))
                    }
                });
            }
            "team_id" => {}
            other => {
                return Err(Error::BadRequest(format!(
                    "{other} is not a key setting; nothing was changed. Use any of {}",
                    KEY_SETTINGS.join(", ")
                )))
            }
        }
    }
    Ok(patch)
}

const CREATE_FIELDS: &[&str] = &["name", "team_id", "owner_user_id", "default_group"];

const KEY_SETTINGS: &[&str] = &[
    "is_active",
    "name",
    "rpm",
    "tpm",
    "scope",
    "budget_window",
    "budget_tokens",
    "budget_micros",
    "allowed_models",
    "expires_at",
    "owner_user_id",
    "guardrails",
    "default_group",
    "team_id",
];

fn check_create_fields(value: &Value) -> Result<(), Error> {
    let Some(field) = unknown_field(value, &[CREATE_FIELDS]) else {
        return Ok(());
    };
    let next = if KEY_SETTINGS.contains(&field) {
        "create the key without it, then set it with PATCH /api/keys/{id}"
    } else {
        "remove it or check the spelling"
    };
    Err(Error::BadRequest(format!(
        "{field} cannot be set while creating a key, so no key was created; {next}. Creating a key accepts {}",
        CREATE_FIELDS.join(", ")
    )))
}

fn default_group_field_opt(value: &Value) -> Result<Option<String>, Error> {
    let Some(raw) = value.get("default_group") else {
        return Ok(None);
    };
    match raw {
        Value::Null => Ok(None),
        Value::String(group) => {
            let trimmed = group.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        _ => Err(Error::BadRequest(
            "default_group must be a string or null".into(),
        )),
    }
}

async fn resolve_default_group(state: &AppState, raw: &str) -> Result<String, Error> {
    let trimmed = raw.trim();
    if let Some(preset) = state.store.default_model_preset().await? {
        if let Some((group, _)) = preset.layout.resolve_group_prefix(trimmed) {
            return Ok(group.effective_slug().unwrap_or(&group.name).to_string());
        }
    }
    Err(Error::BadRequest(format!(
        "unknown default_group {trimmed:?}: must match a free-form group in the default preset"
    )))
}

fn name_field(raw: &Value) -> Result<Option<String>, Error> {
    match raw {
        Value::Null => Ok(None),
        Value::String(name) => {
            let name = name.trim();
            if name.chars().count() > MAX_API_KEY_NAME {
                return Err(Error::BadRequest(format!(
                    "name must be at most {MAX_API_KEY_NAME} characters"
                )));
            }
            Ok(Some(name.to_string()))
        }
        _ => Err(Error::BadRequest("name must be a string or null".into())),
    }
}

fn uint(value: &Value, name: &str) -> Result<u64, Error> {
    value
        .as_u64()
        .ok_or_else(|| Error::BadRequest(format!("{name} must be a non-negative integer")))
}

fn u32_field(value: &Value, name: &str) -> Result<u32, Error> {
    let raw = uint(value, name)?;
    u32::try_from(raw).map_err(|_| Error::BadRequest(format!("{name} must fit in 32 bits")))
}

fn i64_field(value: &Value, name: &str) -> Result<i64, Error> {
    value
        .as_i64()
        .ok_or_else(|| Error::BadRequest(format!("{name} must be an integer or null")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn name_patch_trims_and_clears() {
        let renamed = patch_from(&json!({"name": "  production key  "})).expect("patch");
        assert_eq!(renamed.name, Some(Some("production key".to_string())));

        let cleared = patch_from(&json!({"name": null})).expect("patch");
        assert_eq!(cleared.name, Some(None));

        let blank = patch_from(&json!({"name": "   "})).expect("patch");
        assert_eq!(blank.name, Some(Some(String::new())));
    }

    #[test]
    fn name_patch_caps_length_in_chars() {
        let at_limit = "é".repeat(rrouter_store::MAX_API_KEY_NAME);
        let patch = patch_from(&json!({ "name": at_limit })).expect("100 characters fit");
        assert_eq!(patch.name, Some(Some(at_limit)));

        let padded = format!("  {}  ", "x".repeat(rrouter_store::MAX_API_KEY_NAME));
        assert!(
            patch_from(&json!({ "name": padded })).is_ok(),
            "padding is trimmed before the count"
        );

        let over = "x".repeat(rrouter_store::MAX_API_KEY_NAME + 1);
        let error = patch_from(&json!({ "name": over })).expect_err("101 characters");
        assert_eq!(error.status(), 400);
        assert!(
            error.to_string().contains("100"),
            "names the limit: {error}"
        );
    }

    #[test]
    fn name_patch_rejects_a_non_string() {
        for bad in [json!(7), json!(true), json!(["a"]), json!({"n": "x"})] {
            let error = patch_from(&json!({ "name": bad })).expect_err("not a string");
            assert_eq!(error.status(), 400);
            assert!(
                error.to_string().contains("string or null"),
                "explains the type: {error}"
            );
        }
    }

    #[test]
    fn describe_patch_names_a_rename() {
        let patch = ApiKeyPatch {
            name: Some(Some("x".to_string())),
            ..Default::default()
        };
        let detail = describe_patch(&patch, KeyScope::Inference, BudgetWindow::Total);
        assert!(detail.starts_with("name ·"), "{detail}");

        let unrelated = ApiKeyPatch {
            rpm: Some(1),
            ..Default::default()
        };
        let detail = describe_patch(&unrelated, KeyScope::Inference, BudgetWindow::Total);
        let fields = detail.split('·').next().unwrap_or_default();
        assert!(!fields.contains("name"), "{detail}");
    }

    #[test]
    fn an_unrelated_patch_leaves_the_name_absent() {
        let patch = patch_from(&json!({"rpm": 10})).expect("patch");
        assert_eq!(patch.name, None);
        assert_eq!(patch.rpm, Some(10));
    }

    #[test]
    fn creating_a_key_refuses_a_limit_it_would_not_apply() {
        assert!(check_create_fields(&json!({"name": "a", "team_id": null})).is_ok());
        let limit = check_create_fields(&json!({"budget_tokens": 5})).expect_err("limit");
        assert!(
            limit.to_string().contains("PATCH /api/keys/{id}"),
            "{limit}"
        );
        let typo = check_create_fields(&json!({"nmae": "a"})).expect_err("typo");
        assert!(typo.to_string().contains("check the spelling"), "{typo}");
    }

    #[test]
    fn a_misspelled_setting_is_refused_and_every_listed_one_is_known() {
        let error = patch_from(&json!({"budget_token": 5})).expect_err("typo");
        assert!(error.to_string().contains("budget_tokens"), "{error}");
        for name in KEY_SETTINGS {
            if let Err(error) = patch_from(&json!({ *name: {} })) {
                assert!(
                    !error.to_string().contains("is not a key setting"),
                    "{name}"
                );
            }
        }
    }
}
