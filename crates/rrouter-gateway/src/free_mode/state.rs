use super::catalog::{
    catalogs_wanted, model_key, should_auto_discover_catalogs, sync_public_catalogs,
    CATALOG_TTL_SECS,
};
use super::document::{has_imported_document, public_document, public_routing};
use super::views::{
    CatalogStatus, FreeModeStateView, FreeModeSummary, FreeModelView, ModelMeta, ProbeResult,
};
use crate::state::AppState;
use rrouter_auth::AuthStyle;
use rrouter_router::free_mode::{
    supports_anonymous_free, SOURCE_PUBLIC_CATALOG, SOURCE_PUBLIC_CATALOG_UNUSABLE,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub async fn state_view(
    state: &AppState,
    refresh: bool,
) -> rrouter_core::Result<FreeModeStateView> {
    let (catalogs_stale, routing_teardown) = {
        let cfg = state.store.free_mode_config().await?;
        let routing = cfg.as_ref().map(|c| &c.routing);
        let now = crate::now_unix();
        let stale = match routing
            .and_then(|r| r.get("catalogs"))
            .and_then(|v| serde_json::from_value::<Vec<CatalogStatus>>(v.clone()).ok())
        {
            Some(list) if !list.is_empty() => list
                .iter()
                .all(|c| now.saturating_sub(c.discovered_at) >= CATALOG_TTL_SECS),
            _ => true,
        };
        (stale, !catalogs_wanted(routing))
    };
    if refresh || (catalogs_stale && !routing_teardown && should_auto_discover_catalogs(state)) {
        if let Err(err) = sync_public_catalogs(state).await {
            tracing::warn!(%err, "free-mode catalog refresh failed; returning cached view");
        }
    }
    build_state_view(state).await
}

pub(super) async fn build_state_view(state: &AppState) -> rrouter_core::Result<FreeModeStateView> {
    let config = state.store.free_mode_config().await?;
    let rows = state.store.list_free_models().await?;
    let connections = state.store.list_connections(None).await?;

    let routing_raw = config
        .as_ref()
        .map(|c| c.routing.clone())
        .unwrap_or_else(|| json!({}));
    let enabled = routing_raw
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let fallback_on_quota = routing_raw
        .get("fallback_on_quota")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disabled_set: BTreeSet<String> = routing_raw
        .get("disabled_models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let meta_map: BTreeMap<String, ModelMeta> = routing_raw
        .get("_meta")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| {
                    serde_json::from_value::<ModelMeta>(v.clone())
                        .ok()
                        .map(|m| (k.clone(), m))
                })
                .collect()
        })
        .unwrap_or_default();
    let probe_map: BTreeMap<String, ProbeResult> = routing_raw
        .get("probes")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| {
                    serde_json::from_value::<ProbeResult>(v.clone())
                        .ok()
                        .map(|p| (k.clone(), p))
                })
                .collect()
        })
        .unwrap_or_default();
    let catalogs: Vec<CatalogStatus> = routing_raw
        .get("catalogs")
        .and_then(|v| serde_json::from_value::<Vec<CatalogStatus>>(v.clone()).ok())
        .unwrap_or_default();
    let last_checked_at = routing_raw
        .get("last_checked_at")
        .and_then(Value::as_i64)
        .or_else(|| probe_map.values().map(|p| p.at).max());

    let active_free_providers: BTreeSet<&str> = connections
        .iter()
        .filter(|c| c.is_active && c.credentials.free_mode)
        .map(|c| c.provider.as_str())
        .collect();
    let active_any_providers: BTreeSet<&str> = connections
        .iter()
        .filter(|c| c.is_active)
        .map(|c| c.provider.as_str())
        .collect();

    let mut models: Vec<FreeModelView> = Vec::new();
    for row in &rows {
        let is_unusable_catalog = row.source == SOURCE_PUBLIC_CATALOG_UNUSABLE;
        if !row.free && !is_unusable_catalog {
            continue;
        }
        let key = model_key(&row.provider, &row.model);
        let meta = meta_map.get(&key);
        let spec = state.provider_spec(&row.provider);
        let provider_display = spec
            .map(|s| s.display.to_string())
            .unwrap_or_else(|| row.provider.clone());
        let default_auth_mode = if supports_anonymous_free(&row.provider) {
            "key_or_anonymous"
        } else if spec.is_some_and(|s| s.auth == AuthStyle::None) {
            "anonymous"
        } else {
            "key_required"
        };
        let auth_mode = meta
            .map(|m| m.auth_mode.clone())
            .unwrap_or_else(|| default_auth_mode.to_string());
        let endpoint = meta
            .map(|m| m.endpoint.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| spec.map(|s| s.base_url.to_string()).unwrap_or_default());
        let dialect = meta.map(|m| m.dialect.clone()).unwrap_or_else(|| {
            spec.map(|s| s.default_dialect.as_str().to_string())
                .unwrap_or_else(|| "openai_chat".to_string())
        });
        let usable = !is_unusable_catalog && meta.is_none_or(|m| m.usable);
        let unusable_reason = if usable {
            None
        } else {
            meta.and_then(|m| m.unusable_reason.clone())
                .or_else(|| Some("Uses a dialect RRouter does not support".to_string()))
        };
        let is_public = matches!(
            row.source.as_str(),
            SOURCE_PUBLIC_CATALOG | SOURCE_PUBLIC_CATALOG_UNUSABLE
        );
        let has_account = if is_public {
            active_any_providers.contains(row.provider.as_str())
        } else {
            active_free_providers.contains(row.provider.as_str())
        };
        let probe = probe_map.get(&key).cloned();
        let probe_needs_key = probe.as_ref().is_some_and(|p| p.needs_key);
        let needs_key =
            (!has_account && auth_mode == "key_required") || (!has_account && probe_needs_key);
        let model_enabled =
            usable && !disabled_set.contains(&key) && !disabled_set.contains(&row.model);

        models.push(FreeModelView {
            provider: row.provider.clone(),
            provider_display,
            model: row.model.clone(),
            display: meta.and_then(|m| m.display.clone()),
            reference: format!("free/{}", row.model),
            endpoint,
            dialect,
            free: true,
            enabled: model_enabled,
            usable,
            unusable_reason,
            auth_mode,
            has_account,
            needs_key,
            price: row.price,
            source: if is_unusable_catalog {
                SOURCE_PUBLIC_CATALOG.to_string()
            } else {
                row.source.clone()
            },
            discovered_at: row.discovered_at,
            probe,
        });
    }

    let summary = summarize_models(&models);
    let next_fallback_model = pick_next_fallback_model(&models);
    let discovered_at = models.iter().map(|m| m.discovered_at).max();

    let accounts: Vec<Value> = connections
        .iter()
        .filter(|conn| conn.credentials.free_mode)
        .map(|conn| {
            json!({
                "connection_id": conn.id.to_string(),
                "provider": conn.provider.clone(),
                "label": conn
                    .credentials
                    .account_label
                    .clone()
                    .or_else(|| conn.name.clone()),
                "proxy": conn.credentials.proxy_masked(),
                "free_rpm": conn.credentials.free_rpm,
                "is_active": conn.is_active,
                "last_error": conn.last_error.clone(),
            })
        })
        .collect();

    let document = config
        .as_ref()
        .filter(|cfg| has_imported_document(&cfg.document))
        .map(|cfg| public_document(&cfg.document));

    Ok(FreeModeStateView {
        enabled,
        fallback_on_quota,
        fallback_triggers: ["quota", "429", "402"],
        reference: "free",
        last_checked_at,
        discovered_at,
        summary,
        next_fallback_model,
        models,
        catalogs,
        document,
        routing: public_routing(&routing_raw, enabled, fallback_on_quota),
        updated_at: config.as_ref().map(|c| c.updated_at),
        accounts,
    })
}

fn summarize_models(models: &[FreeModelView]) -> FreeModeSummary {
    let mut s = FreeModeSummary {
        total: models.len(),
        ..FreeModeSummary::default()
    };
    for m in models {
        if m.usable {
            s.usable += 1;
            if m.enabled {
                s.enabled += 1;
            }
            if m.probe.as_ref().is_some_and(|p| p.ok) {
                s.working += 1;
            }
        } else {
            s.unusable += 1;
        }
    }
    s
}

fn pick_next_fallback_model(models: &[FreeModelView]) -> Option<String> {
    let mut candidates: Vec<&FreeModelView> = models
        .iter()
        .filter(|m| m.usable && m.enabled && (m.has_account || m.auth_mode != "key_required"))
        .collect();
    candidates.sort_by_key(|m| match &m.probe {
        Some(p) if p.ok => (0u8, p.latency_ms),
        None => (1u8, u32::MAX),
        Some(p) => (2u8, p.latency_ms),
    });
    candidates.first().map(|m| m.model.clone())
}
