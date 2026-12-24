use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use std::collections::HashMap;

use crate::combo_meta::{self, ComboMetadata, RegistrySnapshot};
use crate::routes::{
    admin_error, body_json, ok_json, query_param, refuse_create_fields, str_field,
};
use crate::state::AppState;

async fn listing_map(state: &AppState, combo: &rrouter_store::Combo) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    let Some(listings) = state
        .planner
        .combo_listings(
            &state.catalog,
            &state.store,
            &|segment: &str| state.provider_by_ref(segment),
            &combo.models,
        )
        .await
    else {
        return out;
    };
    for (member, listing) in combo.models.iter().zip(listings) {
        out.insert(
            member.clone(),
            json!({ "state": listing.state.as_str(), "provider": listing.provider }),
        );
    }
    out
}

fn members_json(metadata: &ComboMetadata, listings: &HashMap<String, Value>) -> Value {
    let mut members = metadata.members_json();
    if let Value::Array(entries) = &mut members {
        for entry in entries.iter_mut() {
            let Some(object) = entry.as_object_mut() else {
                continue;
            };
            let Some(reference) = object.get("ref").and_then(Value::as_str) else {
                continue;
            };
            let listing = listings
                .get(reference)
                .cloned()
                .unwrap_or_else(|| json!({ "state": "unknown", "provider": null }));
            object.insert("listing".to_string(), listing);
        }
    }
    members
}

fn combo_view(
    c: &rrouter_store::Combo,
    metadata: &ComboMetadata,
    layout: Option<&rrouter_store::LayoutDocument>,
    listings: &HashMap<String, Value>,
) -> serde_json::Value {
    json!({
        "id": c.id.to_string(),
        "name": c.name,
        "reference": layout.map_or_else(|| c.name.clone(), |layout| layout.combo_reference(&c.name)),
        "models": c.models,
        "strategy": c.strategy.as_str(),
        "router_model": c.router_model,
        "tier": c.tier.map(rrouter_store::ComboTier::as_str),
        "cursor": c.cursor,
        "created_at": c.created_at,
        "members": members_json(metadata, listings),
        "aggregate": metadata.aggregate_json(),
    })
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> Response {
    super::provider_refs::prune_combo_members(&state, None).await;
    let combos = match state.store.list_combos().await {
        Ok(combos) => combos,
        Err(e) => return admin_error(&e),
    };
    let snapshot = match RegistrySnapshot::load(&state).await {
        Ok(snapshot) => snapshot,
        Err(e) => return admin_error(&e),
    };
    let index = snapshot.index();
    let mut data = Vec::with_capacity(combos.len());
    for combo in &combos {
        let listings = listing_map(&state, combo).await;
        data.push(combo_view(
            combo,
            &combo_meta::combo_metadata(&index, combo),
            snapshot.layout.as_ref(),
            &listings,
        ));
    }
    ok_json(json!({ "data": data }))
}

const COMBO_FIELDS: &[&str] = &["name", "models", "strategy", "router_model", "tier"];

const COMBO_READ_ONLY_FIELDS: &[&str] = &[
    "id",
    "reference",
    "cursor",
    "created_at",
    "members",
    "aggregate",
];

pub(super) async fn create(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_create_fields(
        &value,
        &[COMBO_FIELDS, COMBO_READ_ONLY_FIELDS],
        COMBO_FIELDS,
        "combo",
    ) {
        return admin_error(&e);
    }
    let Some(name) = str_field(&value, "name") else {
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
            "models must be a non-empty array of model strings, for example \
             {\"name\":\"fast\",\"models\":[\"anthropic/claude-sonnet-4-5\",\"openai/gpt-5\"]}"
                .into(),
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
                Ok(snapshot) => {
                    let listings = listing_map(&state, &combo).await;
                    ok_json(combo_view(
                        &combo,
                        &combo_meta::combo_metadata(&snapshot.index(), &combo),
                        snapshot.layout.as_ref(),
                        &listings,
                    ))
                }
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

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
) -> Response {
    let query = req.uri().query().unwrap_or("").to_string();
    let name = match query_param(&query, "name") {
        Some(name) if !name.is_empty() => name,
        _ => {
            let (_, body) = req.into_parts();
            match body_json(body).await {
                Ok(value) => match str_field(&value, "name") {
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
