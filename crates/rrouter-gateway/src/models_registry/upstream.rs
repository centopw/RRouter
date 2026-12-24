use super::catalog::{cost_to_usd, SOURCE_CUSTOM, SOURCE_SYNCED, SOURCE_UPSTREAM};
use super::ollama::fetch_ollama;
use crate::model_shapes::FetchedModel;
use crate::provider_catalog;
use crate::routes::catalog::provider_refs::member_pair;
use crate::state::AppState;
use rrouter_auth::ProviderSpec;
use rrouter_core::Error;
use rrouter_store::{Connection, ModelRow};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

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
    if let Err(e) = fetch_upstream(&state, spec, &conn, false).await {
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
    refresh_providers(state, false).await
}

pub async fn refresh_and_sweep(state: &AppState) -> FetchAllReport {
    refresh_providers(state, true).await
}

async fn refresh_providers(state: &AppState, sweep: bool) -> FetchAllReport {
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
        match fetch_with(state, conn, sweep).await {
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
    fetch_with(state, conn, false).await
}

async fn fetch_with(
    state: &AppState,
    conn: &Connection,
    sweep: bool,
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
    fetch_upstream(state, spec, conn, sweep).await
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
    sweep: bool,
) -> rrouter_core::Result<FetchReport> {
    let (before, previous) = if sweep {
        (
            upstream_models(state, &conn.provider).await,
            state
                .store
                .provider_model_list(&conn.provider)
                .await
                .ok()
                .flatten(),
        )
    } else {
        (None, None)
    };
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, conn.id, |creds| {
            state.http_for(creds)
        })
        .await?;
    let http = state.http_for(&creds)?;

    let (status, items, complete) = if spec.id == rrouter_auth::antigravity::PROVIDER_ID {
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
        let (status, models, complete) = fetch_cca_models(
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
        (status, items, complete)
    } else if spec.id == rrouter_auth::qoder::PROVIDER_ID {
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
        (200, items, true)
    } else {
        let base = creds.base_url_override.as_deref().unwrap_or(spec.base_url);
        if conn.provider == "ollama" {
            let (items, complete) = fetch_ollama(&http, base).await?;
            (200, items, complete)
        } else {
            generic_fetch(&http, spec, conn, base, &creds).await?
        }
    };
    let complete = complete && items.len() <= provider_catalog::MAX_FETCHED_IDS;
    let report = store_fetched(state, conn, status, items, complete).await?;
    if conn.provider == "ollama" {
        state.planner.invalidate_models();
    }
    if let Some(before) = before {
        sweep_combo_members(state, conn, previous.as_ref(), &before, &report, complete).await;
    }
    Ok(report)
}

async fn generic_fetch(
    http: &reqwest::Client,
    spec: &'static ProviderSpec,
    conn: &Connection,
    base: &str,
    creds: &rrouter_auth::Credentials,
) -> rrouter_core::Result<(u16, Vec<FetchedModel>, bool)> {
    let mut url = match (creds.base_url_override.as_deref(), spec.models_url) {
        (Some(_), _) => provider_catalog::models_url(base),
        (None, Some(explicit)) => explicit.to_string(),
        (None, None) => provider_catalog::models_url(base),
    };
    if matches!(conn.provider.as_str(), "claude" | "anthropic") && !url.contains('?') {
        url.push_str("?limit=1000");
    }
    let headers = provider_catalog::provider_headers(spec, creds)?;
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
    let (items, readable) = provider_catalog::parse_models_checked(&body);
    let complete = readable && !provider_catalog::has_more_pages(&body);
    Ok((status, items, complete))
}

pub(super) async fn fetch_cca_models(
    http: &reqwest::Client,
    base: &str,
    access_token: &str,
    project: &str,
) -> rrouter_core::Result<(u16, Vec<rrouter_auth::antigravity::AvailableModel>, bool)> {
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
    let models = rrouter_auth::antigravity::available_models(&body);
    let complete = body
        .get("models")
        .and_then(Value::as_object)
        .is_some_and(|entries| entries.len() == models.len());
    Ok((status, models, complete))
}

async fn upstream_models(state: &AppState, provider: &str) -> Option<BTreeSet<String>> {
    match state.store.list_models().await {
        Ok(rows) => Some(
            rows.into_iter()
                .filter(|row| row.provider == provider && row.source == SOURCE_UPSTREAM)
                .map(|row| row.model)
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(
                provider,
                error = %error,
                "reading stored upstream models for a sweep failed; keeping combos as stored"
            );
            None
        }
    }
}

const SYNC_PRUNE_ACTOR: &str = "system:model-sync";

const COMBO_MEMBER_REMOVED: &str = "combo_member_removed";

#[cfg(test)]
static MARKER_STEPS: std::sync::Mutex<Vec<(String, &'static str)>> =
    std::sync::Mutex::new(Vec::new());

fn note_marker_step(provider: &str, step: &'static str) {
    #[cfg(test)]
    if let Ok(mut steps) = MARKER_STEPS.lock() {
        steps.push((provider.to_string(), step));
    }
    #[cfg(not(test))]
    let _ = (provider, step);
}

async fn sweep_combo_members(
    state: &AppState,
    conn: &Connection,
    previous: Option<&rrouter_store::ProviderModelList>,
    before: &BTreeSet<String>,
    report: &FetchReport,
    complete: bool,
) {
    if !complete || report.data.is_empty() {
        return;
    }
    let Some(previous) = previous.filter(|list| list.complete) else {
        return;
    };
    let connections = match state.store.list_connections(Some(&conn.provider)).await {
        Ok(connections) => connections,
        Err(error) => {
            tracing::warn!(provider = %conn.provider, error = %error, "reading connections for a combo sweep failed; keeping combos as stored");
            return;
        }
    };
    if connections.iter().filter(|conn| conn.is_active).count() != 1 {
        return;
    }
    let combos = match state.store.list_combos().await {
        Ok(combos) => combos,
        Err(error) => {
            tracing::warn!(error = %error, "reading combos for a model sweep failed; keeping combos as stored");
            return;
        }
    };
    if combos.is_empty() {
        return;
    }
    let mut custom: Vec<String> = Vec::new();
    let mut synced: Vec<String> = Vec::new();
    match state.store.list_models().await {
        Ok(rows) => {
            for row in rows {
                if row.provider != conn.provider {
                    continue;
                }
                if row.source == SOURCE_CUSTOM {
                    custom.push(row.model);
                } else if row.source == SOURCE_SYNCED {
                    synced.push(row.model);
                }
            }
        }
        Err(error) => {
            tracing::warn!(provider = %conn.provider, error = %error, "reading model rows for a combo sweep failed; keeping combos as stored");
            return;
        }
    }
    let old_list = rrouter_store::ProviderModelList {
        complete: previous.complete,
        upstream: before.len(),
        models: before.iter().chain(synced.iter()).cloned().collect(),
        custom: custom.clone(),
    };
    let new_list = rrouter_store::ProviderModelList {
        complete,
        upstream: report.data.len(),
        models: report.data.iter().chain(synced.iter()).cloned().collect(),
        custom,
    };
    let groups = state
        .store
        .default_model_preset()
        .await
        .ok()
        .flatten()
        .map(|preset| preset.layout.groups)
        .unwrap_or_default();
    let mut removals: HashMap<Uuid, Vec<String>> = HashMap::new();
    for combo in &combos {
        for member in &combo.models {
            let Some((provider, model)) = member_pair(state, &groups, member) else {
                continue;
            };
            if provider != conn.provider {
                continue;
            }
            let old = rrouter_router::member_listing_state(
                Some(&old_list),
                &state.catalog,
                &provider,
                &model,
            );
            let new = rrouter_router::member_listing_state(
                Some(&new_list),
                &state.catalog,
                &provider,
                &model,
            );
            if old == rrouter_router::MemberListingState::Missing
                && new == rrouter_router::MemberListingState::Missing
            {
                removals.entry(combo.id).or_default().push(member.clone());
            }
        }
    }
    if removals.is_empty() {
        return;
    }
    let (changed, _left_empty) = match state.store.prune_combo_members(&removals).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(provider = %conn.provider, error = %error, "pruning combo members a provider dropped failed");
            return;
        }
    };
    let changed: HashSet<Uuid> = changed.into_iter().collect();
    for combo in &combos {
        if !changed.contains(&combo.id) {
            continue;
        }
        let Some(dropped) = removals.get(&combo.id) else {
            continue;
        };
        let after = match state.store.get_combo(&combo.name).await {
            Ok(combo) => combo,
            Err(error) => {
                tracing::warn!(combo = %combo.name, error = %error, "reading a combo after pruning failed; no audit written");
                continue;
            }
        };
        let Some(after) = after else {
            continue;
        };
        for member in dropped {
            if after.models.contains(member) {
                continue;
            }
            tracing::info!(
                combo = %combo.name,
                member,
                provider = %conn.provider,
                "combo member removed: no longer in the provider's model list"
            );
            let detail = format!(
                "combo {} · member {} · no longer in {}'s model list",
                combo.name, member, conn.provider
            );
            if crate::settings::record_audit() {
                if let Err(error) = state
                    .store
                    .record_audit(
                        COMBO_MEMBER_REMOVED,
                        Some(SYNC_PRUNE_ACTOR),
                        None,
                        Some(&detail),
                    )
                    .await
                {
                    tracing::warn!(combo = %combo.name, member, error = %error, "combo member removal audit failed");
                }
            }
        }
    }
}

pub(super) async fn store_fetched(
    state: &AppState,
    conn: &Connection,
    status: u16,
    mut items: Vec<FetchedModel>,
    complete: bool,
) -> rrouter_core::Result<FetchReport> {
    let truncated = items.len() > provider_catalog::MAX_FETCHED_IDS;
    items.truncate(provider_catalog::MAX_FETCHED_IDS);
    let marker_key = rrouter_store::provider_model_list_key(&conn.provider);
    if !items.is_empty() {
        let pending = json!({"complete": false, "at": crate::now_unix()});
        state
            .store
            .set_kv_setting(&marker_key, &pending.to_string())
            .await?;
        note_marker_step(&conn.provider, "pending");
    }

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
    note_marker_step(&conn.provider, "rows");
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
    if !keep.is_empty() {
        let marker = json!({"complete": complete && !truncated, "at": crate::now_unix()});
        state
            .store
            .set_kv_setting(&marker_key, &marker.to_string())
            .await?;
        note_marker_step(&conn.provider, "marker");
    }
    state.planner.invalidate_models();
    note_marker_step(&conn.provider, "invalidate");
    let ids: Vec<String> = items.into_iter().map(|item| item.id).collect();
    Ok(FetchReport {
        provider: conn.provider.clone(),
        status,
        count: ids.len(),
        added,
        data: ids,
    })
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
    use super::super::catalog::{
        is_probe_usable_row, SOURCE_CUSTOM, SOURCE_SYNCED, SOURCE_UPSTREAM,
    };
    use super::{fetch_cca_models, refresh_all, refresh_and_sweep, store_fetched, MARKER_STEPS};

    use crate::provider_catalog;
    use crate::state::AppState;
    use rrouter_core::Error;
    use rrouter_store::ModelRow;
    use serde_json::json;

    use std::sync::Arc;
    use uuid::Uuid;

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

        let (status, models, complete) = fetch_cca_models(
            &reqwest::Client::new(),
            &server.uri(),
            "at-antigravity",
            "proj-1",
        )
        .await
        .expect("catalogue");
        assert_eq!(status, 200);
        assert!(complete, "every catalogue entry parsed");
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
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            concurrency: std::sync::RwLock::new(None),
            ..AppState::new(
                store,
                http,
                crate::config::ConfigSnapshot::from(config),
                crate::auth::Auth::load(&data_dir, false),
            )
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
        store_fetched(&state, &conn, 200, parsed, true)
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
        store_fetched(&state, &conn, 200, fetched, true)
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
        store_fetched(&state, &conn, 200, Vec::new(), true)
            .await
            .expect("store fetched");
        let rows = store.list_models().await.expect("list");
        assert!(
            rows.iter()
                .any(|row| row.provider == "opencode" && row.model == "kept"),
            "an empty fetch must not wipe the provider's models: {rows:?}"
        );
    }

    async fn models_server(body: serde_json::Value) -> wiremock::MockServer {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/v1/models"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    async fn sweep_state(store: &Arc<rrouter_store::Store>, base: &str) -> Arc<AppState> {
        store
            .create_connection(
                "opencode",
                "api_key",
                rrouter_auth::Credentials {
                    api_key: Some("sk-test".into()),
                    base_url_override: Some(base.to_string()),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("connection");
        let state = test_state(Arc::clone(store));
        state.reload_providers().await.expect("providers");
        state
    }

    fn source_row(provider: &str, model: &str, source: &str) -> ModelRow {
        ModelRow {
            provider: provider.into(),
            model: model.into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: source.into(),
            updated_at: 0,
        }
    }

    async fn combo_members(store: &rrouter_store::Store, name: &str) -> Vec<String> {
        store
            .get_combo(name)
            .await
            .expect("read combo")
            .unwrap_or_else(|| panic!("{name} missing"))
            .models
    }

    async fn ghost_combo(store: &rrouter_store::Store) {
        for row in [
            source_row("opencode", "keep", SOURCE_UPSTREAM),
            source_row("opencode", "gone", SOURCE_UPSTREAM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        store
            .upsert_combo("chain", &["opencode/gone".into(), "opencode/keep".into()])
            .await
            .expect("combo");
    }

    #[tokio::test]
    async fn one_sync_that_lacks_a_model_does_not_remove_the_combo_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        let summary = refresh_and_sweep(&state).await;
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        let models: Vec<String> = store
            .list_models()
            .await
            .expect("list")
            .into_iter()
            .map(|row| row.model)
            .collect();
        assert!(!models.contains(&"gone".to_string()), "{models:?}");
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"],
            "one missing list only drops the row"
        );
        let list = store
            .provider_model_list("opencode")
            .await
            .expect("read")
            .expect("marker");
        assert!(list.complete);
        assert_eq!(list.upstream, 1);
    }

    #[tokio::test]
    async fn two_consecutive_complete_syncs_remove_the_missing_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        refresh_and_sweep(&state).await;
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(combo_members(&store, "chain").await, vec!["opencode/keep"]);
    }

    #[tokio::test]
    async fn a_model_relisted_between_syncs_keeps_its_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        refresh_and_sweep(&state).await;
        store
            .upsert_model(&source_row("opencode", "gone", SOURCE_UPSTREAM))
            .await
            .expect("relist");
        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"]
        );
    }

    #[tokio::test]
    async fn the_last_member_of_a_combo_is_never_removed() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        store
            .upsert_combo("only", &["opencode/ghost".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "only").await,
            vec!["opencode/ghost"],
            "a combo is never emptied by the sweep"
        );
    }

    #[tokio::test]
    async fn a_custom_row_keeps_the_member_across_syncs() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        store
            .upsert_model(&source_row("opencode", "pinned", SOURCE_CUSTOM))
            .await
            .expect("custom");
        store
            .upsert_combo("chain", &["opencode/pinned".into(), "opencode/keep".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/pinned", "opencode/keep"]
        );
    }

    #[tokio::test]
    async fn two_active_accounts_leave_the_combo_alone() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        store
            .create_connection(
                "opencode",
                "api_key",
                rrouter_auth::Credentials {
                    api_key: Some("sk-second".into()),
                    base_url_override: Some(server.uri()),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("second connection");
        ghost_combo(&store).await;

        refresh_and_sweep(&state).await;
        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"]
        );
    }

    #[tokio::test]
    async fn a_failed_sync_leaves_the_marker_and_the_combo_alone() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/v1/models"))
            .respond_with(wiremock::ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        let summary = refresh_and_sweep(&state).await;
        assert_eq!(summary.errors.len(), 1, "{summary:?}");
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"]
        );
        assert_eq!(
            store.provider_model_list("opencode").await.expect("read"),
            None,
            "a failed fetch writes no list"
        );
    }

    #[tokio::test]
    async fn a_removal_writes_one_audit_event_naming_the_combo_and_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        refresh_and_sweep(&state).await;
        refresh_and_sweep(&state).await;
        let events = store
            .audit_events(None, None, 50, None)
            .await
            .expect("audit");
        let removal = events
            .iter()
            .find(|event| event.kind == "combo_member_removed")
            .unwrap_or_else(|| panic!("no removal event: {events:?}"));
        assert_eq!(removal.actor.as_deref(), Some("system:model-sync"));
        let detail = removal.detail.as_deref().expect("detail");
        assert!(detail.contains("chain"), "{detail}");
        assert!(detail.contains("opencode/gone"), "{detail}");
        assert!(
            detail.contains("no longer in opencode's model list"),
            "{detail}"
        );
    }

    #[tokio::test]
    async fn an_incomplete_list_decides_nothing() {
        for body in [
            json!({"data": [{"id": "keep"}], "has_more": true}),
            json!({"data": [{"id": "keep"}, {"id": ""}]}),
        ] {
            let server = models_server(body).await;
            let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
            let state = sweep_state(&store, &server.uri()).await;
            ghost_combo(&store).await;

            refresh_and_sweep(&state).await;
            refresh_and_sweep(&state).await;
            assert_eq!(
                combo_members(&store, "chain").await,
                vec!["opencode/gone", "opencode/keep"]
            );
            let list = store
                .provider_model_list("opencode")
                .await
                .expect("read")
                .expect("marker");
            assert!(!list.complete);
        }
    }

    #[tokio::test]
    async fn a_truncated_list_decides_nothing() {
        let mut data: Vec<serde_json::Value> = (0..=provider_catalog::MAX_FETCHED_IDS)
            .map(|index| json!({"id": format!("m{index}")}))
            .collect();
        data.push(json!({"id": "keep"}));
        let server = models_server(json!({"data": data})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        store
            .upsert_combo("only", &["opencode/ghost".into(), "opencode/keep".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "only").await,
            vec!["opencode/ghost", "opencode/keep"]
        );
        let list = store
            .provider_model_list("opencode")
            .await
            .expect("read")
            .expect("marker");
        assert!(!list.complete, "truncation at the id cap is incomplete");
    }

    #[tokio::test]
    async fn a_manual_fetch_never_removes_a_combo_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        ghost_combo(&store).await;

        refresh_all(&state).await;
        refresh_all(&state).await;
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"]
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

    async fn sweep_state_for(
        store: &Arc<rrouter_store::Store>,
        provider: &str,
        base: &str,
    ) -> Arc<AppState> {
        store
            .create_connection(
                provider,
                "api_key",
                rrouter_auth::Credentials {
                    api_key: Some("sk-test".into()),
                    access_token: Some("bearer-test".into()),
                    base_url_override: Some(base.to_string()),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("connection");
        let state = test_state(Arc::clone(store));
        state.reload_providers().await.expect("providers");
        state
    }

    #[tokio::test]
    async fn a_dropped_model_in_last_position_is_removed_when_another_member_remains() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        for row in [
            source_row("opencode", "keep", SOURCE_UPSTREAM),
            source_row("opencode", "ghosty", SOURCE_UPSTREAM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        store
            .upsert_combo("chain", &["opencode/keep".into(), "opencode/ghosty".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(combo_members(&store, "chain").await, vec!["opencode/keep"]);
    }

    #[tokio::test]
    async fn a_combo_of_only_dropped_models_keeps_every_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        for row in [
            source_row("opencode", "keep", SOURCE_UPSTREAM),
            source_row("opencode", "gone", SOURCE_UPSTREAM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        store
            .upsert_combo("chain", &["opencode/gone".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(combo_members(&store, "chain").await, vec!["opencode/gone"]);
    }

    #[tokio::test]
    async fn a_member_only_the_shipped_catalog_lists_survives_the_sweep() {
        let server = models_server(json!({"data": [{"id": "other"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state_for(&store, "claude", &server.uri()).await;
        store
            .upsert_model(&source_row("claude", "other", SOURCE_UPSTREAM))
            .await
            .expect("seed");
        store
            .upsert_combo("chain", &["claude/claude-sonnet-4-5".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["claude/claude-sonnet-4-5"]
        );
    }

    #[tokio::test]
    async fn a_custom_row_with_an_equivalent_name_keeps_the_member() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        for row in [
            source_row("opencode", "keep", SOURCE_UPSTREAM),
            source_row("opencode", "gone", SOURCE_UPSTREAM),
            source_row("opencode", "gone-20250101", SOURCE_CUSTOM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        store
            .upsert_combo("chain", &["opencode/gone".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(combo_members(&store, "chain").await, vec!["opencode/gone"]);
    }

    #[tokio::test]
    async fn one_complete_list_after_an_incomplete_one_removes_nothing() {
        let server = models_server(json!({"data": [{"id": "keep"}]})).await;
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let state = sweep_state(&store, &server.uri()).await;
        for row in [
            source_row("opencode", "keep", SOURCE_UPSTREAM),
            source_row("opencode", "gone", SOURCE_UPSTREAM),
        ] {
            store.upsert_model(&row).await.expect("seed");
        }
        store
            .set_kv_setting(
                &rrouter_store::provider_model_list_key("opencode"),
                &json!({"complete": false, "at": 1}).to_string(),
            )
            .await
            .expect("marker");
        store
            .upsert_combo("chain", &["opencode/gone".into(), "opencode/keep".into()])
            .await
            .expect("combo");

        refresh_and_sweep(&state).await;
        assert_eq!(
            combo_members(&store, "chain").await,
            vec!["opencode/gone", "opencode/keep"],
            "the previous list was incomplete, so nothing was proven gone"
        );
        let second = refresh_and_sweep(&state).await;
        assert!(second.errors.is_empty(), "{:?}", second.errors);
        assert_eq!(combo_members(&store, "chain").await, vec!["opencode/keep"]);
    }

    #[tokio::test]
    async fn the_marker_is_written_before_the_rows_and_invalidated_last() {
        let store = Arc::new(rrouter_store::Store::open_in_memory().expect("store"));
        let conn = store
            .create_connection(
                "marker-order",
                "api_key",
                rrouter_auth::Credentials::default(),
                None,
            )
            .await
            .expect("connection");
        let state = test_state(Arc::clone(&store));
        let items = provider_catalog::parse_models(&json!({"data": [{"id": "m"}]}));
        store_fetched(&state, &conn, 200, items, true)
            .await
            .expect("store fetched");
        let steps: Vec<&str> = MARKER_STEPS
            .lock()
            .map(|steps| {
                steps
                    .iter()
                    .filter(|(provider, _)| provider == "marker-order")
                    .map(|(_, step)| *step)
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            steps,
            vec!["pending", "rows", "marker", "invalidate"],
            "the pending marker must land before the rows, the real one after them, and the cache must go last"
        );
    }
}
