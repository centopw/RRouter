use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use rrouter_core::Error;
use rrouter_router::PlanRequest;

use super::{admin_error, body_json, ok_json};
use crate::state::AppState;

pub async fn explain(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(model) = value.get("model").and_then(Value::as_str).map(str::trim) else {
        return admin_error(&Error::BadRequest("model is required".into()));
    };
    if model.is_empty() {
        return admin_error(&Error::BadRequest("model is required".into()));
    }
    let stream = value
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let default_group = value
        .get("default_group")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let policy = match crate::proxy::provider_policy(&value, &headers) {
        Ok(policy) => policy,
        Err(error) => return admin_error(&error),
    };
    let config = state.config.load();
    let capacity = crate::provider_usage::cached_hints();
    let plan = state
        .planner
        .plan_with_capacity(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model,
                stream,
                affinity: None,
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: None,
                team_id: None,
                canary: config.canary.as_ref(),
                canary_seed: 0,
                combo_start: None,
                default_group,
            },
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await;
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) => return admin_error(&error),
    };

    let route: Vec<Value> = plan.route.iter().map(route_step_json).collect();

    let candidates: Vec<Value> = plan
        .candidates
        .iter()
        .map(|candidate| {
            let hint = capacity.get(candidate.connection);
            json!({
                "provider": candidate.provider,
                "model": candidate.model,
                "connection_id": rrouter_router::free_mode::logged_connection_id(candidate.connection),
                "priority": candidate.priority,
                "dialect": candidate.dialect.as_str(),
                "subscription_used_percent": hint.map(|hint| hint.used_percent),
                "subscription_resets_at": hint.and_then(|hint| hint.resets_at),
            })
        })
        .collect();

    ok_json(json!({
        "data": {
            "model": plan.model,
            "stream": plan.stream,
            "strategy": config.strategy.as_str(),
            "subscription_reserve_percent": config.subscription_reserve_percent,
            "capacity_hints": capacity.len(),
            "route": route,
            "candidates": candidates,
        }
    }))
}

fn route_step_json(step: &rrouter_router::RouteStep) -> Value {
    match step {
        rrouter_router::RouteStep::Combo {
            name,
            strategy,
            models,
        } => json!({
            "kind": "combo",
            "name": name,
            "strategy": strategy,
            "models": models,
            "summary": step.summary(),
        }),
        rrouter_router::RouteStep::Alias { name, target } => json!({
            "kind": "alias",
            "name": name,
            "target": target,
            "summary": step.summary(),
        }),
        rrouter_router::RouteStep::Fallback { from, to, reason } => json!({
            "kind": "fallback",
            "from": from,
            "to": to,
            "reason": reason,
            "summary": step.summary(),
        }),
        rrouter_router::RouteStep::FreePool { reference, models } => json!({
            "kind": "free_pool",
            "reference": reference,
            "models": models,
            "summary": step.summary(),
        }),
    }
}
