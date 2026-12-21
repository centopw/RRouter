use super::document::{ensure_object, load_config_parts};
use super::views::{CatalogSource, CatalogStatus, DiscoveredCatalogModel, ModelMeta};
use crate::state::AppState;
use rrouter_router::free_mode::{SOURCE_PUBLIC_CATALOG, SOURCE_PUBLIC_CATALOG_UNUSABLE};
use rrouter_store::{FreeModel, Store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

pub const SOURCE_PROVIDER_LIST: &str = "provider-list";

pub const SOURCE_REGISTRY: &str = "registry";

pub const SOURCE_DOCUMENT: &str = "document";

pub const DEFAULT_OPENCODE_CATALOG_URL: &str = "https://opencode.ai/inference/v1/models";

pub const DEFAULT_OPENROUTER_CATALOG_URL: &str = "https://openrouter.ai/api/v1/models";

pub const OPENCODE_ANONYMOUS_KEY: &str = "public";

pub(super) const CATALOG_TTL_SECS: i64 = 15 * 60;

const CATALOG_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

pub fn classify_free(
    provider: &str,
    model_id: &str,
    published_price: Option<f64>,
) -> (bool, Option<f64>, &'static str) {
    let _ = provider;
    let id = model_id.trim().to_ascii_lowercase();
    let advertised = id.ends_with(":free")
        || id.contains("-free")
        || id.contains("free-")
        || id.contains("free:");
    if advertised {
        return (true, published_price, SOURCE_PROVIDER_LIST);
    }
    if published_price.is_some_and(|price| price == 0.0) {
        return (true, published_price, SOURCE_REGISTRY);
    }
    (false, published_price, SOURCE_PROVIDER_LIST)
}

fn published_price_of(cost: &Value) -> Option<f64> {
    if !cost.is_object() {
        return None;
    }
    let rate = |key: &str| cost.get(key).and_then(Value::as_f64);
    let (input, output) = (rate("input"), rate("output"));
    if input.is_none() && output.is_none() && rate("cache_read").is_none() {
        return None;
    }
    Some(input.unwrap_or(0.0) + output.unwrap_or(0.0))
}

pub(super) async fn published_price(
    store: &Store,
    provider: &str,
    model: &str,
) -> rrouter_core::Result<Option<f64>> {
    let rows = store.model_costs(model, &[provider]).await?;
    Ok(rows.iter().find_map(|row| published_price_of(&row.cost)))
}

pub fn default_catalog_sources() -> Vec<CatalogSource> {
    let mut out = Vec::with_capacity(2);
    let opencode = std::env::var("RROUTER_FREE_OPENCODE_CATALOG_URL")
        .unwrap_or_else(|_| DEFAULT_OPENCODE_CATALOG_URL.to_string());
    if !opencode.trim().is_empty() {
        out.push(CatalogSource {
            provider: "opencode",
            url: opencode.trim().to_string(),
        });
    }
    let openrouter = std::env::var("RROUTER_FREE_OPENROUTER_CATALOG_URL")
        .unwrap_or_else(|_| DEFAULT_OPENROUTER_CATALOG_URL.to_string());
    if !openrouter.trim().is_empty() {
        out.push(CatalogSource {
            provider: "openrouter",
            url: openrouter.trim().to_string(),
        });
    }
    out
}

pub(super) fn should_auto_discover_catalogs(state: &AppState) -> bool {
    if state.config.load().port != 0 {
        return true;
    }
    std::env::var("RROUTER_FREE_OPENCODE_CATALOG_URL").is_ok()
        || std::env::var("RROUTER_FREE_OPENROUTER_CATALOG_URL").is_ok()
}

pub(super) fn catalogs_wanted(routing: Option<&Value>) -> bool {
    !routing
        .and_then(|routing| routing.get("teardown"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn model_key(provider: &str, model: &str) -> String {
    format!("{provider}/{model}")
}

pub(super) fn allowed_catalog_endpoint(provider: &str, url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return cfg!(test);
    }
    if parsed.scheme() != "https" {
        return false;
    }
    match provider {
        "opencode" => host == "opencode.ai",
        "openrouter" => host == "openrouter.ai",
        _ => false,
    }
}

pub fn parse_opencode_catalog(body: &Value) -> Vec<DiscoveredCatalogModel> {
    let Some(entries) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(id) = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let input_price = entry
            .pointer("/cost/text/input/price")
            .and_then(Value::as_f64);
        let output_price = entry
            .pointer("/cost/text/output/price")
            .and_then(Value::as_f64);
        if input_price != Some(0.0) || output_price != Some(0.0) {
            continue;
        }
        let display = object
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let apis = object.get("api").and_then(Value::as_object);
        let recommended = object
            .get("recommended_api")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (endpoint, dialect, usable, unusable_reason, chat_only) = if let Some(chat) =
            apis.and_then(|map| map.get("chat-completions"))
        {
            let raw_base = chat
                .get("base_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://opencode.ai/inference/openai/v1");
            let candidate_url = if raw_base.ends_with("/chat/completions") {
                raw_base.to_string()
            } else {
                format!("{}/chat/completions", raw_base.trim_end_matches('/'))
            };
            let endpoint = if allowed_catalog_endpoint("opencode", &candidate_url) {
                candidate_url
            } else {
                "https://opencode.ai/inference/openai/v1/chat/completions".to_string()
            };
            let chat_only = apis.is_some_and(|map| !map.contains_key("responses"));
            (endpoint, "openai_chat".to_string(), true, None, chat_only)
        } else {
            let dialect = recommended
                .map(str::to_string)
                .or_else(|| apis.and_then(|map| map.keys().next().cloned()))
                .unwrap_or_else(|| "unknown".to_string());
            let endpoint = apis
                .and_then(|map| map.get(&dialect))
                .and_then(|v| v.get("base_url"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            let reason = format!("Speaks the {dialect} dialect, which RRouter does not support");
            (endpoint, dialect, false, Some(reason), false)
        };

        out.push(DiscoveredCatalogModel {
            provider: "opencode".to_string(),
            model: id.to_string(),
            display,
            endpoint,
            dialect,
            usable,
            unusable_reason,
            auth_mode: "key_or_anonymous".to_string(),
            chat_only,
            price: Some(0.0),
        });
    }
    out
}

pub fn parse_openrouter_catalog(body: &Value) -> Vec<DiscoveredCatalogModel> {
    let Some(entries) = body.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(id) = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let price_val = |v: &Value| -> Option<f64> {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        };
        let prompt = entry.pointer("/pricing/prompt").and_then(price_val);
        let completion = entry.pointer("/pricing/completion").and_then(price_val);
        let zero_priced = prompt == Some(0.0) && completion == Some(0.0);
        let free_suffix = id.to_ascii_lowercase().ends_with(":free");
        if !free_suffix && !zero_priced {
            continue;
        }
        let display = object
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(DiscoveredCatalogModel {
            provider: "openrouter".to_string(),
            model: id.to_string(),
            display,
            endpoint: "https://openrouter.ai/api/v1/chat/completions".to_string(),
            dialect: "openai_chat".to_string(),
            usable: true,
            unusable_reason: None,
            auth_mode: "key_required".to_string(),
            chat_only: true,
            price: Some(0.0),
        });
    }
    out
}

pub async fn sync_public_catalogs(state: &AppState) -> rrouter_core::Result<Vec<CatalogStatus>> {
    let sources = default_catalog_sources();
    sync_public_catalogs_from(state, &sources).await
}

pub async fn sync_public_catalogs_from(
    state: &AppState,
    sources: &[CatalogSource],
) -> rrouter_core::Result<Vec<CatalogStatus>> {
    let now = crate::now_unix();
    let mut statuses: Vec<CatalogStatus> = Vec::with_capacity(sources.len());
    let mut new_meta: BTreeMap<String, ModelMeta> = BTreeMap::new();
    let mut unusable_keys: BTreeSet<String> = BTreeSet::new();

    for source in sources {
        let mut status = CatalogStatus {
            provider: source.provider.to_string(),
            url: source.url.clone(),
            discovered_at: now,
            models: 0,
            usable: 0,
            error: None,
        };
        let fetched = state
            .http
            .get(&source.url)
            .header(axum::http::header::USER_AGENT, "rrouter-free-mode/1.0")
            .timeout(CATALOG_FETCH_TIMEOUT)
            .send()
            .await;
        let response = match fetched {
            Ok(resp) => resp,
            Err(err) => {
                status.error = Some(if err.is_timeout() {
                    "catalog request timed out".to_string()
                } else {
                    err.without_url().to_string()
                });
                statuses.push(status);
                continue;
            }
        };
        if !response.status().is_success() {
            status.error = Some(format!("catalog answered {}", response.status().as_u16()));
            statuses.push(status);
            continue;
        }
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(err) => {
                status.error = Some(format!("unreadable catalog JSON: {err}"));
                statuses.push(status);
                continue;
            }
        };
        let parsed = match source.provider {
            "opencode" => parse_opencode_catalog(&body),
            "openrouter" => parse_openrouter_catalog(&body),
            _ => Vec::new(),
        };
        status.models = parsed.len();
        status.usable = parsed.iter().filter(|m| m.usable).count();

        if parsed.is_empty() {
            status.error = Some("catalog answered 200 but parsed to zero models".to_string());
            statuses.push(status);
            continue;
        }

        let rows: Vec<FreeModel> = parsed
            .iter()
            .map(|item| FreeModel {
                provider: item.provider.clone(),
                model: item.model.clone(),
                free: item.usable,
                price: item.price,
                source: if item.usable {
                    SOURCE_PUBLIC_CATALOG.to_string()
                } else {
                    SOURCE_PUBLIC_CATALOG_UNUSABLE.to_string()
                },
                connection_id: None,
                discovered_at: now,
            })
            .collect();
        state
            .store
            .sync_public_catalog(source.provider, &rows)
            .await?;

        for item in parsed {
            let key = model_key(&item.provider, &item.model);
            if !item.usable {
                unusable_keys.insert(key.clone());
            }
            new_meta.insert(
                key,
                ModelMeta {
                    display: item.display,
                    endpoint: item.endpoint,
                    dialect: item.dialect,
                    usable: item.usable,
                    unusable_reason: item.unusable_reason,
                    auth_mode: item.auth_mode,
                    chat_only: item.chat_only,
                },
            );
        }
        statuses.push(status);
    }

    let (doc, mut routing) = load_config_parts(state.store.as_ref()).await?;
    {
        let obj = ensure_object(&mut routing);
        let mut meta_map = obj
            .get("_meta")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, meta) in new_meta {
            if let Ok(val) = serde_json::to_value(meta) {
                meta_map.insert(key, val);
            }
        }
        obj.insert("_meta".to_string(), Value::Object(meta_map));

        let succeeded: BTreeSet<&str> = statuses
            .iter()
            .filter(|st| st.error.is_none())
            .map(|st| st.provider.as_str())
            .collect();
        let mut unusable: BTreeSet<String> = obj
            .get("unusable_models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|entry| {
                        entry
                            .split_once('/')
                            .is_none_or(|(p, _)| !succeeded.contains(p))
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        unusable.extend(unusable_keys);
        obj.insert(
            "unusable_models".to_string(),
            json!(unusable.into_iter().collect::<Vec<_>>()),
        );

        let mut catalog_map: BTreeMap<String, CatalogStatus> = obj
            .get("catalogs")
            .and_then(|v| serde_json::from_value::<Vec<CatalogStatus>>(v.clone()).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.provider.clone(), c))
            .collect();
        for st in &statuses {
            if st.error.is_none() {
                catalog_map.insert(st.provider.clone(), st.clone());
            } else {
                catalog_map
                    .entry(st.provider.clone())
                    .or_insert_with(|| st.clone());
            }
        }
        obj.insert(
            "catalogs".to_string(),
            serde_json::to_value(catalog_map.into_values().collect::<Vec<_>>())?,
        );
    }
    state.store.save_free_mode_config(&doc, &routing).await?;
    Ok(statuses)
}

pub fn spawn_catalog_sync(state: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        loop {
            if state
                .is_leader("free_catalog_sync", Duration::from_secs(300))
                .await
            {
                match sync_public_catalogs(&state).await {
                    Ok(statuses) => {
                        let total: usize = statuses.iter().map(|s| s.usable).sum();
                        tracing::info!(
                            catalogs = statuses.len(),
                            usable_models = total,
                            "free-mode public catalogs synced"
                        );
                    }
                    Err(error) => tracing::warn!(%error, "free-mode public catalog sync failed"),
                }
            }
            tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn price(input: f64, output: f64) -> Option<f64> {
        published_price_of(&json!({ "input": input, "output": output }))
    }

    #[test]
    fn an_advertised_free_id_wins_before_any_price() {
        assert_eq!(
            classify_free("openrouter", "deepseek-r1:free", Some(1.5)),
            (true, Some(1.5), SOURCE_PROVIDER_LIST)
        );
        assert_eq!(
            classify_free("openrouter", "llama-3-70b-free", None),
            (true, None, SOURCE_PROVIDER_LIST)
        );
        assert_eq!(
            classify_free("openrouter", "free-gpt-oss", None),
            (true, None, SOURCE_PROVIDER_LIST)
        );
        assert!(classify_free("anything", "MODEL:FREE", None).0);
    }

    #[test]
    fn only_an_exact_zero_price_is_free_from_the_registry() {
        assert_eq!(
            classify_free("openai", "gpt-4.1-mini", price(0.0, 0.0)),
            (true, Some(0.0), SOURCE_REGISTRY)
        );
        assert_eq!(
            classify_free("openai", "gpt-4.1-mini", price(0.0, 0.4)),
            (false, Some(0.4), SOURCE_PROVIDER_LIST)
        );
        assert_eq!(
            classify_free("openai", "gpt-4.1-mini", None),
            (false, None, SOURCE_PROVIDER_LIST)
        );
        assert_eq!(published_price_of(&json!({})), None);
        assert_eq!(published_price_of(&json!("free")), None);
        assert_eq!(published_price_of(&json!({ "cache_read": 0.0 })), Some(0.0));
    }

    #[test]
    fn freeform_is_not_free() {
        assert!(!classify_free("x", "freeform-7b", None).0);
        assert!(!classify_free("x", "freedom", None).0);
        assert!(classify_free("x", "x:free:beta", Some(0.0)).0);
    }

    #[test]
    fn opencode_catalog_keeps_chat_free_and_marks_systemone_unusable() {
        let body = json!({
            "data": [
                {
                    "id": "big-pickle",
                    "name": "Big Pickle",
                    "recommended_api": "chat-completions",
                    "api": { "chat-completions": { "base_url": "https://opencode.ai/inference/openai/v1" } },
                    "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } }
                },
                {
                    "id": "jev-1.13-free",
                    "name": "Jev 1.13 Free",
                    "type": "decision",
                    "recommended_api": "systemone",
                    "api": { "systemone": { "base_url": "https://opencode.ai/inference/systemone/v1" } },
                    "cost": { "text": { "input": { "price": 0 }, "output": { "price": 0 } } }
                },
                {
                    "id": "gpt-5",
                    "name": "GPT-5",
                    "recommended_api": "chat-completions",
                    "api": { "chat-completions": { "base_url": "https://opencode.ai/inference/openai/v1" } },
                    "cost": { "text": { "input": { "price": 1.5 }, "output": { "price": 6 } } }
                }
            ]
        });
        let models = parse_opencode_catalog(&body);
        assert_eq!(models.len(), 2, "the paid model must be excluded");

        let pickle = &models[0];
        assert_eq!(pickle.model, "big-pickle");
        assert!(pickle.usable);
        assert_eq!(pickle.dialect, "openai_chat");
        assert_eq!(
            pickle.endpoint,
            "https://opencode.ai/inference/openai/v1/chat/completions"
        );
        assert!(pickle.chat_only, "chat-completions only, no responses");
        assert_eq!(pickle.auth_mode, "key_or_anonymous");
        assert_eq!(pickle.price, Some(0.0));

        let jev = &models[1];
        assert_eq!(jev.model, "jev-1.13-free");
        assert!(!jev.usable);
        assert_eq!(jev.dialect, "systemone");
        assert_eq!(
            jev.unusable_reason.as_deref(),
            Some("Speaks the systemone dialect, which RRouter does not support")
        );
    }

    #[test]
    fn openrouter_catalog_marks_free_suffix_and_zero_price_key_required() {
        let body = json!({
            "data": [
                { "id": "inclusionai/ling-3.2-flash:free", "name": "Ling", "pricing": { "prompt": "0", "completion": "0" } },
                { "id": "openrouter/auto", "name": "Auto", "pricing": { "prompt": "0", "completion": "0" } },
                { "id": "openrouter/gpt-4o", "name": "GPT-4o", "pricing": { "prompt": "2.5", "completion": "10" } }
            ]
        });
        let models = parse_openrouter_catalog(&body);
        assert_eq!(models.len(), 2, "the paid model must be excluded");
        for m in &models {
            assert!(m.usable);
            assert_eq!(m.dialect, "openai_chat");
            assert_eq!(m.auth_mode, "key_required");
            assert_eq!(m.price, Some(0.0));
            assert!(m.chat_only);
        }
        assert!(models
            .iter()
            .any(|m| m.model == "inclusionai/ling-3.2-flash:free"));
    }

    #[test]
    fn catalog_endpoint_rejects_non_https_credentials_and_remote_loopback() {
        assert!(allowed_catalog_endpoint(
            "opencode",
            "https://opencode.ai/inference/openai/v1/chat/completions"
        ));
        assert!(allowed_catalog_endpoint(
            "openrouter",
            "https://openrouter.ai/api/v1/chat/completions"
        ));

        assert!(!allowed_catalog_endpoint(
            "opencode",
            "https://user:pass@opencode.ai/inference/openai/v1/chat/completions"
        ));

        assert!(!allowed_catalog_endpoint(
            "opencode",
            "http://opencode.ai/inference/openai/v1/chat/completions"
        ));

        assert!(!allowed_catalog_endpoint(
            "opencode",
            "https://evil.example/chat/completions"
        ));

        assert!(!allowed_catalog_endpoint(
            "opencode",
            "https://opencode.ai/inference/openai/v1/chat/completions?x=1"
        ));
        assert!(!allowed_catalog_endpoint(
            "opencode",
            "https://opencode.ai/inference/openai/v1/chat/completions#frag"
        ));

        let loopback_ok =
            allowed_catalog_endpoint("opencode", "http://127.0.0.1:8080/chat/completions");
        if cfg!(test) {
            assert!(loopback_ok);
        } else {
            assert!(!loopback_ok);
        }
    }
}
