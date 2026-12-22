use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::ProviderProfile;
use serde_json::{json, Value};

use crate::provider_catalog::{self, MAX_CODE_LEN};
use crate::routes::{admin_error, body_json, ok_json};
use crate::state::AppState;

const MAX_NAME_LEN: usize = 64;

const LEGACY_ENDPOINTS_MIGRATION: &str = "custom-endpoint-providers";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacyEndpointReport {
    pub migrated: usize,
    pub skipped: usize,
}

pub(super) async fn patch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(provider): Path<String>,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if state.provider_spec(&provider).is_none() {
        return admin_error(&Error::NotFound(format!("provider {provider}")));
    }
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty());
    let currency = match currency_fields(&value) {
        Ok(fields) => fields,
        Err(e) => return admin_error(&e),
    };
    if code.is_none() && currency.is_none() {
        return admin_error(&Error::BadRequest("code or currency is required".into()));
    }
    if let Some(code) = code {
        if let Err(e) = check_code(&state, code, &provider).await {
            return admin_error(&e);
        }
        match state.store.set_provider_code(&provider, code).await {
            Ok(true) => {}
            Ok(false) => return admin_error(&Error::NotFound(format!("provider {provider}"))),
            Err(e) => return admin_error(&e),
        }
    }
    if let Some((currency, usd_rate)) = &currency {
        match state
            .store
            .set_provider_currency(&provider, currency, *usd_rate)
            .await
        {
            Ok(true) => {}
            Ok(false) => return admin_error(&Error::NotFound(format!("provider {provider}"))),
            Err(e) => return admin_error(&e),
        }
    }
    if let Err(e) = state.reload_providers().await {
        return admin_error(&e);
    }
    audit(
        &state,
        &headers,
        peer,
        "provider_updated",
        &format!(
            "{provider} code {} currency {}",
            code.unwrap_or("-"),
            currency
                .as_ref()
                .map_or_else(|| "-".to_string(), |(c, r)| format!("{c} @ {r}")),
        ),
    )
    .await;
    ok_json(provider_json(&state, &provider))
}

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let Some(name) = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return admin_error(&Error::BadRequest("name is required".into()));
    };
    if name.len() > MAX_NAME_LEN {
        return admin_error(&Error::BadRequest(format!(
            "name is longer than {MAX_NAME_LEN} characters"
        )));
    }
    let Some(dialect) = value
        .get("dialect")
        .and_then(Value::as_str)
        .filter(|name| provider_catalog::parse_dialect(name).is_some())
    else {
        return admin_error(&Error::BadRequest(
            "dialect must be \"openai\" or \"anthropic\"".into(),
        ));
    };
    let base_url = match base_url(value.get("base_url")) {
        Ok(url) => url,
        Err(e) => return admin_error(&e),
    };
    let (currency, usd_rate) = match currency_fields(&value) {
        Ok(fields) => fields.unwrap_or_else(|| ("USD".to_string(), 1.0)),
        Err(e) => return admin_error(&e),
    };
    let provider = unique_id(&state, name);
    let default_code = || {
        let mut code = provider_catalog::slug(name);
        code.truncate(MAX_CODE_LEN);
        code
    };
    let code = match value.get("code").and_then(Value::as_str).map(str::trim) {
        Some(code) if !code.is_empty() => code.to_string(),
        _ => default_code(),
    };
    let profile = ProviderProfile {
        provider: provider.clone(),
        code,
        display: Some(name.to_string()),
        dialect: Some(dialect.to_string()),
        base_url: Some(base_url),
        created_at: crate::now_unix(),
        currency,
        usd_rate,
    };
    if let Err(e) = insert_custom_provider(&state, &profile).await {
        return admin_error(&e);
    }
    audit(
        &state,
        &headers,
        peer,
        "provider_created",
        &format!("{provider} ({name}) code {}", profile.code),
    )
    .await;
    ok_json(provider_json(&state, &provider))
}

async fn insert_custom_provider(
    state: &Arc<AppState>,
    profile: &ProviderProfile,
) -> Result<(), Error> {
    check_code(state, &profile.code, &profile.provider).await?;
    state.store.create_custom_provider(profile).await?;
    state.reload_providers().await
}

pub(super) async fn delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(provider): Path<String>,
) -> Response {
    if !state.provider_is_custom(&provider) {
        return admin_error(&Error::NotFound(format!("custom provider {provider}")));
    }
    match state.store.list_connections(Some(&provider)).await {
        Ok(connections) if !connections.is_empty() => {
            return admin_error(&Error::BadRequest(format!(
                "remove the {} account(s) for {provider} first",
                connections.len()
            )))
        }
        Ok(_) => {}
        Err(e) => return admin_error(&e),
    }
    match state.store.delete_custom_provider(&provider).await {
        Ok(true) => {}
        Ok(false) => return admin_error(&Error::NotFound(format!("custom provider {provider}"))),
        Err(e) => return admin_error(&e),
    }
    if let Err(e) = state.reload_providers().await {
        return admin_error(&e);
    }
    audit(
        &state,
        &headers,
        peer,
        "provider_deleted",
        provider.as_str(),
    )
    .await;
    ok_json(json!({ "deleted": true }))
}

const ICON_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

pub(super) async fn icon(
    State(state): State<Arc<AppState>>,
    Path(provider): Path<String>,
) -> Response {
    let base_url = state
        .providers
        .read()
        .ok()
        .and_then(|catalog| catalog.profile(&provider)?.base_url.clone());
    let icon = match base_url {
        Some(base_url) => state.provider_icons.get(&base_url).await,
        None => None,
    };
    match icon {
        Some(icon) => (
            [
                (header::CONTENT_TYPE, icon.media_type),
                (header::CACHE_CONTROL, "private, max-age=86400"),
                (header::CONTENT_SECURITY_POLICY, ICON_CSP),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            icon.body,
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "private, max-age=3600")],
        )
            .into_response(),
    }
}

fn provider_json(state: &AppState, provider: &str) -> Value {
    let spec = state.provider_spec(provider);
    let profile = state
        .providers
        .read()
        .ok()
        .and_then(|catalog| catalog.profile(provider).cloned());
    let custom = profile.as_ref().is_some_and(|p| p.display.is_some());
    json!({
        "id": provider,
        "display": profile
            .as_ref()
            .and_then(|p| p.display.clone())
            .or_else(|| spec.map(|spec| spec.display.to_string()))
            .unwrap_or_else(|| provider.to_string()),
        "code": state.provider_code(provider),
        "custom": custom,
        "kind": if custom { "api_key" } else { "compiled" },
        "dialect": profile
            .as_ref()
            .and_then(|p| p.dialect.clone())
            .or_else(|| spec.and_then(|s| provider_catalog::dialect_name(s.default_dialect).map(str::to_string))),
        "base_url": profile.as_ref().and_then(|p| p.base_url.clone()),
        "currency": profile.as_ref().map_or("USD", |p| p.currency.as_str()),
        "usd_rate": profile.as_ref().map_or(1.0, |p| p.usd_rate),
    })
}

fn currency_fields(value: &Value) -> Result<Option<(String, f64)>, Error> {
    let currency = value.get("currency").and_then(Value::as_str).map(str::trim);
    let rate = value.get("usd_rate");
    if currency.is_none() && rate.is_none() {
        return Ok(None);
    }
    let currency = currency.unwrap_or("USD").to_uppercase();
    if !(2..=8).contains(&currency.len()) || !currency.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(Error::BadRequest(
            "currency must be 2-8 letters or digits, e.g. USD or VND".into(),
        ));
    }
    let usd_rate = match rate {
        Some(rate) => rate
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .ok_or_else(|| Error::BadRequest("usd_rate must be a number above 0".into()))?,
        None => 1.0,
    };
    if currency == "USD" && usd_rate != 1.0 {
        return Err(Error::BadRequest("USD always has usd_rate 1".into()));
    }
    Ok(Some((currency, usd_rate)))
}

async fn check_code(state: &AppState, code: &str, provider: &str) -> Result<(), Error> {
    if !provider_catalog::valid_code(code) {
        return Err(Error::BadRequest(format!(
            "code {code:?} must be 1-{MAX_CODE_LEN} characters of a-z, 0-9, '-', '_' or '.', \
             and must not be \"rrouter\""
        )));
    }
    if let Some(owner) = state.provider_by_ref(code) {
        if owner != provider {
            return Err(Error::BadRequest(format!(
                "code {code:?} already names provider {owner}"
            )));
        }
    }
    if state
        .store
        .code_taken(code, Some(provider))
        .await
        .map_err(|e| Error::Store(e.to_string()))?
    {
        return Err(Error::BadRequest(format!("code {code:?} is taken")));
    }
    Ok(())
}

fn unique_id(state: &AppState, name: &str) -> String {
    let base = provider_catalog::slug(name);
    if state.provider_spec(&base).is_none() && base != "rrouter" {
        return base;
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if state.provider_spec(&candidate).is_none() {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4().simple())
}

fn base_url(raw: Option<&Value>) -> Result<String, Error> {
    let Some(raw) = raw.and_then(Value::as_str).map(str::trim) else {
        return Err(Error::BadRequest("base_url is required".into()));
    };
    let parsed = reqwest::Url::parse(raw)
        .map_err(|_| Error::BadRequest("base_url must be an absolute http(s) URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(Error::BadRequest(
            "base_url must be an absolute http(s) URL".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(Error::BadRequest(
            "base_url must not carry a query or fragment".into(),
        ));
    }
    Ok(raw.trim_end_matches('/').to_string())
}

pub async fn migrate_legacy_custom_endpoints(
    state: &Arc<AppState>,
) -> Result<LegacyEndpointReport, Error> {
    let mut report = LegacyEndpointReport::default();
    if state
        .store
        .data_migration_applied(LEGACY_ENDPOINTS_MIGRATION)
        .await?
    {
        return Ok(report);
    }
    let endpoints = state.store.legacy_custom_endpoints().await?;
    if endpoints.is_empty() {
        state
            .store
            .mark_data_migration(LEGACY_ENDPOINTS_MIGRATION)
            .await?;
        return Ok(report);
    }
    let accounts = std::collections::HashMap::from([
        (
            "openai".to_string(),
            state.store.list_connections(Some("openai")).await?.len(),
        ),
        (
            "anthropic".to_string(),
            state.store.list_connections(Some("anthropic")).await?.len(),
        ),
    ]);
    let mut failed = false;
    for endpoint in endpoints {
        let Some(spec) = rrouter_auth::get(&endpoint.provider) else {
            report.skipped += 1;
            continue;
        };
        if same_host(&endpoint.base_url, spec.base_url) {
            report.skipped += 1;
            continue;
        }
        if endpoint.name.len() > MAX_NAME_LEN {
            tracing::warn!(
                connection = %endpoint.connection_id,
                name = %endpoint.name,
                "legacy custom endpoint left alone: name is longer than {MAX_NAME_LEN} characters"
            );
            report.skipped += 1;
            continue;
        }
        let normalized = match base_url(Some(&Value::String(endpoint.base_url.clone()))) {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!(
                    connection = %endpoint.connection_id,
                    name = %endpoint.name,
                    %error,
                    "legacy custom endpoint left alone: base URL is not a usable http(s) URL"
                );
                report.skipped += 1;
                continue;
            }
        };
        let dialect = endpoint.provider.as_str();
        let provider = unique_id(state, &endpoint.name);
        let result: Result<(), Error> = async {
            let code = unique_code(state, &provider, &endpoint.name).await?;
            let profile = ProviderProfile {
                provider: provider.clone(),
                code,
                display: Some(endpoint.name.clone()),
                dialect: Some(dialect.to_string()),
                base_url: Some(normalized.clone()),
                created_at: crate::now_unix(),
                currency: "USD".to_string(),
                usd_rate: 1.0,
            };
            insert_custom_provider(state, &profile).await?;
            let models_follow = accounts.get(dialect).copied() == Some(1);
            if let Err(error) = state
                .store
                .repoint_custom_endpoint(endpoint.connection_id, &provider, models_follow)
                .await
            {
                let _ = state.store.delete_custom_provider(&provider).await;
                let _ = state.reload_providers().await;
                return Err(error);
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                report.migrated += 1;
                crate::routes::access::auth::audit(
                    state,
                    "provider_created",
                    None,
                    "startup",
                    &format!(
                        "{provider} ({}) code {} · migrated legacy custom endpoint {}",
                        endpoint.name,
                        state.provider_code(&provider),
                        endpoint.connection_id
                    ),
                )
                .await;
            }
            Err(error) => {
                failed = true;
                tracing::warn!(
                    connection = %endpoint.connection_id,
                    name = %endpoint.name,
                    %error,
                    "legacy custom endpoint could not be migrated; retrying next start"
                );
            }
        }
    }
    if !failed {
        state
            .store
            .mark_data_migration(LEGACY_ENDPOINTS_MIGRATION)
            .await?;
    }
    Ok(report)
}

async fn unique_code(state: &AppState, provider: &str, name: &str) -> Result<String, Error> {
    let base = provider_catalog::slug(name);
    for n in 1..100 {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        let keep = MAX_CODE_LEN.saturating_sub(suffix.len());
        if keep == 0 {
            break;
        }
        let mut candidate = base.clone();
        candidate.truncate(keep.min(candidate.len()));
        candidate.push_str(&suffix);
        if check_code(state, &candidate, provider).await.is_ok() {
            return Ok(candidate);
        }
    }
    Err(Error::BadRequest(format!(
        "no unused provider code can be derived from {name:?}"
    )))
}

fn same_host(url: &str, other: &str) -> bool {
    let host = |raw: &str| {
        reqwest::Url::parse(raw)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
    };
    matches!((host(url), host(other)), (Some(a), Some(b)) if a == b)
}

async fn audit(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    peer: crate::auth::Peer,
    kind: &str,
    detail: &str,
) {
    let actor = crate::routes::access::auth::actor(state, headers).await;
    crate::routes::access::auth::audit(
        state,
        kind,
        Some(&actor),
        &crate::auth::client_ip(headers, peer.0),
        detail,
    )
    .await;
}
