use super::catalog::{
    classify_free, default_catalog_sources, published_price, should_auto_discover_catalogs,
    sync_public_catalogs_from, SOURCE_DOCUMENT, SOURCE_PROVIDER_LIST,
};
use super::retry::scrub;
use super::vendored::whole_key_free_model;
use super::views::{CatalogSource, CatalogStatus};
use crate::model_shapes::FetchedModel;
use crate::provider_catalog;
use crate::state::AppState;
use rrouter_auth::Credentials;
use rrouter_store::{Connection, FreeModel, Store};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct ProviderDiscovery {
    pub provider: String,
    pub accounts: usize,
    pub models: usize,
    pub free: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountDiscovery {
    pub connection_id: String,
    pub provider: String,
    pub label: Option<String>,
    pub models: usize,
    pub free: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryReport {
    pub ok: bool,
    pub discovered_at: i64,
    pub providers: Vec<ProviderDiscovery>,
    pub accounts: Vec<AccountDiscovery>,
    pub catalogs: Vec<CatalogStatus>,
}

pub async fn discover(
    state: &Arc<AppState>,
    only: &[String],
) -> rrouter_core::Result<DiscoveryReport> {
    let connections = state.store.list_connections(None).await?;
    let declared = declared_models(state.store.as_ref()).await?;
    let mut report = DiscoveryReport {
        ok: true,
        discovered_at: crate::now_unix(),
        providers: Vec::new(),
        accounts: Vec::new(),
        catalogs: Vec::new(),
    };
    let mut counted: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>, usize)> =
        BTreeMap::new();

    for conn in connections
        .iter()
        .filter(|conn| conn.credentials.free_mode)
        .filter(|conn| only.is_empty() || only.contains(&conn.provider))
    {
        let label = conn
            .credentials
            .account_label
            .clone()
            .or_else(|| conn.name.clone());
        let mut entry = AccountDiscovery {
            connection_id: conn.id.to_string(),
            provider: conn.provider.clone(),
            label: label.clone(),
            models: 0,
            free: 0,
            error: None,
        };
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut free_ids: BTreeSet<String> = BTreeSet::new();
        match fetch_models(state, conn).await {
            Ok(items) => {
                for item in items.into_iter().take(provider_catalog::MAX_FETCHED_IDS) {
                    let id = item.id.trim().to_string();
                    if id.is_empty() || !seen.insert(id.clone()) {
                        continue;
                    }
                    let price = published_price(state.store.as_ref(), &conn.provider, &id).await?;
                    let (mut free, price, mut source) = classify_free(&conn.provider, &id, price);
                    if !free && whole_key_free_model(&conn.provider, &id) {
                        free = true;
                        source = SOURCE_PROVIDER_LIST;
                    }
                    if !free && declared.contains(&(conn.provider.clone(), id.clone())) {
                        free = true;
                        source = SOURCE_DOCUMENT;
                    }
                    if free {
                        free_ids.insert(id.clone());
                    }
                    state
                        .store
                        .upsert_free_model(&FreeModel {
                            provider: conn.provider.clone(),
                            model: id,
                            free,
                            price,
                            source: source.to_string(),
                            connection_id: Some(conn.id),
                            discovered_at: report.discovered_at,
                        })
                        .await?;
                }
                entry.models = seen.len();
                entry.free = free_ids.len();
            }
            Err(error) => entry.error = Some(error),
        }
        let counts = counted.entry(conn.provider.clone()).or_default();
        counts.0.extend(seen);
        counts.1.extend(free_ids);
        counts.2 += 1;
        report.accounts.push(entry);
    }

    report.providers = counted
        .into_iter()
        .map(|(provider, (models, free, accounts))| ProviderDiscovery {
            provider,
            accounts,
            models: models.len(),
            free: free.len(),
        })
        .collect();
    if should_auto_discover_catalogs(state) {
        let sources: Vec<CatalogSource> = default_catalog_sources()
            .into_iter()
            .filter(|source| only.is_empty() || only.iter().any(|p| p == source.provider))
            .collect();
        if !sources.is_empty() {
            state.store.clear_free_mode_teardown().await?;
            report.catalogs = sync_public_catalogs_from(state, &sources).await?;
        }
    }
    Ok(report)
}

async fn declared_models(store: &Store) -> rrouter_core::Result<BTreeSet<(String, String)>> {
    let Some(config) = store.free_mode_config().await? else {
        return Ok(BTreeSet::new());
    };
    let mut declared = BTreeSet::new();
    let Some(providers) = config.document.get("providers").and_then(Value::as_array) else {
        return Ok(declared);
    };
    for entry in providers {
        let Some(provider) = entry.get("provider").and_then(Value::as_str) else {
            continue;
        };
        let Some(models) = entry.get("models").and_then(Value::as_array) else {
            continue;
        };
        for model in models {
            if let Some(model) = model
                .as_str()
                .map(str::trim)
                .filter(|model| !model.is_empty())
            {
                declared.insert((provider.to_string(), model.to_string()));
            }
        }
    }
    Ok(declared)
}

pub(super) fn egress(state: &AppState, creds: &Credentials) -> Result<reqwest::Client, String> {
    state
        .http_for(creds)
        .map_err(|error| scrub(&error.to_string(), creds))
}

async fn fetch_models(state: &AppState, conn: &Connection) -> Result<Vec<FetchedModel>, String> {
    let Some(spec) = state.provider_spec(&conn.provider) else {
        return Err(format!("unknown provider {}", conn.provider));
    };
    if !provider_catalog::can_list(&conn.provider) {
        return Err(format!("{} has no model-list endpoint", conn.provider));
    }
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, conn.id, |creds| {
            state.http_for(creds)
        })
        .await
        .map_err(|error| scrub(&error.to_string(), &conn.credentials))?;
    let base = creds.base_url_override.as_deref().unwrap_or(spec.base_url);
    let url = match (creds.base_url_override.as_deref(), spec.models_url) {
        (Some(_), _) => provider_catalog::models_url(base),
        (None, Some(explicit)) => explicit.to_string(),
        (None, None) => provider_catalog::models_url(base),
    };
    let headers = provider_catalog::provider_headers(spec, &creds).map_err(|e| e.to_string())?;
    let response = egress(state, &creds)?
        .get(&url)
        .headers(headers)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "the model list timed out".to_string()
            } else {
                scrub(&error.to_string(), &creds)
            }
        })?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!(
            "upstream answered {status}: {}",
            scrub(&body, &creds)
        ));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|error| format!("unreadable model list: {error}"))?;
    Ok(provider_catalog::parse_models(&body))
}
