use super::catalog::model_key;
use super::document::{ensure_object, load_config_parts};
use super::probe::probe_all;
use super::state::{build_state_view, state_view};
use super::views::{
    FreeModeStateView, PatchModelRequest, PatchModelResponse, PatchSettingsRequest,
};
use crate::state::AppState;
use rrouter_core::Error;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

pub async fn patch_settings(
    state: &Arc<AppState>,
    req: PatchSettingsRequest,
) -> rrouter_core::Result<FreeModeStateView> {
    let (doc, mut routing) = load_config_parts(state.store.as_ref()).await?;
    let was_enabled = routing
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    {
        let obj = ensure_object(&mut routing);
        if let Some(enabled) = req.enabled {
            obj.insert("enabled".to_string(), Value::Bool(enabled));
        }
        if let Some(fallback) = req.fallback_on_quota {
            obj.insert("fallback_on_quota".to_string(), Value::Bool(fallback));
        }
    }
    state.store.save_free_mode_config(&doc, &routing).await?;

    let now_enabled = routing
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let view = state_view(state, false).await?;
    let should_probe = !was_enabled
        && now_enabled
        && req.probe_on_enable.unwrap_or(true)
        && view.summary.enabled > 0;
    if should_probe {
        let state = Arc::clone(state);
        let summary = view.summary;
        tokio::spawn(async move {
            tracing::info!(
                enabled = summary.enabled,
                "free-mode pool enabled; probing in the background"
            );
            if let Err(err) = probe_all(&state, false).await {
                tracing::warn!(error = %err, "free-mode probe after enable failed");
            }
        });
    }
    Ok(view)
}

pub async fn patch_model(
    state: &AppState,
    req: PatchModelRequest,
) -> rrouter_core::Result<PatchModelResponse> {
    let raw_provider = req.provider.trim();
    let model = req.model.trim();
    if raw_provider.is_empty() || model.is_empty() {
        return Err(Error::BadRequest(
            "provider and model are required".to_string(),
        ));
    }
    let provider = state
        .provider_by_ref(raw_provider)
        .unwrap_or_else(|| raw_provider.to_string());

    let view = build_state_view(state).await?;
    let Some(target) = view
        .models
        .iter()
        .find(|m| m.provider == provider && m.model == model)
    else {
        return Err(Error::NotFound(format!(
            "free model {provider}/{model} not found"
        )));
    };
    if req.enabled && !target.usable {
        return Err(Error::BadRequest(
            target
                .unusable_reason
                .clone()
                .unwrap_or_else(|| format!("{provider}/{model} is not usable on this gateway")),
        ));
    }

    let key = model_key(&provider, model);
    let (doc, mut routing) = load_config_parts(state.store.as_ref()).await?;
    {
        let obj = ensure_object(&mut routing);
        let mut disabled: BTreeSet<String> = obj
            .get("disabled_models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if req.enabled {
            disabled.remove(&key);
            disabled.remove(model);
        } else {
            disabled.insert(key);
        }
        obj.insert(
            "disabled_models".to_string(),
            json!(disabled.into_iter().collect::<Vec<_>>()),
        );
    }
    state.store.save_free_mode_config(&doc, &routing).await?;

    let updated = build_state_view(state).await?;
    Ok(PatchModelResponse {
        ok: true,
        provider,
        model: model.to_string(),
        enabled: req.enabled,
        summary: updated.summary,
        next_fallback_model: updated.next_fallback_model,
    })
}
