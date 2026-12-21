use super::catalog::{allowed_catalog_endpoint, model_key};
use rrouter_router::free_mode::{supports_anonymous_free, SOURCE_PUBLIC_CATALOG};
use rrouter_store::Store;
use serde_json::Value;

pub async fn fallback_enabled(store: &Store) -> bool {
    let Ok(Some(cfg)) = store.free_mode_config().await else {
        return false;
    };
    let enabled = cfg
        .routing
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let fallback = cfg
        .routing
        .get("fallback_on_quota")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    enabled && fallback
}

pub async fn anonymous_endpoint_for(store: &Store, provider: &str, model: &str) -> Option<String> {
    if !supports_anonymous_free(provider) {
        return None;
    }
    let rows = store.list_free_models().await.ok()?;
    let verified = rows.iter().any(|row| {
        row.provider == provider
            && row.model == model
            && row.free
            && row.source == SOURCE_PUBLIC_CATALOG
    });
    if !verified {
        return None;
    }
    let key = model_key(provider, model);
    let from_meta = store
        .free_mode_config()
        .await
        .ok()
        .flatten()
        .and_then(|cfg| {
            cfg.routing
                .get("_meta")?
                .get(&key)?
                .get("endpoint")?
                .as_str()
                .map(str::to_string)
        })
        .filter(|url| allowed_catalog_endpoint(provider, url));
    Some(
        from_meta.unwrap_or_else(|| {
            "https://opencode.ai/inference/openai/v1/chat/completions".to_string()
        }),
    )
}

pub async fn is_chat_only_free_model(store: &Store, provider: &str, model: &str) -> bool {
    let key = model_key(provider, model);
    if let Ok(Some(cfg)) = store.free_mode_config().await {
        if let Some(chat_only) = cfg
            .routing
            .get("_meta")
            .and_then(|m| m.get(&key))
            .and_then(|m| m.get("chat_only"))
            .and_then(Value::as_bool)
        {
            return chat_only;
        }
    }
    if provider == "opencode" {
        if let Ok(rows) = store.list_free_models().await {
            return rows.iter().any(|row| {
                row.provider == "opencode"
                    && row.model == model
                    && row.free
                    && row.source == SOURCE_PUBLIC_CATALOG
            });
        }
    }
    false
}

pub async fn is_public_catalog_free_model(store: &Store, provider: &str, model: &str) -> bool {
    let Ok(rows) = store.list_free_models().await else {
        return false;
    };
    rows.iter().any(|row| {
        row.provider == provider
            && row.model == model
            && row.free
            && row.source == SOURCE_PUBLIC_CATALOG
    })
}
