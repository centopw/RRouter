use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use super::{admin_error, body_json, ok_json};
use crate::combo_meta::{self, ComboMetadata, RegistrySnapshot};
use crate::state::AppState;

fn member_pair(
    state: &AppState,
    groups: &[rrouter_store::LayoutGroup],
    member: &str,
) -> Option<(String, String)> {
    let (head, rest) = member.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    if let Some(provider) = state.provider_by_ref(head) {
        return Some((provider, rest.to_string()));
    }
    let (segment, id) = rest.split_once('/')?;
    if id.is_empty() {
        return None;
    }
    let grouped = groups.iter().any(|group| {
        group.provider.is_none() && (group.slug.as_deref() == Some(head) || group.name == head)
    });
    if !grouped {
        return None;
    }
    state
        .provider_by_ref(segment)
        .map(|provider| (provider, id.to_string()))
}

pub(crate) async fn sweep_combo_members(state: &AppState, only: Option<&str>) {
    let combos = match state.store.list_combos().await {
        Ok(combos) => combos,
        Err(e) => {
            tracing::warn!(error = %e, "reading combos for a sweep failed; serving as stored");
            return;
        }
    };
    if combos.is_empty() {
        return;
    }
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(e) => {
            tracing::warn!(error = %e, "reading connections for a combo sweep failed; serving as stored");
            return;
        }
    };
    let groups: Vec<rrouter_store::LayoutGroup> = state
        .store
        .default_model_preset()
        .await
        .ok()
        .flatten()
        .map(|preset| preset.layout.groups)
        .unwrap_or_default();
    let connected: HashSet<&str> = connections
        .iter()
        .map(|conn| conn.provider.as_str())
        .collect();
    let mut candidates: HashSet<(String, String)> = HashSet::new();
    for combo in &combos {
        for member in &combo.models {
            let Some((provider, model)) = member_pair(state, &groups, member) else {
                continue;
            };
            if only.is_some_and(|want| want != provider)
                || connected.contains(provider.as_str())
                || super::model_presets::serves_without_connection(&provider)
            {
                continue;
            }
            candidates.insert((provider, model));
        }
    }
    if candidates.is_empty() {
        return;
    }
    let Some(universe) = super::model_presets::preset_universe(state).await else {
        return;
    };
    let mut removals: std::collections::HashMap<uuid::Uuid, Vec<String>> =
        std::collections::HashMap::new();
    for combo in &combos {
        for member in &combo.models {
            let Some((provider, model)) = member_pair(state, &groups, member) else {
                continue;
            };
            let pair = (provider, model);
            if candidates.contains(&pair) && !universe.contains(&pair) {
                removals.entry(combo.id).or_default().push(member.clone());
            }
        }
    }
    if removals.is_empty() {
        return;
    }
    match state.store.prune_combo_members(&removals).await {
        Ok((changed, left_empty)) if !changed.is_empty() || !left_empty.is_empty() => {
            tracing::info!(
                combos = changed.len(),
                left_empty = left_empty.len(),
                refs = removals.values().map(Vec::len).sum::<usize>(),
                "pruned combo members no provider can serve"
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "pruning unserved combo members failed"),
    }
}

fn combo_view(c: &rrouter_store::Combo, metadata: &ComboMetadata) -> serde_json::Value {
    json!({
        "id": c.id.to_string(),
        "name": c.name,
        "models": c.models,
        "strategy": c.strategy.as_str(),
        "router_model": c.router_model,
        "tier": c.tier.map(rrouter_store::ComboTier::as_str),
        "cursor": c.cursor,
        "created_at": c.created_at,
        "members": metadata.members_json(),
        "aggregate": metadata.aggregate_json(),
    })
}

pub async fn list(State(state): State<Arc<AppState>>) -> Response {
    sweep_combo_members(&state, None).await;
    let combos = match state.store.list_combos().await {
        Ok(combos) => combos,
        Err(e) => return admin_error(&e),
    };
    let snapshot = match RegistrySnapshot::load(&state).await {
        Ok(snapshot) => snapshot,
        Err(e) => return admin_error(&e),
    };
    let index = snapshot.index();
    ok_json(json!({
        "data": combos
            .iter()
            .map(|combo| combo_view(combo, &combo_meta::combo_metadata(&index, combo)))
            .collect::<Vec<_>>()
    }))
}

pub async fn create(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let Some(name) = super::models::str_field(&value, "name") else {
        return admin_error(&rrouter_core::Error::BadRequest("name is required".into()));
    };
    match state.store.alias_target(&name).await {
        Ok(Some(_)) => {
            return admin_error(&rrouter_core::Error::BadRequest(format!(
                "name {name:?} is already an alias; an alias keeps the name and a combo must choose another"
            )))
        }
        Ok(None) => {}
        Err(e) => return admin_error(&e),
    }
    let models: Vec<String> = value
        .get("models")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return admin_error(&rrouter_core::Error::BadRequest(
            "models must be a non-empty array of model strings".into(),
        ));
    }
    let strategy = match value.get("strategy").and_then(|v| v.as_str()) {
        Some(raw) => match rrouter_store::ComboStrategy::parse(raw) {
            Some(strategy) => strategy,
            None => {
                return admin_error(&rrouter_core::Error::BadRequest(format!(
                    "unknown combo strategy {raw:?}; use fallback, round_robin or smart"
                )))
            }
        },
        None => rrouter_store::ComboStrategy::Fallback,
    };
    let router_model = value.get("router_model").and_then(|v| v.as_str());
    let tier = match parse_tier(&value) {
        Ok(tier) => tier,
        Err(e) => return admin_error(&e),
    };
    let aliases = match state.store.list_aliases().await {
        Ok(list) => list,
        Err(e) => return admin_error(&e),
    };
    let mut combos = match state.store.list_combos().await {
        Ok(list) => list,
        Err(e) => return admin_error(&e),
    };
    let canonical_name = rrouter_store::canonical_name(&name);
    combos.retain(|item| item.name != canonical_name && item.name != name);
    combos.push(rrouter_store::Combo {
        id: uuid::Uuid::nil(),
        name: canonical_name.clone(),
        stored_name: name.clone(),
        models: models.clone(),
        strategy,
        router_model: router_model.map(str::to_string),
        tier: None,
        cursor: 0,
        created_at: 0,
    });
    if let Err(e) = rrouter_router::validate_route_graph(&canonical_name, &aliases, &combos) {
        return admin_error(&e);
    }
    match state
        .store
        .upsert_combo_with(&name, &models, strategy, router_model)
        .await
    {
        Ok(combo) => match apply_tier(&state, &combo, tier).await {
            Ok(combo) => match RegistrySnapshot::load(&state).await {
                Ok(snapshot) => ok_json(combo_view(
                    &combo,
                    &combo_meta::combo_metadata(&snapshot.index(), &combo),
                )),
                Err(e) => admin_error(&e),
            },
            Err(e) => admin_error(&e),
        },
        Err(e) => admin_error(&e),
    }
}

enum TierPatch {
    Keep,
    Clear,
    Set(rrouter_store::ComboTier),
}

fn parse_tier(value: &Value) -> Result<TierPatch, rrouter_core::Error> {
    match value.get("tier") {
        None => Ok(TierPatch::Keep),
        Some(Value::Null) => Ok(TierPatch::Clear),
        Some(Value::String(raw)) => rrouter_store::ComboTier::parse(raw)
            .map(TierPatch::Set)
            .ok_or_else(|| {
                rrouter_core::Error::BadRequest(format!(
                    "unknown combo tier {raw:?}; use subscription, paid or free"
                ))
            }),
        Some(_) => Err(rrouter_core::Error::BadRequest(
            "tier must be subscription, paid, free or null".into(),
        )),
    }
}

async fn apply_tier(
    state: &AppState,
    combo: &rrouter_store::Combo,
    patch: TierPatch,
) -> Result<rrouter_store::Combo, rrouter_core::Error> {
    let tier = match patch {
        TierPatch::Keep => return Ok(combo.clone()),
        TierPatch::Clear => None,
        TierPatch::Set(tier) => Some(tier),
    };
    match state.store.set_combo_tier(&combo.stored_name, tier).await {
        Ok(Some(updated)) => Ok(updated),
        Ok(None) => Ok(combo.clone()),
        Err(e) => Err(e),
    }
}

pub async fn remove(State(state): State<Arc<AppState>>, req: axum::extract::Request) -> Response {
    let query = req.uri().query().unwrap_or("").to_string();
    let name = match super::models::query_param(&query, "name") {
        Some(name) if !name.is_empty() => name,
        _ => {
            let (_, body) = req.into_parts();
            match body_json(body).await {
                Ok(value) => match super::models::str_field(&value, "name") {
                    Some(name) => name,
                    None => {
                        return admin_error(&rrouter_core::Error::BadRequest(
                            "name is required".into(),
                        ))
                    }
                },
                Err(resp) => return *resp,
            }
        }
    };
    match state.store.delete_combo(&name).await {
        Ok(true) => ok_json(json!({ "deleted": true, "name": name })),
        Ok(false) => admin_error(&rrouter_core::Error::NotFound(format!("combo {name}"))),
        Err(e) => admin_error(&e),
    }
}
