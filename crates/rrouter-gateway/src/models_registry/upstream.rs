use super::catalog::{cost_to_usd, SOURCE_UPSTREAM};
use super::ollama::fetch_ollama;
use crate::model_shapes::FetchedModel;
use crate::provider_catalog;
use crate::state::AppState;
use rrouter_auth::ProviderSpec;
use rrouter_core::Error;
use rrouter_store::{Connection, ModelRow};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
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
    let headers = provider_catalog::provider_headers(spec, &creds)?;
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

pub(super) async fn fetch_cca_models(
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

pub(super) async fn store_fetched(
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
    use super::{fetch_cca_models, refresh_all, store_fetched};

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
}
