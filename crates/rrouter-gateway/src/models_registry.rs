use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::HeaderMap;
use rrouter_auth::ProviderSpec;
use rrouter_core::{Error, Result};
use rrouter_router::catalog::ingest_providers;
use rrouter_router::ModelInfo;
use rrouter_store::{Connection, ModelRow, Store};
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::model_shapes::{
    Capabilities, Cost, FetchedModel, ModelItem, ReasoningSupport, TierRates,
};
use crate::provider_catalog;
use crate::state::AppState;

pub const SOURCE_CATALOG: &str = "catalog";
pub const SOURCE_SYNCED: &str = "synced";
pub const SOURCE_UPSTREAM: &str = "upstream";
pub const SOURCE_CUSTOM: &str = "custom";

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
pub const MODELS_DEV_URL_ENV: &str = "RROUTER_MODELS_DEV_URL";

pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 6 * 60 * 60;
pub const MIN_SYNC_INTERVAL_SECS: u64 = 300;
pub const SYNC_INTERVAL_ENV: &str = "RROUTER_MODEL_SYNC_INTERVAL_SECS";
const SYNC_BOOT_DELAY_SECS: u64 = 60;

static LAST_SYNC_AT: AtomicI64 = AtomicI64::new(0);
static LAST_SYNC_MODELS: AtomicUsize = AtomicUsize::new(0);
static LAST_SYNC_PROVIDERS: AtomicUsize = AtomicUsize::new(0);

impl ModelItem {
    fn new(provider: &str, id: &str, source: &str) -> Self {
        Self {
            reference: format!("{provider}/{id}"),
            provider: provider.to_string(),
            code: provider.to_string(),
            id: id.to_string(),
            display: None,
            context: None,
            max_output: None,
            capabilities: Capabilities::default(),
            capabilities_extra: None,
            effort: None,
            api_capabilities: None,
            reasoning: None,
            cost: None,
            source: source.to_string(),
            enabled: true,
            available: false,
            deprecated: rrouter_router::catalog::is_retired(provider, id),
        }
    }
}

fn source_rank(source: &str) -> u8 {
    match source {
        SOURCE_CUSTOM => 3,
        SOURCE_UPSTREAM => 2,
        SOURCE_SYNCED => 1,
        _ => 0,
    }
}

pub fn merge(
    catalog_rows: Vec<ModelInfo>,
    rows: &[ModelRow],
    disabled: &BTreeSet<String>,
    active_providers: &BTreeSet<String>,
) -> Vec<ModelItem> {
    let mut items: BTreeMap<(String, String), ModelItem> = BTreeMap::new();

    let donors: BTreeMap<(&str, &str), &ModelRow> = rows
        .iter()
        .filter(|row| row.source == SOURCE_SYNCED)
        .map(|row| ((row.provider.as_str(), row.model.as_str()), row))
        .collect();

    for info in catalog_rows {
        let mut item = ModelItem::new(&info.provider, &info.id, SOURCE_CATALOG);
        item.max_output = info.max_tokens;
        let vendor = rrouter_router::catalog::models_dev_provider(&info.provider);
        if let Some(donor) = donors.get(&(vendor, info.id.as_str())) {
            overlay(&mut item, donor);
        }
        items.insert((info.provider, info.id), item);
    }

    let mut ordered: Vec<&ModelRow> = rows.iter().collect();
    ordered.sort_by_key(|row| source_rank(&row.source));

    for row in ordered {
        if row.source == SOURCE_SYNCED {
            if let Some(item) = items.get_mut(&(row.provider.clone(), row.model.clone())) {
                overlay(item, row);
            }
            continue;
        }
        let key = (row.provider.clone(), row.model.clone());
        let item = match items.get_mut(&key) {
            Some(item) => item,
            None => items
                .entry(key)
                .or_insert_with(|| ModelItem::new(&row.provider, &row.model, &row.source)),
        };
        overlay(item, row);
        let keep = matches!(item.source.as_str(), SOURCE_CATALOG | SOURCE_CUSTOM);
        if !keep || row.source == SOURCE_CUSTOM {
            item.source = row.source.clone();
        }
    }

    let mut out: Vec<ModelItem> = items
        .into_values()
        .filter(|item| active_providers.contains(&item.provider))
        .map(|mut item| {
            item.enabled = !disabled.contains(&item.id);
            item.available = true;
            item.deprecated =
                item.deprecated || rrouter_router::catalog::is_retired(&item.provider, &item.id);
            if matches!(item.provider.as_str(), "anthropic" | "claude")
                && !item.deprecated
                && claude_reasoning_family(&item.id)
            {
                item.capabilities.reasoning = true;
            }
            item.reasoning = reasoning_support(&item);
            item
        })
        .collect();
    out.sort_by(|a, b| {
        a.provider
            .cmp(&b.provider)
            .then_with(|| a.deprecated.cmp(&b.deprecated))
            .then_with(|| rrouter_router::catalog::compare_newest(&a.id, &b.id))
    });
    out
}

fn overlay(item: &mut ModelItem, row: &ModelRow) {
    if row.display.is_some() {
        item.display = row.display.clone();
    }
    if row.context.is_some() {
        item.context = row.context;
    }
    if row.max_output.is_some() {
        item.max_output = row.max_output;
    }
    if row.cost.is_some() {
        item.cost = row.cost.as_ref().and_then(parse_cost);
    }
    item.capabilities.overlay(&row.caps);
    if let Some(extra) = row.caps.get("native").and_then(Value::as_object) {
        item.capabilities_extra
            .get_or_insert_with(Map::new)
            .extend(extra.clone());
    }
    if let Some(effort) = row.caps.get("effort").filter(|value| value.is_object()) {
        item.effort = Some(effort.clone());
    }
    if let Some(api) = row
        .caps
        .get("api_capabilities")
        .filter(|value| value.is_object())
    {
        item.api_capabilities = Some(api.clone());
    }
    if row.caps.get("deprecated").and_then(Value::as_bool) == Some(true) {
        item.deprecated = true;
    }
}

fn default_efforts(provider: &str) -> &'static [&'static str] {
    match provider {
        "openai" | "codex" | "github" => &["high", "medium", "low", "minimal"],
        "anthropic" | "claude" => &["high", "medium", "low"],
        "gemini" | "google" => &["high", "medium", "low"],
        "deepseek" => &["max", "high", "low"],
        "xai" | "grok" => &["high", "low"],
        "qwen" | "alibaba" => &["high", "medium", "low"],
        _ => &[],
    }
}

fn efforts_for_format(format: &str) -> &'static [&'static str] {
    match format {
        "openai" => &["high", "medium", "low", "minimal"],
        "claude-adaptive" | "claude-budget" => &["high", "medium", "low"],
        "gemini-level" => &["high", "medium", "low"],
        "deepseek" => &["max", "high", "low"],
        "qwen" | "zai" => &["high", "medium", "low"],
        _ => &[],
    }
}

fn claude_reasoning_family(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("claude-") else {
        return false;
    };
    let numbers: Vec<u32> = rest
        .split('-')
        .filter_map(|part| part.parse::<u32>().ok())
        .collect();
    matches!(numbers.as_slice(), [major, ..] if *major >= 4)
        || matches!(numbers.as_slice(), [3, minor, ..] if *minor >= 7)
}

fn reasoning_support(item: &ModelItem) -> Option<ReasoningSupport> {
    let native_levels: Vec<String> = item
        .effort
        .as_ref()
        .and_then(|effort| effort.get("supported_levels"))
        .and_then(Value::as_array)
        .map(|levels| {
            levels
                .iter()
                .filter_map(Value::as_str)
                .map(|level| level.trim().to_lowercase())
                .filter(|level| !level.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let inferred_claude = matches!(item.provider.as_str(), "anthropic" | "claude")
        && !item.deprecated
        && claude_reasoning_family(&item.id);
    let none_only = !native_levels.is_empty() && native_levels.iter().all(|level| level == "none");
    if none_only && !inferred_claude {
        return None;
    }
    if !item.capabilities.reasoning && native_levels.is_empty() && !inferred_claude {
        return None;
    }
    let levels = if native_levels.is_empty() {
        let native = item
            .capabilities_extra
            .as_ref()
            .and_then(|extra| extra.get("thinkingFormat"))
            .and_then(Value::as_str)
            .map(efforts_for_format)
            .unwrap_or(&[]);
        let levels = if native.is_empty() {
            default_efforts(&item.provider)
        } else {
            native
        };
        levels.iter().map(|level| (*level).to_string()).collect()
    } else {
        native_levels
    };
    let native_default = item
        .effort
        .as_ref()
        .and_then(|effort| effort.get("default_level"))
        .and_then(Value::as_str)
        .map(|level| level.trim().to_lowercase());
    let default_effort = native_default
        .filter(|level| levels.iter().any(|candidate| candidate == level))
        .or_else(|| {
            ["medium", "high"]
                .iter()
                .find_map(|wanted| {
                    levels
                        .iter()
                        .find(|level| level.as_str() == *wanted)
                        .cloned()
                })
                .or_else(|| levels.first().cloned())
        });
    let mandatory = item
        .capabilities_extra
        .as_ref()
        .and_then(|extra| extra.get("thinkingCanDisable"))
        .and_then(Value::as_bool)
        == Some(false);
    Some(ReasoningSupport {
        supported_efforts: (!levels.is_empty()).then_some(levels),
        default_effort,
        default_enabled: item
            .capabilities_extra
            .as_ref()
            .and_then(|extra| extra.get("reasoningDefaultEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true),
        supports_max_tokens: matches!(
            item.provider.as_str(),
            "anthropic" | "claude" | "gemini" | "google" | "qwen" | "alibaba"
        ),
        mandatory,
    })
}

fn parse_cost(value: &Value) -> Option<Cost> {
    let input = value.get("input").and_then(Value::as_f64)?;
    let output = value.get("output").and_then(Value::as_f64)?;
    Some(cost_from(value, input, output))
}

fn rates(value: &Value) -> Option<Cost> {
    if !value.is_object() {
        return None;
    }
    let rate = |key: &str| value.get(key).and_then(Value::as_f64);
    let (input, output) = (rate("input"), rate("output"));
    if input.is_none()
        && output.is_none()
        && rate("cache_read").is_none()
        && rate("cache_write").is_none()
        && rate("request").is_none()
    {
        return None;
    }
    Some(cost_from(
        value,
        input.unwrap_or(0.0),
        output.unwrap_or(0.0),
    ))
}

fn cost_from(value: &Value, input: f64, output: f64) -> Cost {
    let rate = |key: &str| value.get(key).and_then(Value::as_f64);
    let tiers: BTreeMap<String, TierRates> = value
        .get("tiers")
        .and_then(Value::as_object)
        .map(|tiers| {
            tiers
                .iter()
                .filter_map(|(name, tier)| {
                    let tier_rate = |key: &str| tier.get(key).and_then(Value::as_f64);
                    Some((
                        name.clone(),
                        TierRates {
                            input: tier_rate("input")?,
                            output: tier_rate("output")?,
                            cache_read: tier_rate("cache_read"),
                            cache_write: tier_rate("cache_write"),
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Cost {
        input,
        output,
        cache_read: rate("cache_read"),
        cache_write: rate("cache_write"),
        request: rate("request"),
        min_request: rate("min_request"),
        default_tier: value
            .get("default_tier")
            .and_then(Value::as_str)
            .map(str::to_string),
        tiers: (!tiers.is_empty()).then_some(tiers),
    }
}

fn bare_model<'a>(provider: &str, model: &'a str) -> &'a str {
    model
        .strip_prefix(provider)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(model)
}

fn best_cost(rows: &[rrouter_store::ModelCost], provider: &str) -> Option<Cost> {
    let mut best: Option<((u8, u8), Cost)> = None;
    for row in rows {
        let Some(cost) = rates(&row.cost) else {
            continue;
        };
        let key = (u8::from(row.provider == provider), source_rank(&row.source));
        let better = match best.as_ref() {
            Some((best_key, _)) => key > *best_key,
            None => true,
        };
        if better {
            best = Some((key, cost));
        }
    }
    best.map(|(_, cost)| cost)
}

pub fn cost_from_rows(
    rows: &[rrouter_store::ModelCost],
    provider: &str,
    usage: rrouter_core::Usage,
    tier: Option<&str>,
) -> u64 {
    best_cost(rows, provider).map_or(0, |cost| cost.micros(usage, tier))
}

pub async fn model_cost_cached(
    planner: &rrouter_router::Planner,
    store: &Store,
    provider: &str,
    model: &str,
) -> Option<Cost> {
    let config = match planner.config(store).await {
        Ok(config) => config,
        Err(e) => {
            tracing::warn!(error = %e, provider, model, "price lookup failed; waste cost counted as 0");
            return None;
        }
    };
    let vendor = rrouter_router::catalog::models_dev_provider(provider);
    let bare = bare_model(provider, model);
    let rows = match config.costs(store, bare, &[provider, vendor]).await {
        Ok(rows) if rows.is_empty() && bare != model => {
            match config.costs(store, model, &[provider, vendor]).await {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::warn!(error = %e, provider, model, "price lookup failed; waste cost counted as 0");
                    return None;
                }
            }
        }
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, provider, model, "price lookup failed; waste cost counted as 0");
            return None;
        }
    };
    best_cost(&rows, provider)
}

pub async fn cost_micros(
    store: &Store,
    provider: &str,
    model: &str,
    usage: rrouter_core::Usage,
    tier: Option<&str>,
) -> u64 {
    let vendor = rrouter_router::catalog::models_dev_provider(provider);
    let bare = bare_model(provider, model);
    let rows = match store.model_costs(bare, &[provider, vendor]).await {
        Ok(rows) if rows.is_empty() && bare != model => store
            .model_costs(model, &[provider, vendor])
            .await
            .unwrap_or_default(),
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, provider, model, "price lookup failed; cost recorded as 0");
            return 0;
        }
    };
    cost_from_rows(&rows, provider, usage, tier)
}

pub async fn cost_micros_cached(
    planner: &rrouter_router::Planner,
    store: &Store,
    provider: &str,
    model: &str,
    usage: rrouter_core::Usage,
    tier: Option<&str>,
) -> u64 {
    let config = match planner.config(store).await {
        Ok(config) => config,
        Err(e) => {
            tracing::warn!(error = %e, provider, model, "price snapshot failed; cost recorded as 0");
            return 0;
        }
    };
    let vendor = rrouter_router::catalog::models_dev_provider(provider);
    let bare = bare_model(provider, model);
    let rows = match config.costs(store, bare, &[provider, vendor]).await {
        Ok(rows) if rows.is_empty() && bare != model => {
            match config.costs(store, model, &[provider, vendor]).await {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::warn!(error = %e, provider, model, "price lookup failed; cost recorded as 0");
                    return 0;
                }
            }
        }
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, provider, model, "price lookup failed; cost recorded as 0");
            return 0;
        }
    };
    cost_from_rows(&rows, provider, usage, tier)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedEfforts {
    pub supported: Vec<String>,
    pub mandatory: bool,
}

pub fn published_efforts(caps: &Value) -> Option<PublishedEfforts> {
    let supported: Vec<String> = caps
        .pointer("/effort/supported_levels")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|level| level.trim().to_lowercase())
        .filter(|level| !level.is_empty())
        .collect();
    if supported.is_empty() {
        return None;
    }
    let mandatory = caps
        .pointer("/native/thinkingCanDisable")
        .and_then(Value::as_bool)
        == Some(false);
    Some(PublishedEfforts {
        supported,
        mandatory,
    })
}

pub async fn published_efforts_for(
    store: &Store,
    provider: &str,
    model: &str,
) -> Option<PublishedEfforts> {
    let caps = store
        .model_caps(provider, bare_model(provider, model))
        .await
        .ok()
        .flatten()?;
    published_efforts(&caps)
}

pub async fn published_efforts_cached(
    planner: &rrouter_router::Planner,
    store: &Store,
    provider: &str,
    model: &str,
) -> Option<PublishedEfforts> {
    let config = planner.config(store).await.ok()?;
    let caps = config
        .caps(store, provider, bare_model(provider, model))
        .await
        .ok()
        .flatten()?;
    published_efforts(&caps)
}

pub async fn list(state: &AppState) -> Result<Vec<ModelItem>> {
    let store = state.store.as_ref();
    let rows: Vec<ModelRow> = store
        .list_models()
        .await?
        .into_iter()
        .filter(|row| row.source == SOURCE_CUSTOM || state.provider_spec(&row.provider).is_some())
        .collect();
    let disabled: BTreeSet<String> = store.disabled_models().await?.into_iter().collect();
    let active_providers: BTreeSet<String> = store
        .list_connections(None)
        .await?
        .into_iter()
        .filter(|conn| conn.is_active)
        .map(|conn| conn.provider)
        .collect();
    let mut items = merge(state.catalog.all(), &rows, &disabled, &active_providers);
    for item in &mut items {
        item.code = state.provider_code(&item.provider);
    }
    Ok(items)
}

pub async fn count(state: &AppState) -> Result<usize> {
    let store = state.store.as_ref();
    let active_providers: HashSet<String> = store
        .list_connections(None)
        .await?
        .into_iter()
        .filter(|conn| conn.is_active)
        .map(|conn| conn.provider)
        .collect();
    if active_providers.is_empty() {
        return Ok(0);
    }
    let mut keys: HashSet<(String, String)> = HashSet::new();
    for info in state.catalog.all() {
        if active_providers.contains(&info.provider) {
            keys.insert((info.provider, info.id));
        }
    }
    for row in store.list_models().await? {
        if row.source == SOURCE_SYNCED || !active_providers.contains(&row.provider) {
            continue;
        }
        if row.source == SOURCE_CUSTOM || state.provider_spec(&row.provider).is_some() {
            keys.insert((row.provider, row.model));
        }
    }
    Ok(keys.len())
}

pub async fn item(state: &AppState, provider: &str, id: &str) -> Result<Option<ModelItem>> {
    let rows = state.store.list_models().await?;
    let Some(row) = rows
        .iter()
        .find(|r| r.provider == provider && r.model == id)
    else {
        return Ok(None);
    };
    let mut item = ModelItem::new(provider, id, &row.source);
    let vendor = rrouter_router::catalog::models_dev_provider(provider);
    if let Some(donor) = rows
        .iter()
        .find(|r| r.source == SOURCE_SYNCED && r.provider == vendor && r.model == id)
    {
        overlay(&mut item, donor);
    }
    overlay(&mut item, row);
    let disabled: BTreeSet<String> = state.store.disabled_models().await?.into_iter().collect();
    item.enabled = !disabled.contains(&item.id);
    item.available = state
        .store
        .list_connections(None)
        .await?
        .iter()
        .any(|c| c.is_active && c.provider == provider);
    item.deprecated = item.deprecated || rrouter_router::catalog::is_retired(provider, id);
    item.code = state.provider_code(provider);
    Ok(Some(item))
}

pub fn validate_models_dev(document: &Value) -> Result<(), String> {
    let Some(providers) = document.as_object() else {
        return Err("document is not a JSON object".to_string());
    };
    if providers.is_empty() {
        return Err("document lists no providers".to_string());
    }
    let mut models = 0usize;
    for (provider_id, provider) in providers {
        if provider_id.is_empty() {
            return Err("a provider has an empty id".to_string());
        }
        let Some(list) = provider.get("models").and_then(Value::as_object) else {
            return Err(format!("provider `{provider_id}` has no models object"));
        };
        for (model_id, entry) in list {
            if model_id.is_empty() {
                return Err(format!("provider `{provider_id}` has an empty model id"));
            }
            if !entry.is_object() {
                return Err(format!(
                    "provider `{provider_id}` model `{model_id}` is not an object"
                ));
            }
        }
        models += list.len();
    }
    if models == 0 {
        return Err("document lists no models".to_string());
    }
    Ok(())
}

pub fn models_dev_url() -> String {
    std::env::var(MODELS_DEV_URL_ENV)
        .ok()
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| MODELS_DEV_URL.to_string())
}

pub async fn download_models_dev(state: &AppState) -> Result<Vec<ModelRow>> {
    let response = state
        .http
        .get(models_dev_url())
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| Error::Transport(format!("models.dev: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Transport(format!("models.dev answered {status}")));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| Error::Transport(format!("models.dev body: {e}")))?;
    validate_models_dev(&value).map_err(|e| Error::Transport(format!("models.dev: {e}")))?;
    let rows = parse_models_dev(&value);
    if rows.is_empty() {
        return Err(Error::Transport(
            "models.dev: document has no model rows this build can route".to_string(),
        ));
    }
    Ok(rows)
}

pub fn parse_models_dev(document: &Value) -> Vec<ModelRow> {
    let Some(providers) = document.as_object() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (models_dev_id, provider) in providers {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut targets: Vec<&str> = ingest_providers(models_dev_id)
            .into_iter()
            .filter(|id| rrouter_auth::get(id).is_some())
            .collect();
        if rrouter_auth::get(models_dev_id).is_some() && !targets.contains(&models_dev_id.as_str())
        {
            targets.push(models_dev_id.as_str());
        }
        if targets.is_empty() {
            continue;
        }
        for (model_id, entry) in models {
            if model_id.is_empty() || !entry.is_object() {
                continue;
            }
            let object = entry.as_object().cloned().unwrap_or_default();
            for target in &targets {
                let facts = crate::model_shapes::normalize(&object);
                let (context, max_output) = (facts.context, facts.max_output);
                rows.push(ModelRow {
                    provider: (*target).to_string(),
                    model: model_id.clone(),
                    display: entry
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .filter(|name| !name.is_empty()),
                    context,
                    max_output,
                    caps: caps_from_models_dev(entry, facts),
                    cost: entry.get("cost").cloned().filter(|c| c.is_object()),
                    source: SOURCE_SYNCED.to_string(),
                    updated_at: 0,
                });
            }
        }
    }
    rows
}

fn caps_from_models_dev(entry: &Value, facts: crate::model_shapes::Facts) -> Value {
    let mut caps = facts.caps;
    if let Some(flag) = entry.get("deprecated").and_then(Value::as_bool) {
        caps.insert("deprecated".into(), Value::Bool(flag));
    }
    Value::Object(caps)
}

pub fn is_probe_usable_row(row: &ModelRow, dialect: rrouter_core::Dialect) -> bool {
    let Some(caps) = row.caps.as_object() else {
        return true;
    };
    if caps.get("chat_usable").and_then(Value::as_bool) == Some(false)
        || caps.get("usable").and_then(Value::as_bool) == Some(false)
        || caps.get("deprecated").and_then(Value::as_bool) == Some(true)
    {
        return false;
    }
    let model_type = caps.get("model_type").and_then(Value::as_str);
    let recommended_api = caps.get("recommended_api").and_then(Value::as_str);
    let apis: Vec<String> = caps
        .get("apis")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !provider_catalog::is_chat_usable(model_type, recommended_api, &apis) {
        return false;
    }
    if !apis.is_empty() {
        let supports_dialect = apis.iter().any(|api| {
            let lower = api.trim().to_ascii_lowercase();
            match dialect {
                rrouter_core::Dialect::OpenAiChat => {
                    matches!(
                        lower.as_str(),
                        "chat-completions" | "chat_completions" | "chat" | "openai"
                    )
                }
                rrouter_core::Dialect::OpenAiResponses => lower == "responses",
                rrouter_core::Dialect::AnthropicMessages => {
                    matches!(lower.as_str(), "messages" | "anthropic")
                }
                _ => provider_catalog::is_supported_api_name(&lower),
            }
        });
        if !supports_dialect {
            return false;
        }
    }
    true
}

pub fn cost_to_usd(cost: &Value, usd_per_unit: f64) -> Value {
    fn scale(value: &Value, factor: f64) -> Value {
        match value {
            Value::Number(n) => n
                .as_f64()
                .map_or_else(|| value.clone(), |v| Value::from(v * factor)),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, inner)| {
                        let keep = matches!(key.as_str(), "default_tier");
                        (
                            key.clone(),
                            if keep {
                                inner.clone()
                            } else {
                                scale(inner, factor)
                            },
                        )
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    if usd_per_unit == 1.0 {
        return cost.clone();
    }
    scale(cost, usd_per_unit)
}

pub async fn sync(state: &AppState) -> Result<(usize, usize, i64)> {
    match replace_synced_rows(state).await {
        Ok((models, providers, at)) => {
            crate::metrics::model_sync_ok(models, providers);
            Ok((models, providers, at))
        }
        Err(error) => {
            crate::metrics::model_sync_error();
            Err(error)
        }
    }
}

async fn replace_synced_rows(state: &AppState) -> Result<(usize, usize, i64)> {
    let rows = download_models_dev(state).await?;
    let store: &Store = state.store.as_ref();
    store.clear_models_by_source(SOURCE_SYNCED).await?;
    for row in &rows {
        store.upsert_model(row).await?;
    }
    let stored = store.list_models().await?;
    let synced: Vec<&ModelRow> = stored
        .iter()
        .filter(|row| row.source == SOURCE_SYNCED)
        .collect();
    let providers = synced
        .iter()
        .map(|row| row.provider.as_str())
        .collect::<BTreeSet<&str>>()
        .len();
    state.planner.invalidate_models();
    let at = crate::now_unix();
    LAST_SYNC_AT.store(at, Ordering::Relaxed);
    LAST_SYNC_MODELS.store(synced.len(), Ordering::Relaxed);
    LAST_SYNC_PROVIDERS.store(providers, Ordering::Relaxed);
    Ok((synced.len(), providers, at))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncStatus {
    pub models: usize,
    pub providers: usize,
    pub synced_at: i64,
    pub interval_secs: u64,
}

pub fn last_sync() -> SyncStatus {
    SyncStatus {
        models: LAST_SYNC_MODELS.load(Ordering::Relaxed),
        providers: LAST_SYNC_PROVIDERS.load(Ordering::Relaxed),
        synced_at: LAST_SYNC_AT.load(Ordering::Relaxed),
        interval_secs: sync_interval_secs(),
    }
}

pub fn sync_interval_secs() -> u64 {
    parse_sync_interval(std::env::var(SYNC_INTERVAL_ENV).ok().as_deref())
        .map_or(0, |interval| interval.as_secs())
}

fn parse_sync_interval(raw: Option<&str>) -> Option<Duration> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Some(Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS));
    };
    let Ok(secs) = raw.parse::<u64>() else {
        tracing::warn!(%raw, env = SYNC_INTERVAL_ENV, "model sync interval is not a number; using the default");
        return Some(Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS));
    };
    if secs == 0 {
        return None;
    }
    Some(Duration::from_secs(secs.max(MIN_SYNC_INTERVAL_SECS)))
}

pub fn spawn_daily_sync(state: std::sync::Arc<AppState>) -> Option<tokio::task::JoinHandle<()>> {
    let Some(interval) = parse_sync_interval(std::env::var(SYNC_INTERVAL_ENV).ok().as_deref())
    else {
        tracing::info!(env = SYNC_INTERVAL_ENV, "background model sync disabled");
        return None;
    };
    Some(tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(SYNC_BOOT_DELAY_SECS)).await;
        loop {
            if state
                .is_leader("model_sync", Duration::from_secs(300))
                .await
            {
                match sync(&state).await {
                    Ok((models, providers, at)) => {
                        tracing::info!(models, providers, at, "models.dev synced")
                    }
                    Err(error) => tracing::warn!(%error, "models.dev sync failed"),
                }
                let summary = refresh_all(&state).await;
                tracing::info!(
                    providers = summary.providers_fetched,
                    models = summary.total_models,
                    errors = summary.errors.len(),
                    "upstream models refreshed"
                );
            }
            tokio::time::sleep(interval).await;
        }
    }))
}

pub fn ollama_root(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    let root = [
        "/v1/chat/completions",
        "/chat/completions",
        "/v1",
        "/api/chat",
        "/api",
    ]
    .iter()
    .find_map(|suffix| trimmed.strip_suffix(suffix))
    .unwrap_or(trimmed);
    root.trim_end_matches('/').to_string()
}

pub fn parse_ollama_tags(body: &Value) -> Vec<FetchedModel> {
    let Some(entries) = body.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<FetchedModel> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let Some(id) = text("name").or_else(|| text("model")) else {
            continue;
        };
        if out.iter().any(|seen| seen.id == id) {
            continue;
        }
        let details = object.get("details").and_then(Value::as_object);
        let mut caps = Map::new();
        caps.insert("tools".to_string(), Value::Bool(true));
        caps.insert("local".to_string(), Value::Bool(true));
        if let Some(family) = details
            .and_then(|details| details.get("family"))
            .and_then(Value::as_str)
            .filter(|family| !family.is_empty())
        {
            caps.insert("family".to_string(), Value::String(family.to_string()));
        }
        if let Some(size) = details
            .and_then(|details| details.get("parameter_size"))
            .and_then(Value::as_str)
            .filter(|size| !size.is_empty())
        {
            caps.insert("parameters".to_string(), Value::String(size.to_string()));
        }
        out.push(FetchedModel {
            id,
            display: None,
            context: None,
            max_output: None,
            caps: Value::Object(caps),
            cost: None,
            model_type: None,
            recommended_api: None,
            apis: Vec::new(),
            chat_usable: true,
        });
    }
    out
}

pub fn parse_ollama_show(body: &Value) -> (Option<u32>, Option<u32>) {
    let Some(info) = body.get("model_info").and_then(Value::as_object) else {
        return (None, None);
    };
    let number = |value: &Value| {
        value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
    };
    let mut context = None;
    let mut output = None;
    for (key, value) in info {
        if context.is_none() && key.ends_with(".context_length") {
            context = number(value);
        }
        if output.is_none() && key.ends_with(".max_output_tokens") {
            output = number(value);
        }
    }
    (context, output)
}

pub async fn fetch_ollama(http: &reqwest::Client, base: &str) -> Result<Vec<FetchedModel>> {
    let root = ollama_root(base);
    let timeout = std::time::Duration::from_secs(15);
    let tags = http
        .get(format!("{root}/api/tags"))
        .timeout(timeout)
        .send()
        .await;
    let mut models = match tags {
        Ok(response) if response.status().is_success() => match response.json::<Value>().await {
            Ok(body) => parse_ollama_tags(&body),
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    };
    if models.is_empty() {
        let listed = http
            .get(provider_catalog::models_url(base))
            .timeout(timeout)
            .send()
            .await;
        if let Ok(response) = listed {
            if response.status().is_success() {
                if let Ok(body) = response.json::<Value>().await {
                    models = provider_catalog::parse_models(&body);
                }
            }
        }
    }
    models.truncate(provider_catalog::MAX_FETCHED_IDS);
    for model in &mut models {
        let probe = http
            .post(format!("{root}/api/show"))
            .timeout(timeout)
            .json(&serde_json::json!({ "model": model.id }))
            .send()
            .await;
        let Ok(response) = probe else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(body) = response.json::<Value>().await else {
            continue;
        };
        let (context, output) = parse_ollama_show(&body);
        if context.is_some() {
            model.context = context;
        }
        if output.is_some() {
            model.max_output = output;
        }
        if let Some(details) = body.get("details").and_then(Value::as_object) {
            if let (Some(caps), Some(parameters)) = (
                model.caps.as_object_mut(),
                details.get("parameter_size").and_then(Value::as_str),
            ) {
                if !parameters.is_empty() {
                    caps.insert(
                        "parameters".to_string(),
                        Value::String(parameters.to_string()),
                    );
                }
            }
        }
    }
    Ok(models)
}

const INITIAL_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

pub async fn initial_fetch(state: Arc<AppState>, id: Uuid) {
    let Ok(Some(conn)) = state.store.get_connection(id).await else {
        return;
    };
    let Some(spec) = state.provider_spec(&conn.provider) else {
        return;
    };
    if !provider_catalog::can_list(&conn.provider) {
        return;
    }
    if let Err(e) = fetch_upstream(&state, spec, &conn).await {
        tracing::debug!(provider = %conn.provider, error = %e, "initial model fetch failed");
    }
}

pub fn spawn_initial_fetch(state: Arc<AppState>, id: Uuid) -> tokio::task::JoinHandle<()> {
    tokio::spawn(initial_fetch(state, id))
}

pub async fn wait_initial_fetch_within(state: Arc<AppState>, id: Uuid, bound: std::time::Duration) {
    let handle = spawn_initial_fetch(state, id);
    if tokio::time::timeout(bound, handle).await.is_err() {
        tracing::debug!(
            connection = %id,
            "initial model fetch still running after the bound; detached"
        );
    }
}

pub async fn wait_initial_fetch(state: Arc<AppState>, id: Uuid) {
    wait_initial_fetch_within(state, id, INITIAL_FETCH_TIMEOUT).await;
}

#[derive(Debug, Clone, Serialize)]
pub struct FetchReport {
    pub provider: String,
    pub status: u16,
    pub count: usize,
    pub added: usize,
    pub data: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FetchedProvider {
    pub provider: String,
    pub status: u16,
    pub count: usize,
    pub added: usize,
}

impl From<FetchReport> for FetchedProvider {
    fn from(report: FetchReport) -> Self {
        Self {
            provider: report.provider,
            status: report.status,
            count: report.count,
            added: report.added,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FetchFailure {
    pub provider: String,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct FetchAllReport {
    pub fetched: Vec<FetchedProvider>,
    pub total_models: usize,
    pub providers_fetched: usize,
    pub errors: Vec<FetchFailure>,
}

pub async fn refresh_all(state: &AppState) -> FetchAllReport {
    let mut report = FetchAllReport::default();
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(error) => {
            report.errors.push(FetchFailure {
                provider: "all".to_string(),
                error: error.to_string(),
            });
            return report;
        }
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for conn in connections
        .iter()
        .filter(|conn| conn.is_active && provider_catalog::can_list(&conn.provider))
    {
        if !seen.insert(conn.provider.clone()) {
            continue;
        }
        match fetch_connection(state, conn).await {
            Ok(fetched) => {
                report.total_models += fetched.count;
                report.fetched.push(fetched.into());
            }
            Err(error) => report.errors.push(FetchFailure {
                provider: conn.provider.clone(),
                error: error.to_string(),
            }),
        }
    }
    report.providers_fetched = report.fetched.len();
    if !report.fetched.is_empty() {
        state.planner.invalidate_models();
    }
    report
}

pub async fn fetch_connection(
    state: &AppState,
    conn: &Connection,
) -> rrouter_core::Result<FetchReport> {
    let Some(spec) = state.provider_spec(&conn.provider) else {
        return Err(Error::BadRequest(format!(
            "unknown provider {}",
            conn.provider
        )));
    };
    if !provider_catalog::can_list(&conn.provider) {
        return Err(Error::BadRequest(format!(
            "{} has no model list endpoint; add models with POST /api/models/custom",
            conn.provider
        )));
    }
    fetch_upstream(state, spec, conn).await
}

pub async fn connection_for_provider(
    state: &AppState,
    provider: &str,
) -> rrouter_core::Result<Connection> {
    let connections = state.store.list_connections(Some(provider)).await?;
    let conn = connections
        .iter()
        .find(|conn| conn.is_active)
        .or_else(|| connections.first())
        .cloned();
    conn.ok_or_else(|| Error::NotFound(format!("connection for {provider}")))
}

async fn fetch_upstream(
    state: &AppState,
    spec: &'static ProviderSpec,
    conn: &Connection,
) -> rrouter_core::Result<FetchReport> {
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, conn.id, |creds| {
            state.http_for(creds)
        })
        .await?;
    let http = state.http_for(&creds)?;

    if spec.id == rrouter_auth::antigravity::PROVIDER_ID {
        let project = rrouter_auth::antigravity::project_id(&creds).ok_or_else(|| {
            Error::BadRequest(
                "google-antigravity connection is missing credentials.extra.project_id".into(),
            )
        })?;
        let token = creds
            .access_token
            .as_deref()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                Error::Unauthorized("google-antigravity connection has no access token".to_string())
            })?;
        let (status, models) = fetch_cca_models(
            &http,
            &rrouter_auth::antigravity::prod_base(),
            token,
            project,
        )
        .await?;
        let items = models
            .into_iter()
            .map(|model| FetchedModel {
                id: model.id,
                display: model.display,
                context: None,
                max_output: None,
                caps: Value::Object(Map::new()),
                cost: None,
                model_type: None,
                recommended_api: None,
                apis: Vec::new(),
                chat_usable: true,
            })
            .collect();
        return store_fetched(state, conn, status, items).await;
    }

    if spec.id == rrouter_auth::qoder::PROVIDER_ID {
        let signer = rrouter_auth::qoder::resolve(&http, &creds).await?;
        let base = creds
            .base_url_override
            .as_deref()
            .unwrap_or_else(|| rrouter_translate::qoder::base_for(&signer.token))
            .trim_end_matches('/')
            .to_string();
        let catalog = rrouter_auth::qoder::catalog(&http, &signer, &base).await?;
        let items = catalog
            .entries()
            .map(|(key, block)| FetchedModel {
                id: key.to_string(),
                display: block
                    .get("display_name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .filter(|name| !name.is_empty()),
                context: block
                    .get("max_input_tokens")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                max_output: block
                    .get("max_output_tokens")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                caps: json!({
                    "vision": block.get("is_vl").and_then(Value::as_bool).unwrap_or(false),
                    "reasoning": block.get("is_reasoning").and_then(Value::as_bool).unwrap_or(false),
                    "tools": true,
                }),
                cost: None,
                model_type: None,
                recommended_api: None,
                apis: Vec::new(),
                chat_usable: true,
            })
            .collect();
        return store_fetched(state, conn, 200, items).await;
    }

    let base = creds.base_url_override.as_deref().unwrap_or(spec.base_url);
    if conn.provider == "ollama" {
        let items = fetch_ollama(&http, base).await?;
        let stored = store_fetched(state, conn, 200, items).await?;
        state.planner.invalidate_models();
        return Ok(stored);
    }
    let mut url = match (creds.base_url_override.as_deref(), spec.models_url) {
        (Some(_), _) => provider_catalog::models_url(base),
        (None, Some(explicit)) => explicit.to_string(),
        (None, None) => provider_catalog::models_url(base),
    };
    if matches!(conn.provider.as_str(), "claude" | "anthropic") && !url.contains('?') {
        url.push_str("?limit=1000");
    }
    let headers = provider_headers(spec, &creds)?;
    let response = http
        .get(&url)
        .headers(headers)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(transport_error)?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let body: String = response
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(512)
            .collect();
        return Err(Error::Upstream {
            provider: conn.provider.clone(),
            status,
            body,
            payload: None,
        });
    }
    let body: Value = response.json().await.map_err(transport_error)?;
    store_fetched(state, conn, status, provider_catalog::parse_models(&body)).await
}

async fn fetch_cca_models(
    http: &reqwest::Client,
    base: &str,
    access_token: &str,
    project: &str,
) -> rrouter_core::Result<(u16, Vec<rrouter_auth::antigravity::AvailableModel>)> {
    let url = format!(
        "{}{}",
        base.trim_end_matches('/'),
        rrouter_auth::antigravity::FETCH_MODELS_PATH
    );
    let response = http
        .post(&url)
        .bearer_auth(access_token)
        .header("accept", "application/json")
        .header("user-agent", rrouter_translate::google_cca::user_agent())
        .header(
            "x-goog-api-client",
            rrouter_translate::google_cca::CLIENT_HEADER,
        )
        .json(&json!({ "project": project }))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(transport_error)?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let body: String = response
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(512)
            .collect();
        return Err(Error::Upstream {
            provider: rrouter_auth::antigravity::PROVIDER_ID.to_string(),
            status,
            body,
            payload: None,
        });
    }
    let body: Value = response.json().await.map_err(transport_error)?;
    Ok((status, rrouter_auth::antigravity::available_models(&body)))
}

async fn store_fetched(
    state: &AppState,
    conn: &Connection,
    status: u16,
    mut items: Vec<FetchedModel>,
) -> rrouter_core::Result<FetchReport> {
    items.truncate(provider_catalog::MAX_FETCHED_IDS);

    let known: BTreeSet<(String, String)> = state
        .store
        .list_models()
        .await?
        .into_iter()
        .map(|row| (row.provider, row.model))
        .collect();
    let added = items
        .iter()
        .filter(|item| !known.contains(&(conn.provider.clone(), item.id.clone())))
        .count();
    let usd_per_unit = state
        .store
        .provider_profile(&conn.provider)
        .await?
        .map_or(1.0, |profile| profile.usd_rate);
    for item in &items {
        state
            .store
            .upsert_model(&ModelRow {
                provider: conn.provider.clone(),
                model: item.id.clone(),
                display: item.display.clone(),
                context: item.context,
                max_output: item.max_output,
                caps: item.caps.clone(),
                cost: item
                    .cost
                    .as_ref()
                    .map(|cost| cost_to_usd(cost, usd_per_unit)),
                source: SOURCE_UPSTREAM.to_string(),
                updated_at: 0,
            })
            .await?;
    }
    let keep: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    state
        .store
        .prune_upstream_models(&conn.provider, &keep)
        .await?;
    let ids: Vec<String> = items.into_iter().map(|item| item.id).collect();
    Ok(FetchReport {
        provider: conn.provider.clone(),
        status,
        count: ids.len(),
        added,
        data: ids,
    })
}

fn provider_headers(
    spec: &ProviderSpec,
    creds: &rrouter_auth::Credentials,
) -> rrouter_core::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in rrouter_auth::build_headers(spec, creds)? {
        if let (Ok(name), Ok(value)) = (
            axum::http::header::HeaderName::from_bytes(name.as_bytes()),
            axum::http::header::HeaderValue::from_str(&value),
        ) {
            headers.append(name, value);
        }
    }
    Ok(headers)
}

fn transport_error(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(e.to_string())
    } else {
        Error::Transport(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn cca_fetch_posts_the_project_and_parses_the_catalogue() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1internal:fetchAvailableModels"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer at-antigravity",
            ))
            .and(wiremock::matchers::header(
                "user-agent",
                rrouter_translate::google_cca::user_agent(),
            ))
            .and(wiremock::matchers::body_json(json!({"project": "proj-1"})))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "models": {
                    "gemini-3-pro": {
                        "displayName": "Gemini 3 Pro",
                        "quotaInfo": {"remainingFraction": 0.75}
                    },
                    "gemini-2.5-flash": {"displayName": "Gemini 2.5 Flash"}
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let (status, models) = fetch_cca_models(
            &reqwest::Client::new(),
            &server.uri(),
            "at-antigravity",
            "proj-1",
        )
        .await
        .expect("catalogue");
        assert_eq!(status, 200);
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, vec!["gemini-2.5-flash", "gemini-3-pro"]);
        assert_eq!(
            models[1].display.as_deref(),
            Some("Gemini 3 Pro"),
            "displayName is carried into the upstream row"
        );
    }

    #[tokio::test]
    async fn cca_fetch_reports_upstream_rejection() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1internal:fetchAvailableModels"))
            .respond_with(
                wiremock::ResponseTemplate::new(403)
                    .set_body_json(json!({"error": {"message": "denied"}})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let err = fetch_cca_models(
            &reqwest::Client::new(),
            &server.uri(),
            "at-secret",
            "proj-1",
        )
        .await
        .expect_err("rejected");
        assert!(
            matches!(err, Error::Upstream { status: 403, .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("at-secret"), "{err}");
    }

    fn test_state(store: Arc<rrouter_store::Store>) -> Arc<AppState> {
        let config = crate::config::Config::resolve(&|_| None, None)
            .expect("default config")
            .config;
        let data_dir = std::env::temp_dir().join(format!("rrouter-models-test-{}", Uuid::new_v4()));
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .expect("http");
        Arc::new(AppState {
            store,
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(http.clone())),
            planner: std::sync::Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            http,
            proxy_clients: Default::default(),
            rtk_watermarks: Default::default(),
            config: crate::config::ConfigSnapshot::from(config),
            started: std::time::Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: Default::default(),
            envelope_drops: Default::default(),
            providers: Default::default(),
            concurrency: std::sync::RwLock::new(None),
            auth: crate::auth::Auth::load(&data_dir, false),
        })
    }

    #[tokio::test]
    async fn store_fetched_persists_live_pricing_and_keeps_unpriced_providers_unchanged() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = test_state(Arc::clone(&store));
        let conn = store
            .create_connection(
                "opencode",
                "api_key",
                rrouter_auth::Credentials::default(),
                None,
            )
            .await
            .expect("opencode connection");

        store
            .upsert_model(&ModelRow {
                provider: "opencode".into(),
                model: "legacy-synced".into(),
                display: None,
                context: None,
                max_output: None,
                caps: json!({}),
                cost: Some(json!({"input": 2.0, "output": 8.0})),
                source: SOURCE_SYNCED.into(),
                updated_at: 0,
            })
            .await
            .expect("seed synced");

        let body = json!({
            "data": [
                {
                    "id": "big-pickle",
                    "name": "Big Pickle",
                    "recommended_api": "chat-completions",
                    "api": {
                        "chat-completions": { "base_url": "https://opencode.ai/inference/openai/v1" }
                    },
                    "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } }
                },
                {
                    "id": "jev-1.13-free",
                    "name": "Jev 1.13 Free",
                    "type": "decision",
                    "recommended_api": "systemone",
                    "api": {
                        "systemone": { "base_url": "https://opencode.ai/inference/systemone/v1" }
                    },
                    "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } }
                },
                {
                    "id": "legacy-synced"
                }
            ]
        });
        let parsed = provider_catalog::parse_models(&body);
        store_fetched(&state, &conn, 200, parsed)
            .await
            .expect("store fetched");

        let rows = store.list_models().await.expect("list");
        let by_id = |id: &str| {
            rows.iter()
                .find(|r| r.provider == "opencode" && r.model == id)
                .expect("stored row")
        };

        let pickle = by_id("big-pickle");
        assert_eq!(pickle.cost, Some(json!({"input": 0.0, "output": 0.0})));
        assert!(is_probe_usable_row(
            pickle,
            rrouter_core::Dialect::OpenAiChat
        ));

        let jev = by_id("jev-1.13-free");
        assert_eq!(jev.cost, Some(json!({"input": 0.0, "output": 0.0})));
        assert_eq!(jev.caps["chat_usable"], false);
        assert!(!is_probe_usable_row(jev, rrouter_core::Dialect::OpenAiChat));

        let legacy = by_id("legacy-synced");
        assert_eq!(
            legacy.cost,
            Some(json!({"input": 2.0, "output": 8.0})),
            "unpriced upstream entry preserves existing synced price"
        );
    }

    #[tokio::test]
    async fn store_fetched_removes_upstream_models_the_provider_dropped() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = test_state(Arc::clone(&store));
        let conn = store
            .create_connection(
                "opencode",
                "api_key",
                rrouter_auth::Credentials::default(),
                None,
            )
            .await
            .expect("opencode connection");
        let seed = |provider: &str, model: &str, source: &str| ModelRow {
            provider: provider.into(),
            model: model.into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: source.into(),
            updated_at: 0,
        };
        for row in [
            seed("opencode", "keep", SOURCE_UPSTREAM),
            seed("opencode", "gone", SOURCE_UPSTREAM),
            seed("opencode", "pinned", SOURCE_CUSTOM),
            seed("opencode", "synced", SOURCE_SYNCED),
            seed("openai", "gone", SOURCE_UPSTREAM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        let fetched = provider_catalog::parse_models(&json!({
            "data": [{ "id": "keep" }, { "id": "fresh" }]
        }));
        store_fetched(&state, &conn, 200, fetched)
            .await
            .expect("store fetched");

        let rows = store.list_models().await.expect("list");
        let models: Vec<(String, String)> = rows
            .into_iter()
            .map(|row| (row.provider, row.model))
            .collect();
        assert!(models.contains(&("opencode".into(), "keep".into())));
        assert!(models.contains(&("opencode".into(), "fresh".into())));
        assert!(
            models.contains(&("opencode".into(), "pinned".into())),
            "custom rows survive: {models:?}"
        );
        assert!(
            models.contains(&("opencode".into(), "synced".into())),
            "synced rows survive: {models:?}"
        );
        assert!(
            models.contains(&("openai".into(), "gone".into())),
            "other providers survive: {models:?}"
        );
        assert!(
            !models.contains(&("opencode".into(), "gone".into())),
            "dropped upstream row removed: {models:?}"
        );
    }

    #[tokio::test]
    async fn store_fetched_empty_list_keeps_existing_upstream_models() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = test_state(Arc::clone(&store));
        let conn = store
            .create_connection(
                "opencode",
                "api_key",
                rrouter_auth::Credentials::default(),
                None,
            )
            .await
            .expect("opencode connection");
        store
            .upsert_model(&ModelRow {
                provider: "opencode".into(),
                model: "kept".into(),
                display: None,
                context: None,
                max_output: None,
                caps: json!({}),
                cost: None,
                source: SOURCE_UPSTREAM.into(),
                updated_at: 0,
            })
            .await
            .expect("seed");
        store_fetched(&state, &conn, 200, Vec::new())
            .await
            .expect("store fetched");
        let rows = store.list_models().await.expect("list");
        assert!(
            rows.iter()
                .any(|row| row.provider == "opencode" && row.model == "kept"),
            "an empty fetch must not wipe the provider's models: {rows:?}"
        );
    }

    #[tokio::test]
    async fn fetch_all_with_no_connections_reports_an_empty_clean_summary() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = test_state(Arc::clone(&store));
        let summary = refresh_all(&state).await;
        assert_eq!(summary.providers_fetched, 0);
        assert_eq!(summary.total_models, 0);
        assert!(summary.fetched.is_empty());
        assert!(summary.errors.is_empty());
    }

    #[tokio::test]
    async fn fetch_all_skips_paused_and_unlistable_connections() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = test_state(Arc::clone(&store));
        let conn = store
            .create_connection(
                "claude",
                "api_key",
                rrouter_auth::Credentials::default(),
                None,
            )
            .await
            .expect("connection");
        store
            .set_connection_active(conn.id, false)
            .await
            .expect("pause");
        let summary = refresh_all(&state).await;
        assert_eq!(summary.providers_fetched, 0);
        assert!(summary.fetched.is_empty());
        assert!(
            summary.errors.is_empty(),
            "paused connections are not errors"
        );

        let codex = store
            .create_connection("codex", "oauth", rrouter_auth::Credentials::default(), None)
            .await
            .expect("codex connection");
        assert!(codex.is_active);
        let summary = refresh_all(&state).await;
        assert!(
            summary.fetched.is_empty(),
            "codex exposes no plain model list"
        );
        assert!(summary.errors.is_empty());
    }

    #[test]
    fn merge_orders_newest_first_and_deprecated_last() {
        let catalog = rrouter_router::Catalog::builtin();
        let rows = vec![ModelRow {
            provider: "claude".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({"deprecated": true}),
            cost: None,
            source: SOURCE_SYNCED.to_string(),
            updated_at: 0,
        }];
        let active: BTreeSet<String> = ["claude".to_string()].into_iter().collect();
        let items = merge(catalog.all(), &rows, &BTreeSet::new(), &active);
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "claude-haiku-4-5",
                "claude-opus-4-1",
                "claude-sonnet-4",
                "claude-sonnet-4-5",
            ],
            "newest first; the deprecated row sorts last"
        );
        assert!(items.last().expect("row").deprecated);
        assert!(!items[0].deprecated);
    }

    #[test]
    fn claude_upstream_models_infer_thinking_levels() {
        let model = ModelItem::new("claude", "claude-haiku-5-5", SOURCE_UPSTREAM);
        let support = reasoning_support(&model).expect("Claude 5 levels");
        assert_eq!(
            support.supported_efforts,
            Some(vec![
                "high".to_string(),
                "medium".to_string(),
                "low".to_string()
            ])
        );
        assert_eq!(support.default_effort.as_deref(), Some("medium"));
        assert!(support.supports_max_tokens);

        let old = ModelItem::new("claude", "claude-3-5-sonnet", SOURCE_UPSTREAM);
        assert!(reasoning_support(&old).is_none());
    }

    #[test]
    fn models_dev_document_must_carry_models() {
        let empty = json!({});
        assert!(validate_models_dev(&empty)
            .expect_err("no providers")
            .contains("no providers"));

        let without_models = json!({"openai": {"id": "openai", "name": "OpenAI"}});
        assert!(validate_models_dev(&without_models)
            .expect_err("provider without models")
            .contains("no models object"));

        let all_empty_ids = json!({"openai": {"models": {"": {"name": "ghost"}}}});
        assert!(validate_models_dev(&all_empty_ids)
            .expect_err("empty model id")
            .contains("empty model id"));

        let not_an_object = json!({"openai": {"models": {"gpt-5": "gpt-5"}}});
        assert!(validate_models_dev(&not_an_object)
            .expect_err("model entry is a string")
            .contains("is not an object"));

        let not_a_document = json!([{"models": {}}]);
        assert!(validate_models_dev(&not_a_document).is_err());
    }

    #[test]
    fn models_dev_document_with_providers_and_models_validates() {
        let document = json!({
            "openai": {"id": "openai", "models": {"gpt-5": {"name": "GPT-5"}}},
            "unrouted-vendor": {"id": "unrouted-vendor", "models": {"m": {}}}
        });
        assert_eq!(validate_models_dev(&document), Ok(()));
    }

    #[test]
    fn cost_in_micro_usd_is_exact_for_mixed_cache_tokens() {
        let cost = parse_cost(&json!({
            "input": 3.0, "output": 12.0, "cache_read": 0.3, "cache_write": 3.75
        }))
        .expect("published price");
        let usage = rrouter_core::Usage {
            input_tokens: 1_000,
            output_tokens: 500,
            cache_read_tokens: 2_000,
            cache_write_tokens: 300,
            reasoning_tokens: 0,
        };
        assert_eq!(
            cost.micros(usage, None),
            10_725,
            "micro-USD, no rounding loss"
        );

        let partial = rates(&json!({"input": 2.0, "output": 4.0})).expect("price");
        assert_eq!(
            partial.micros(
                rrouter_core::Usage {
                    input_tokens: 10,
                    output_tokens: 10,
                    cache_read_tokens: 1_000,
                    cache_write_tokens: 1_000,
                    reasoning_tokens: 0,
                },
                None
            ),
            60
        );
        let output_only = rates(&json!({"output": 10.0})).expect("partial price");
        assert_eq!(
            output_only.micros(
                rrouter_core::Usage {
                    input_tokens: 1_000,
                    output_tokens: 2,
                    ..Default::default()
                },
                None
            ),
            20
        );
        assert!(rates(&json!({})).is_none());
        assert!(rates(&Value::Null).is_none());
    }

    #[test]
    fn cost_rounds_to_the_nearest_micro_usd() {
        let cost = rates(&json!({"input": 2.5, "output": 0.0})).expect("price");
        assert_eq!(
            cost.micros(
                rrouter_core::Usage {
                    input_tokens: 7,
                    ..Default::default()
                },
                None
            ),
            18
        );
        assert_eq!(cost.micros(rrouter_core::Usage::default(), None), 0);
    }

    #[tokio::test]
    async fn price_lookup_prefers_the_provider_row_then_the_best_source() {
        let store = Store::open_in_memory().expect("store");
        let row = |provider: &str, model: &str, source: &str, cost: Value| ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: Some(cost),
            source: source.to_string(),
            updated_at: 0,
        };
        let usage = rrouter_core::Usage {
            input_tokens: 1_000,
            ..Default::default()
        };
        store
            .upsert_model(&row(
                "openai",
                "gpt-priced",
                SOURCE_SYNCED,
                json!({"input": 1.0, "output": 2.0}),
            ))
            .await
            .expect("synced row");
        assert_eq!(
            cost_micros(&store, "openai", "gpt-priced", usage, None).await,
            1_000
        );
        assert_eq!(
            cost_micros(&store, "codex", "gpt-priced", usage, None).await,
            1_000,
            "codex prices from the openai catalog row it mirrors"
        );

        store
            .upsert_model(&row(
                "openai",
                "gpt-priced",
                SOURCE_CUSTOM,
                json!({"input": 4.0, "output": 8.0}),
            ))
            .await
            .expect("custom row");
        assert_eq!(
            cost_micros(&store, "openai", "gpt-priced", usage, None).await,
            4_000
        );

        assert_eq!(
            cost_micros(&store, "openai", "unpriced", usage, None).await,
            0
        );
    }

    #[tokio::test]
    async fn a_ref_prices_like_its_bare_id() {
        let store = Store::open_in_memory().expect("store");
        store
            .upsert_model(&ModelRow {
                provider: "claude".into(),
                model: "claude-haiku-4-5".into(),
                display: None,
                context: None,
                max_output: None,
                caps: json!({}),
                cost: Some(json!({"input": 1.0, "output": 5.0})),
                source: SOURCE_UPSTREAM.into(),
                updated_at: 0,
            })
            .await
            .expect("row");
        let usage = rrouter_core::Usage {
            input_tokens: 8,
            output_tokens: 4,
            ..Default::default()
        };
        assert_eq!(
            cost_micros(&store, "claude", "claude/claude-haiku-4-5", usage, None).await,
            28,
            "8 in at $1/M + 4 out at $5/M"
        );
        assert_eq!(
            cost_micros(&store, "claude", "claude-haiku-4-5", usage, None).await,
            28
        );
    }

    #[test]
    fn parse_models_reads_opencode_cost_and_flags_non_chat_systemone() {
        let body = json!({
            "object": "list",
            "data": [
                {
                    "id": "big-pickle",
                    "name": "Big Pickle",
                    "recommended_api": "chat-completions",
                    "api": {
                        "chat-completions": {
                            "base_url": "https://opencode.ai/inference/openai/v1"
                        }
                    },
                    "cost": {
                        "text": {
                            "input": { "price": 0 },
                            "output": { "price": 0 }
                        }
                    }
                },
                {
                    "id": "jev-1.13-free",
                    "name": "Jev 1.13 Free",
                    "type": "decision",
                    "recommended_api": "systemone",
                    "api": {
                        "systemone": {
                            "base_url": "https://opencode.ai/inference/systemone/v1"
                        }
                    },
                    "cost": {
                        "text": {
                            "input": { "price": 0 },
                            "output": { "price": 0 }
                        }
                    }
                },
                {
                    "id": "claude-sonnet-4-5",
                    "recommended_api": "chat-completions",
                    "api": {
                        "chat-completions": {
                            "base_url": "https://opencode.ai/inference/openai/v1"
                        }
                    },
                    "cost": {
                        "text": {
                            "input": { "price": 3.0 },
                            "output": { "price": 15.0 },
                            "cache_read": { "price": 0.3 }
                        }
                    }
                }
            ]
        });

        let parsed = provider_catalog::parse_models(&body);
        assert_eq!(parsed.len(), 3);

        let pickle = &parsed[0];
        assert_eq!(pickle.id, "big-pickle");
        assert!(pickle.chat_usable);
        assert_eq!(pickle.recommended_api.as_deref(), Some("chat-completions"));
        assert_eq!(pickle.apis, vec!["chat-completions"]);
        let pickle_cost = parse_cost(pickle.cost.as_ref().expect("zero cost")).expect("valid cost");
        assert_eq!(pickle_cost.input, 0.0);
        assert_eq!(pickle_cost.output, 0.0);

        let jev = &parsed[1];
        assert_eq!(jev.id, "jev-1.13-free");
        assert!(!jev.chat_usable, "systemone decision model is not chat");
        assert_eq!(jev.model_type.as_deref(), Some("decision"));
        assert_eq!(jev.recommended_api.as_deref(), Some("systemone"));
        assert_eq!(jev.apis, vec!["systemone"]);
        assert_eq!(jev.caps["chat_usable"], false);
        let jev_cost = parse_cost(jev.cost.as_ref().expect("zero cost")).expect("valid cost");
        assert_eq!(jev_cost.input, 0.0);
        assert_eq!(jev_cost.output, 0.0);

        let sonnet = &parsed[2];
        assert!(sonnet.chat_usable);
        let sonnet_cost =
            parse_cost(sonnet.cost.as_ref().expect("paid cost")).expect("valid paid cost");
        assert_eq!(sonnet_cost.input, 3.0);
        assert_eq!(sonnet_cost.output, 15.0);
        assert_eq!(sonnet_cost.cache_read, Some(0.3));
    }

    #[test]
    fn parse_models_reads_openrouter_string_pricing() {
        let body = json!({
            "data": [
                {
                    "id": "deepseek/deepseek-r1:free",
                    "name": "DeepSeek R1 (free)",
                    "pricing": { "prompt": "0", "completion": "0" }
                },
                {
                    "id": "anthropic/claude-3.5-sonnet",
                    "pricing": {
                        "prompt": "0.000003",
                        "completion": "0.000015",
                        "input_cache_read": "0.0000003"
                    }
                },
                {
                    "id": "openrouter/auto",
                    "pricing": { "prompt": "-1", "completion": "-1" }
                },
                {
                    "id": "plain-no-pricing"
                }
            ]
        });

        let parsed = provider_catalog::parse_models(&body);
        assert_eq!(parsed.len(), 4);

        let free_cost =
            parse_cost(parsed[0].cost.as_ref().expect("free cost")).expect("valid free cost");
        assert_eq!(free_cost.input, 0.0);
        assert_eq!(free_cost.output, 0.0);
        assert!(parsed[0].chat_usable);

        let paid_cost =
            parse_cost(parsed[1].cost.as_ref().expect("paid cost")).expect("valid paid cost");
        assert_eq!(paid_cost.input, 3.0);
        assert_eq!(paid_cost.output, 15.0);
        assert_eq!(paid_cost.cache_read, Some(0.3));

        assert_eq!(parsed[2].cost, None, "negative sentinel is unknown price");
        assert_eq!(parsed[3].cost, None, "provider without pricing stays None");
    }

    const VND_PER_USD: f64 = 26000.0;

    fn vilao_models() -> Vec<FetchedModel> {
        provider_catalog::parse_models(&json!({"data": [
            {
                "id": "deepseek-ai/deepseek-v4.1-flash-1017",
                "model_options": {"supports_reasoning": true, "supports_tools": true, "supports_vision": true},
                "model_type": "text",
                "price_per_input_token": 0, "price_per_output_token": 0,
                "cached_input_price": 0, "cache_creation_price": 0,
                "price_per_request": 7, "min_price_per_request": 0,
                "pricing_mode": "request"
            },
            {
                "id": "deepseek-v4.1-flash",
                "model_options": {"supports_reasoning": false, "supports_tools": true, "supports_vision": false},
                "cached_input_price": 121.5, "cache_creation_price": 0,
                "price_per_input_token": 303.75, "price_per_output_token": 1215,
                "price_per_request": 0, "min_price_per_request": 3,
                "pricing_mode": "token"
            }
        ]}))
    }

    #[test]
    fn vilao_request_mode_entry_reads_caps_and_a_flat_usd_price() {
        let models = vilao_models();
        let model = &models[0];
        assert_eq!(model.caps["vision"], true);
        assert_eq!(model.caps["tools"], true);
        assert_eq!(model.caps["reasoning"], true);
        let usd = cost_to_usd(model.cost.as_ref().expect("cost"), 1.0 / VND_PER_USD);
        let cost = parse_cost(&usd).expect("cost shape");
        assert_eq!(cost.input, 0.0);
        let request = cost.request.expect("request price");
        assert!((request - 7.0 / VND_PER_USD).abs() < 1e-12, "{request}");
        assert_eq!(cost.min_request, None);
    }

    #[test]
    fn vilao_token_mode_entry_reads_caps_and_usd_per_million() {
        let models = vilao_models();
        let model = &models[1];
        assert_eq!(model.caps["vision"], false);
        assert_eq!(model.caps["reasoning"], false);
        let usd = cost_to_usd(model.cost.as_ref().expect("cost"), 1.0 / VND_PER_USD);
        let cost = parse_cost(&usd).expect("cost shape");
        assert!((cost.input - 303.75 / VND_PER_USD).abs() < 1e-9);
        assert!((cost.output - 1215.0 / VND_PER_USD).abs() < 1e-9);
        assert!((cost.cache_read.expect("cache read") - 121.5 / VND_PER_USD).abs() < 1e-9);
        assert!((cost.min_request.expect("floor") - 3.0 / VND_PER_USD).abs() < 1e-12);
        assert_eq!(cost.request, None);
    }

    #[test]
    fn cost_to_usd_at_rate_one_is_the_identity() {
        let cost = json!({"input": 3.0, "output": 15.0, "default_tier": "flex"});
        assert_eq!(cost_to_usd(&cost, 1.0), cost);
        let scaled = cost_to_usd(&cost, 0.5);
        assert_eq!(scaled["input"], 1.5);
        assert_eq!(scaled["default_tier"], "flex");
    }

    #[test]
    fn request_mode_charges_the_flat_price_once_per_call() {
        let cost =
            parse_cost(&json!({"input": 0.0, "output": 0.0, "request": 0.00027})).expect("cost");
        let usage = rrouter_core::Usage {
            input_tokens: 5_000,
            output_tokens: 300,
            ..Default::default()
        };
        assert_eq!(cost.micros(usage, None), 270);
        assert_eq!(cost.micros(rrouter_core::Usage::default(), None), 0);
    }

    #[test]
    fn token_mode_floor_lifts_a_cheap_call_and_leaves_a_dear_one() {
        let cost =
            parse_cost(&json!({"input": 1.0, "output": 2.0, "min_request": 0.0001})).expect("cost");
        let cheap = rrouter_core::Usage {
            input_tokens: 10,
            output_tokens: 10,
            ..Default::default()
        };
        assert_eq!(cost.micros(cheap, None), 100, "floor of $0.0001");
        let dear = rrouter_core::Usage {
            input_tokens: 1_000_000,
            ..Default::default()
        };
        assert_eq!(cost.micros(dear, None), 1_000_000);
    }

    fn sail(tiers: serde_json::Value, listed: serde_json::Value) -> FetchedModel {
        provider_catalog::parse_models(&json!([{
            "id": "deepseek-ai/DeepSeek-V4.1-Flash-1017",
            "input_modalities": ["text", "image"],
            "pricing_usd_per_million_tokens": tiers,
            "service_tiers": listed,
            "context_length": 1048576,
            "max_completion_tokens": 384000,
            "supports_tools": true,
            "reasoning": {
                "supported_efforts": ["xhigh", "high", "low", "none"],
                "default_effort": "high",
                "default_enabled": true,
                "mandatory": false
            }
        }]))
        .remove(0)
    }

    #[test]
    fn sail_tiered_entry_keeps_every_tier_and_defaults_to_the_first_listed() {
        let model = sail(
            json!({
                "asap": {"input": 0.09, "cached_input": 0.006, "output": 0.3},
                "balanced": {"input": 0.07, "cached_input": 0.005, "output": 0.22},
                "flex": {"input": 0.05, "cached_input": 0.004, "output": 0.15}
            }),
            json!(["asap", "balanced", "flex"]),
        );
        assert_eq!(model.max_output, Some(384_000));
        assert_eq!(model.context, Some(1_048_576));
        assert_eq!(model.caps["vision"], true);
        assert_eq!(model.caps["tools"], true);
        assert_eq!(model.caps["reasoning"], true);
        let cost = parse_cost(model.cost.as_ref().expect("cost")).expect("shape");
        assert_eq!(cost.default_tier.as_deref(), Some("asap"));
        assert_eq!(
            (cost.input, cost.output, cost.cache_read),
            (0.09, 0.3, Some(0.006))
        );
        let tiers = cost.tiers.as_ref().expect("tiers");
        assert_eq!(tiers.len(), 3);
        assert_eq!(tiers["flex"].output, 0.15);

        let usage = rrouter_core::Usage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..Default::default()
        };
        assert_eq!(cost.micros(usage, None), 390_000, "default tier asap");
        assert_eq!(cost.micros(usage, Some("flex")), 200_000);
        assert_eq!(cost.micros(usage, Some("nonsense")), 390_000);
    }

    #[test]
    fn sail_flex_only_entry_is_priced_on_its_only_tier() {
        let model = sail(
            json!({"flex": {"input": 0.05, "cached_input": 0.004, "output": 0.15}}),
            json!(["flex"]),
        );
        let cost = parse_cost(model.cost.as_ref().expect("cost")).expect("shape");
        assert_eq!(cost.default_tier.as_deref(), Some("flex"));
        assert_eq!(cost.tiers.as_ref().expect("tiers").len(), 1);
        let usage = rrouter_core::Usage {
            input_tokens: 1_000_000,
            ..Default::default()
        };
        assert_eq!(cost.micros(usage, Some("asap")), 50_000);
    }

    fn reasoning_entry(reasoning: serde_json::Value) -> ModelItem {
        let fetched =
            provider_catalog::parse_models(&json!([{"id": "m", "reasoning": reasoning}])).remove(0);
        let mut item = ModelItem::new("sail", "m", SOURCE_UPSTREAM);
        overlay(
            &mut item,
            &ModelRow {
                provider: "sail".into(),
                model: "m".into(),
                display: None,
                context: None,
                max_output: None,
                caps: fetched.caps,
                cost: None,
                source: SOURCE_UPSTREAM.into(),
                updated_at: 0,
            },
        );
        item
    }

    #[test]
    fn mandatory_reasoning_keeps_its_published_efforts() {
        let item = reasoning_entry(json!({
            "supported_efforts": ["max", "high", "low"],
            "default_effort": "high",
            "default_enabled": true,
            "mandatory": true
        }));
        let support = reasoning_support(&item).expect("reasoning");
        assert!(support.mandatory);
        assert_eq!(
            support.supported_efforts,
            Some(vec!["max".into(), "high".into(), "low".into()])
        );
        assert_eq!(support.default_effort.as_deref(), Some("high"));
        assert!(support.default_enabled);
    }

    #[test]
    fn a_default_off_model_and_a_none_only_model_read_honestly() {
        let gemma = reasoning_entry(json!({
            "supported_efforts": ["xhigh", "none"],
            "default_effort": "none",
            "default_enabled": false,
            "mandatory": false
        }));
        let support = reasoning_support(&gemma).expect("reasoning");
        assert!(!support.default_enabled);
        assert_eq!(support.default_effort.as_deref(), Some("none"));
        assert!(!support.mandatory);

        let off = reasoning_entry(json!({"supported_efforts": ["none"]}));
        assert!(!off.capabilities.reasoning);
        assert!(reasoning_support(&off).is_none());
    }

    #[test]
    fn published_efforts_come_from_the_stored_caps() {
        let model = sail(json!({"flex": {"input": 1, "output": 2}}), json!(["flex"]));
        let efforts = published_efforts(&model.caps).expect("efforts");
        assert_eq!(efforts.supported, ["xhigh", "high", "low", "none"]);
        assert!(!efforts.mandatory);
        let glm = provider_catalog::parse_models(&json!([{"id": "glm", "reasoning": {
            "supported_efforts": ["max", "high", "low"], "mandatory": true}}]));
        assert!(published_efforts(&glm[0].caps).expect("efforts").mandatory);
        assert_eq!(published_efforts(&json!({})), None);
    }

    #[test]
    fn sync_interval_defaults_to_six_hours_and_clamps_short_values() {
        assert_eq!(
            parse_sync_interval(None).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS)
        );
        assert_eq!(
            parse_sync_interval(Some("  ")).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS)
        );
        assert_eq!(
            parse_sync_interval(Some("21600")).map(|d| d.as_secs()),
            Some(21600)
        );
        assert_eq!(
            parse_sync_interval(Some("100")).map(|d| d.as_secs()),
            Some(MIN_SYNC_INTERVAL_SECS),
            "anything under five minutes is raised to the floor"
        );
        assert_eq!(
            parse_sync_interval(Some("0")),
            None,
            "zero disables the loop"
        );
        assert_eq!(
            parse_sync_interval(Some("soon")).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS),
            "an unparseable value falls back to the default"
        );
    }
}
