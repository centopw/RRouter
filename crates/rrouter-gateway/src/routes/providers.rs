//! `/api/models/providers` — provider shorthands and operator-defined providers.
//!
//! A provider's code is the segment model refs use in place of its id, and it must be
//! unique in the instance: two codes mapping to one provider would be a second spelling,
//! two providers sharing one code would make a ref ambiguous. Built-in providers can only
//! have their code changed; a custom provider also owns a display name, a protocol and a
//! base URL, and lives in the same id namespace as a compiled one.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use rrouter_core::Error;
use rrouter_store::ProviderProfile;
use serde_json::{json, Value};

use super::{admin_error, body_json, ok_json};
use crate::provider_catalog::{self, MAX_CODE_LEN};
use crate::state::AppState;

/// Longest display name accepted for a custom provider.
const MAX_NAME_LEN: usize = 64;

/// Marker for the one-time legacy custom-endpoint data migration (schema v50's
/// `data_migrations` ledger).
const LEGACY_ENDPOINTS_MIGRATION: &str = "custom-endpoint-providers";

/// What [`migrate_legacy_custom_endpoints`] did, for the startup log and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacyEndpointReport {
    /// Accounts moved onto a newly created custom provider.
    pub migrated: usize,
    /// Legacy-looking accounts deliberately left alone: the override names the provider's
    /// own host, or the name/URL cannot make a valid provider.
    pub skipped: usize,
}

/// `PATCH /api/models/providers/{id}` with `{code}`.
pub async fn patch(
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
    let Some(code) = value
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
    else {
        return admin_error(&Error::BadRequest("code is required".into()));
    };
    if let Err(e) = check_code(&state, code, &provider).await {
        return admin_error(&e);
    }
    match state.store.set_provider_code(&provider, code).await {
        Ok(true) => {}
        Ok(false) => return admin_error(&Error::NotFound(format!("provider {provider}"))),
        Err(e) => return admin_error(&e),
    }
    if let Err(e) = state.reload_providers().await {
        return admin_error(&e);
    }
    audit(
        &state,
        &headers,
        peer,
        "provider_code_changed",
        &format!("{provider} code {code}"),
    )
    .await;
    ok_json(provider_json(&state, &provider))
}

/// `POST /api/models/providers` with `{name, code?, base_url, dialect}`.
///
/// `dialect` is `openai` (Chat Completions) or `anthropic` (Messages). The id is derived
/// from the name and de-duplicated, so a repeated name never fails the request.
pub async fn create(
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

/// Persist one operator-defined provider and publish it: the one write path shared by
/// `POST /api/models/providers` and the legacy custom-endpoint migration, so the two can
/// never drift on code uniqueness or on when the catalog sees the row.
async fn insert_custom_provider(
    state: &Arc<AppState>,
    profile: &ProviderProfile,
) -> Result<(), Error> {
    check_code(state, &profile.code, &profile.provider).await?;
    state.store.create_custom_provider(profile).await?;
    state.reload_providers().await
}

/// `DELETE /api/models/providers/{id}` — only an operator-defined provider, and only
/// when no account still routes through it.
pub async fn delete(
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

/// One provider as the admin API shows it. `custom` rows carry their transport; built-ins
/// omit the fields the binary owns.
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
    })
}

/// Validate a shorthand against the syntax and the instance's unique namespace.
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

/// A provider id derived from `name`, suffixed when the id namespace already has it.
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

/// Parse and normalize the operator's base URL: an http(s) origin or path, without a
/// query or fragment, trailing slash removed. The proxy grafts the provider's path onto
/// the origin, so a full chat URL is accepted and read the same way.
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

/// Move the named api-key accounts the pre-custom-provider dashboard created as "custom
/// endpoints" onto operator-defined providers of their own.
///
/// One-time and idempotent: the schema-v50 `data_migrations` row means a restart never
/// re-reads the table, and a clean pass leaves nothing that still matches anyway. The
/// dashboard's own rule decides what a custom endpoint is (`isCustomConnection` in
/// `ui/src/pages/providers/types.ts`): an api-key account on `openai`/`anthropic` with a
/// `base_url_override`, looked at together with the account name (see
/// [`rrouter_store::Store::legacy_custom_endpoints`]). Two accounts are deliberately left
/// alone: one whose override names the compiled provider's own host (a redundant override
/// on a real key), and one whose name or URL cannot make a valid provider.
///
/// Each migrated account becomes a provider exactly as `POST /api/models/providers` makes
/// one — [`unique_id`] for the id, the shortest unused [`provider_catalog::slug`] for the
/// code, the account name as display name, and its protocol provider as dialect — through
/// the same [`insert_custom_provider`] write. The account keeps its `base_url_override`
/// (that is the address dispatch uses), and `custom`/`upstream` model rows follow it only
/// when no other account still serves that protocol provider; otherwise the rows cannot be
/// attributed to one endpoint and stay where they are.
///
/// Must run with the provider catalog loaded: the id and code derivations ask it which
/// compiled providers exist. Startup loads it before the state is built.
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
    // How many accounts still serve each protocol provider. A provider whose only account
    // is the endpoint being migrated can hand its non-catalog model rows over safely.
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
            // A named key pointed at its provider's own published host: no custom intent.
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
            };
            insert_custom_provider(state, &profile).await?;
            // The provider exists before the account points at it. If the move fails, the
            // provider must not survive as an orphan, so undo it and retry next start.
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
                super::auth::audit(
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

/// The shortest code derived from `name` that the instance has not claimed.
///
/// The API's default omits the suffix loop because a client can fix a clash itself; a
/// migration cannot ask, so it walks `name`, `name-2`, … and only stops when
/// [`check_code`] accepts one.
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

/// Whether `url` names the observable host as `other`. An override that points at the
/// compiled provider's own published endpoint is a redundant override, not a custom
/// endpoint, so the migration leaves that account where it is.
fn same_host(url: &str, other: &str) -> bool {
    let host = |raw: &str| {
        reqwest::Url::parse(raw)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
    };
    matches!((host(url), host(other)), (Some(a), Some(b)) if a == b)
}

/// One audit row for a provider mutation; best effort, like every other admin trail.
async fn audit(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    peer: crate::auth::Peer,
    kind: &str,
    detail: &str,
) {
    let actor = super::auth::actor(state, headers).await;
    super::auth::audit(
        state,
        kind,
        Some(&actor),
        &crate::auth::client_ip(headers, peer.0),
        detail,
    )
    .await;
}
