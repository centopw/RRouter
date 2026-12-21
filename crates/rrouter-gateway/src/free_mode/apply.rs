use super::catalog::{published_price, SOURCE_DOCUMENT};
use super::document::{
    canonical_dialect, public_document, AccountDoc, CustomProvider, FreeModeDocument, ProviderDoc,
};
use crate::provider_catalog;
use rrouter_auth::Credentials;
use rrouter_core::Error;
use rrouter_store::{Connection, FreeModel, ProviderProfile, Store};
use serde::Serialize;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ApplyReport {
    pub providers: usize,
    pub created: usize,
    pub updated: usize,
    pub disabled: usize,
    pub models: usize,
}

pub async fn apply(
    store: &Store,
    document: &FreeModeDocument,
) -> rrouter_core::Result<ApplyReport> {
    let mut report = ApplyReport {
        providers: document.providers.len(),
        ..ApplyReport::default()
    };
    let mut seeded: BTreeSet<(String, String)> = BTreeSet::new();
    let now = crate::now_unix();

    for entry in &document.providers {
        let provider = entry.provider.trim();
        if let Some(custom) = &entry.custom {
            ensure_custom_provider(store, custom, provider).await?;
        }
        let existing = store.list_connections(Some(provider)).await?;
        let mut listed: Vec<String> = Vec::with_capacity(entry.accounts.len());

        for account in &entry.accounts {
            let label = account
                .label
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            listed.push(label.clone());
            let proxy = document.proxy_url(account);
            let rpm = account.rpm.or(document.routing.per_account_rpm);
            match existing.iter().find(|conn| identity(conn, &label)) {
                Some(conn) => {
                    let mut patch = account_credentials(entry, account, &label);
                    patch.proxy_url = Some(proxy.unwrap_or_default());
                    patch.free_rpm = Some(rpm.unwrap_or(0));
                    store.merge_credentials(conn.id, patch).await?;
                    store.set_connection_name(conn.id, Some(&label)).await?;
                    store.set_connection_active(conn.id, true).await?;
                    if let Some(priority) = account.priority {
                        store.set_connection_priority(conn.id, priority).await?;
                    }
                    if let Some(weight) = account.weight {
                        store.set_connection_weight(conn.id, weight).await?;
                    }
                    report.updated += 1;
                }
                None => {
                    let mut creds = account_credentials(entry, account, &label);
                    creds.proxy_url = proxy;
                    creds.free_rpm = rpm;
                    let auth_type = if creds.api_key.is_some() {
                        "api_key"
                    } else {
                        "oauth"
                    };
                    let created = store
                        .create_connection(provider, auth_type, creds, Some(&label))
                        .await?;
                    if let Some(priority) = account.priority {
                        store.set_connection_priority(created.id, priority).await?;
                    }
                    if let Some(weight) = account.weight {
                        store.set_connection_weight(created.id, weight).await?;
                    }
                    report.created += 1;
                }
            }
        }

        if document.prune {
            for conn in &existing {
                if !conn.credentials.free_mode || !conn.is_active {
                    continue;
                }
                let label = conn
                    .credentials
                    .account_label
                    .as_deref()
                    .or(conn.name.as_deref())
                    .unwrap_or_default();
                if listed.iter().any(|listed| listed == label) {
                    continue;
                }
                store.set_connection_active(conn.id, false).await?;
                report.disabled += 1;
            }
        }

        for model in &entry.models {
            let model = model.trim();
            if model.is_empty() {
                continue;
            }
            let price = published_price(store, provider, model).await?;
            store
                .upsert_free_model(&FreeModel {
                    provider: provider.to_string(),
                    model: model.to_string(),
                    free: true,
                    price,
                    source: SOURCE_DOCUMENT.to_string(),
                    connection_id: None,
                    discovered_at: now,
                })
                .await?;
            seeded.insert((provider.to_string(), model.to_string()));
        }
    }
    report.models = seeded.len();

    let stored = serde_json::to_value(document)?;
    let mut routing = document.routing.value();
    if let Some(existing) = store.free_mode_config().await? {
        if let (Some(dst), Some(src)) = (routing.as_object_mut(), existing.routing.as_object()) {
            for key in [
                "fallback_on_quota",
                "disabled_models",
                "unusable_models",
                "probes",
                "catalogs",
                "last_checked_at",
                "_meta",
            ] {
                if !dst.contains_key(key) {
                    if let Some(value) = src.get(key) {
                        dst.insert(key.to_string(), value.clone());
                    }
                }
            }
        }
    }
    if let Some(obj) = routing.as_object_mut() {
        obj.remove("teardown");
    }
    store
        .save_free_mode_config(&public_document(&stored), &routing)
        .await?;
    Ok(report)
}

fn identity(conn: &Connection, label: &str) -> bool {
    conn.credentials.account_label.as_deref() == Some(label) || conn.name.as_deref() == Some(label)
}

fn account_credentials(entry: &ProviderDoc, account: &AccountDoc, label: &str) -> Credentials {
    let secret = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    Credentials {
        api_key: secret(&account.api_key),
        access_token: secret(&account.access_token),
        refresh_token: secret(&account.refresh_token),
        account_label: Some(label.to_string()),
        base_url_override: entry
            .custom
            .as_ref()
            .map(|custom| custom.base_url.trim().trim_end_matches('/').to_string()),
        free_mode: true,
        ..Credentials::default()
    }
}

async fn ensure_custom_provider(
    store: &Store,
    custom: &CustomProvider,
    provider: &str,
) -> rrouter_core::Result<()> {
    let dialect = canonical_dialect(&custom.dialect).ok_or_else(|| {
        Error::BadRequest(format!(
            "provider {provider} declares an unsupported dialect {:?}",
            custom.dialect
        ))
    })?;
    let display = custom
        .display
        .as_deref()
        .map(str::trim)
        .filter(|display| !display.is_empty())
        .unwrap_or(provider);
    let existing = store.provider_profile(provider).await?;
    let is_custom = existing
        .as_ref()
        .is_some_and(|profile| profile.display.is_some());
    let profile = ProviderProfile {
        provider: provider.to_string(),
        code: match existing.as_ref() {
            Some(profile) if is_custom => profile.code.clone(),
            _ => unique_code(store, provider).await?,
        },
        display: Some(display.to_string()),
        dialect: Some(dialect.to_string()),
        base_url: Some(custom.base_url.trim().trim_end_matches('/').to_string()),
        created_at: existing
            .as_ref()
            .map(|profile| profile.created_at)
            .unwrap_or_else(crate::now_unix),
        currency: existing
            .as_ref()
            .map_or_else(|| "USD".to_string(), |profile| profile.currency.clone()),
        usd_rate: existing.as_ref().map_or(1.0, |profile| profile.usd_rate),
    };
    if is_custom {
        store.update_custom_provider(&profile).await?;
    } else {
        store.create_custom_provider(&profile).await?;
    }
    Ok(())
}

async fn unique_code(store: &Store, provider: &str) -> rrouter_core::Result<String> {
    let base = provider_catalog::slug(provider);
    for suffix in 0..100u32 {
        let candidate = if suffix == 0 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        };
        if !provider_catalog::valid_code(&candidate) {
            break;
        }
        if !store.code_taken(&candidate, Some(provider)).await? {
            return Ok(candidate);
        }
    }
    Ok(format!("fm-{}", &Uuid::new_v4().simple().to_string()[..8]))
}

pub async fn ensure_rotation_seeded(store: &Store, rotation: &rrouter_router::FreeRotation) {
    if !rotation.needs_usage_seed() {
        return;
    }
    let now = crate::now_unix().max(0) as u64;
    let day_start = rrouter_router::free_mode::utc_day_start(now) as i64;
    let rows = match store
        .usage_summary_by_connection(Some(day_start), None)
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "failed to seed free-mode daily counters from usage");
            return;
        }
    };
    let entries: Vec<(uuid::Uuid, String, String, u32, u64)> = rows
        .into_iter()
        .filter(|row| !row.provider.is_empty())
        .filter_map(|row| {
            let conn = row
                .connection_id
                .unwrap_or(rrouter_router::free_mode::ANONYMOUS_CONNECTION);
            let requests = row.requests.saturating_sub(row.errors).min(u32::MAX as u64) as u32;
            let tokens = row
                .input_tokens
                .saturating_add(row.output_tokens)
                .saturating_add(row.cache_read_tokens)
                .saturating_add(row.cache_write_tokens);
            let stripped = row
                .model
                .strip_prefix(&format!("{}/", row.provider))
                .unwrap_or(&row.model);
            let model =
                rrouter_router::free_mode::normalize_model_key(&row.provider, stripped).to_string();
            (requests > 0 || tokens > 0).then_some((conn, row.provider, model, requests, tokens))
        })
        .collect();
    rotation.seed_from_usage_at(&entries, now);
}
