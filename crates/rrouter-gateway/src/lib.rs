pub mod auth;
pub mod auth_cache;
pub mod claude_code;
pub mod combo_meta;
pub mod config;
pub mod context_analytics;
pub mod doctor;
pub mod edge;
pub mod egress;
pub mod egress_deploy;
pub mod error;
pub mod events;
pub mod free_mode;
pub mod guardrail;
pub mod headers;
pub mod limits;
pub mod logging;
pub mod maintenance;
pub mod metrics;
pub mod model_shapes;
pub mod models_registry;
pub mod probe;
pub mod provider_catalog;
pub mod provider_usage;
pub mod proxy;
pub mod quota_ping;
pub mod quota_ping_plan;
pub mod redaction;
pub mod redis_coord;
pub mod routes;
pub mod semantic;
pub mod settings;
pub mod state;
pub mod syslog;
pub mod telemetry;
pub mod ui;
pub mod updates;
pub mod webhooks;

use std::sync::Arc;

use axum::extract::Request;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_MAX_AGE, AUTHORIZATION, VARY,
};
use axum::http::{HeaderMap, HeaderValue};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;

pub use config::Config;
pub use state::AppState;

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn auth_header(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let trimmed = value.trim();
        let token = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
            .unwrap_or(trimmed);
        if !token.is_empty() {
            return Some(token.trim().to_string());
        }
    }
    headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn app(state: Arc<AppState>) -> Router {
    spawn_model_sync(&state);
    spawn_free_catalog_sync(&state);
    spawn_provider_usage(&state);
    spawn_quota_ping(&state);
    spawn_doctor(&state);
    state.spawn_egress_health(std::time::Duration::from_secs(5));
    updates::spawn_daily(&state);
    routes::evals::sweep_orphan_runs(&state);
    routes::probes::sweep_orphan_runs(&state);
    doctor::sweep_orphan_runs(&state);
    let api_read = Router::new()
        .route("/usage", get(routes::usage::list))
        .route("/usage/export.csv", get(routes::usage::export_csv))
        .route("/usage/summary", get(routes::usage::summary))
        .route("/usage/series", get(routes::usage::series))
        .route("/usage/context-waste", get(routes::usage::context_waste))
        .route("/usage/{request_id}", get(routes::usage::detail))
        .route("/doctor", get(routes::doctor::get))
        .route("/compression/stats", get(routes::compression::stats))
        .route("/models", get(routes::models::registry_list))
        .route("/models/count", get(routes::models::registry_count))
        .route("/model-presets", get(routes::model_presets::list))
        .route("/model-presets/active", get(routes::model_presets::active))
        .route("/model-presets/{id}", get(routes::model_presets::get))
        .route("/models/providers", get(routes::models::providers))
        .route("/templates", get(routes::templates::list))
        .route("/templates/{id}", get(routes::templates::get))
        .route("/templates/{id}/versions", get(routes::templates::versions))
        .route("/evals/suites", get(routes::evals::list_suites))
        .route("/evals/suites/{id}", get(routes::evals::get_suite))
        .route("/evals/runs", get(routes::evals::list_runs))
        .route("/evals/runs/{id}", get(routes::evals::get_run))
        .route("/probes/runs/{id}", get(routes::probes::get_run))
        .route("/probes/latest", get(routes::probes::latest))
        .route("/connections", get(routes::connections::list))
        .route("/connections/{id}", get(routes::connections::get))
        .route("/teams", get(routes::teams::list))
        .route("/teams/{id}", get(routes::teams::get))
        .route("/teams/{id}/members", get(routes::teams::members))
        .route("/teams/{id}/keys", get(routes::teams::keys))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_reader,
        ));

    let api_team_admin = Router::new()
        .route("/teams/{id}/members", post(routes::teams::add_member))
        .route(
            "/teams/{id}/members/{user_id}",
            axum::routing::delete(routes::teams::remove_member),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_team_admin,
        ));

    let api = Router::new()
        .route("/connections", post(routes::connections::create))
        .route(
            "/connections/{id}",
            patch(routes::connections::update).delete(routes::connections::remove),
        )
        .route("/connections/{id}/test", post(routes::connections::test))
        .route("/keys", get(routes::keys::list).post(routes::keys::create))
        .route(
            "/keys/{id}",
            patch(routes::keys::update).delete(routes::keys::remove),
        )
        .route(
            "/keys/{id}/models",
            get(routes::keys::list_models).put(routes::keys::put_models),
        )
        .route("/playground/key", post(routes::keys::ensure_playground))
        .route(
            "/aliases",
            get(routes::models::list_aliases)
                .post(routes::models::create_alias)
                .put(routes::models::update_alias)
                .delete(routes::models::delete_alias),
        )
        .route("/disabled/{model}", put(routes::models::disable))
        .route("/disabled/{model}/enable", put(routes::models::enable))
        .route("/model-presets", post(routes::model_presets::create))
        .route(
            "/model-presets/{id}",
            patch(routes::model_presets::update).delete(routes::model_presets::remove),
        )
        .route(
            "/model-presets/{id}/duplicate",
            post(routes::model_presets::duplicate),
        )
        .route(
            "/model-presets/{id}/layout",
            put(routes::model_presets::save_layout),
        )
        .route(
            "/model-groups/{group_id}/access",
            put(routes::model_presets::set_group_access),
        )
        .route(
            "/model-presets/{id}/default",
            post(routes::model_presets::set_default),
        )
        .route(
            "/models/sync",
            post(routes::models::sync).get(routes::models::sync_status),
        )
        .route("/models/fetch", post(routes::models::fetch))
        .route("/models/providers", post(routes::providers::create))
        .route(
            "/models/providers/{id}",
            patch(routes::providers::patch).delete(routes::providers::delete),
        )
        .route(
            "/models/custom",
            post(routes::models::custom).delete(routes::models::delete_custom),
        )
        .route("/models/test", post(routes::models::test))
        .route(
            "/free-mode",
            get(routes::free_mode::get)
                .patch(routes::free_mode::patch)
                .delete(routes::free_mode::remove),
        )
        .route(
            "/egress",
            get(routes::egress::list).post(routes::egress::create),
        )
        .route("/egress/pool", get(routes::egress::list))
        .route("/egress/health", post(routes::egress::health))
        .route("/egress/onboard", post(routes::egress::onboard))
        .route("/egress/deploy", post(egress_deploy::deploy))
        .route(
            "/egress/{id}",
            get(routes::egress::get)
                .patch(routes::egress::patch)
                .delete(routes::egress::remove),
        )
        .route("/free-mode/models", patch(routes::free_mode::patch_model))
        .route("/free-mode/probe", post(routes::free_mode::probe))
        .route("/free-mode/import", post(routes::free_mode::import))
        .route("/free-mode/discover", post(routes::free_mode::discover))
        .route("/route/explain", post(routes::explain::explain))
        .route("/capabilities", get(routes::capabilities::list))
        .route(
            "/combos",
            get(routes::combos::list)
                .post(routes::combos::create)
                .delete(routes::combos::remove),
        )
        .route("/templates", post(routes::templates::create))
        .route(
            "/templates/{id}",
            put(routes::templates::update).delete(routes::templates::remove),
        )
        .route("/evals/suites", post(routes::evals::create_suite))
        .route(
            "/evals/suites/{id}",
            patch(routes::evals::update_suite).delete(routes::evals::delete_suite),
        )
        .route("/evals/suites/{id}/cases", post(routes::evals::create_case))
        .route(
            "/evals/suites/{id}/cases/{case_id}",
            axum::routing::delete(routes::evals::delete_case),
        )
        .route("/evals/runs", post(routes::evals::start_run))
        .route("/probes", post(routes::probes::start))
        .route("/probes/runs/{id}/apply", post(routes::probes::apply))
        .route("/teams", post(routes::teams::create))
        .route(
            "/teams/{id}",
            patch(routes::teams::update).delete(routes::teams::remove),
        )
        .route("/accounts/quotas", get(routes::quotas::list))
        .route("/accounts/usage", get(routes::quotas::usage))
        .route(
            "/accounts/usage/{id}/history",
            get(routes::quotas::usage_history),
        )
        .route("/quota-pings", get(routes::quota_pings::list))
        .route(
            "/quota-pings/{connection_id}",
            put(routes::quota_pings::update),
        )
        .route(
            "/accounts/quotas/{id}",
            put(routes::quotas::update).delete(routes::quotas::remove),
        )
        .route("/audit", get(routes::audit::list))
        .route(
            "/usage/{request_id}",
            axum::routing::delete(routes::usage::remove),
        )
        .route("/usage/{request_id}/capture", get(routes::usage::capture))
        .route("/usage/{request_id}/replay", post(routes::replay::replay))
        .route(
            "/usage/requests/{request_id}/replay",
            post(routes::replay::replay),
        )
        .route("/doctor/run", post(routes::doctor::start_run))
        .route("/doctor/preview", get(routes::doctor::preview))
        .route(
            "/doctor/findings/{fingerprint}",
            put(routes::doctor::dismiss_finding),
        )
        .route(
            "/webhooks",
            get(routes::webhooks::list).post(routes::webhooks::create),
        )
        .route("/webhooks/status", get(routes::webhooks::status))
        .route(
            "/webhooks/{id}",
            patch(routes::webhooks::update).delete(routes::webhooks::remove),
        )
        .route("/users", get(routes::users::list))
        .route(
            "/users/{id}",
            put(routes::users::update).delete(routes::users::remove),
        )
        .route(
            "/users/invites",
            get(routes::auth::list_invites).post(routes::auth::create_invite),
        )
        .route(
            "/users/invites/{id}",
            axum::routing::delete(routes::auth::revoke_invite),
        )
        .route("/system", get(routes::system::system))
        .route(
            "/system/logs",
            get(routes::system_logs::list)
                .put(routes::system_logs::update)
                .delete(routes::system_logs::clear),
        )
        .route(
            "/system/logs/{id}",
            axum::routing::delete(routes::system_logs::remove),
        )
        .route(
            "/settings",
            get(routes::settings::get_settings).put(routes::settings::put_settings),
        )
        .route("/update", get(routes::updates::status))
        .route("/update/check", post(routes::updates::check))
        .route("/update/download", post(routes::updates::download))
        .route("/update/apply", post(routes::updates::apply))
        .route(
            "/settings/retention/sweep",
            axum::routing::post(routes::settings::sweep_now),
        )
        .route("/update/settings", put(routes::updates::settings))
        .route("/oauth/providers", get(routes::oauth::providers))
        .route("/oauth/{provider}/start", post(routes::oauth::start))
        .route("/oauth/{provider}/status/{id}", get(routes::oauth::status))
        .route("/oauth/{provider}/complete", post(routes::oauth::complete))
        .route(
            "/oauth/{provider}/{id}",
            axum::routing::delete(routes::oauth::cancel),
        )
        .route("/ui/panels", get(ui::panels))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_admin,
        ))
        .merge(api_read)
        .merge(api_team_admin);

    let auth_api = Router::new()
        .route("/api/auth/state", get(routes::auth::state))
        .route("/api/auth/setup", post(routes::auth::setup))
        .route("/api/auth/login", post(routes::auth::login))
        .route("/api/auth/logout", post(routes::auth::logout))
        .route("/api/auth/refresh", post(routes::auth::refresh))
        .route("/api/auth/recover", post(routes::auth::recover))
        .route("/api/auth/invites/{token}", get(routes::auth::invite))
        .route(
            "/api/auth/me",
            get(routes::auth::me).put(routes::auth::update_me),
        )
        .route(
            "/api/auth/me/sessions/revoke-others",
            post(routes::auth::revoke_other_sessions),
        )
        .route(
            "/api/auth/me/sessions/{id}",
            axum::routing::delete(routes::auth::revoke_session),
        )
        .route("/api/auth/signup", post(routes::auth::signup))
        .route(
            "/api/model-presets/{id}/activate",
            post(routes::model_presets::activate),
        );

    let ops = Router::new()
        .route("/metrics", get(routes::metrics::scrape))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_admin,
        ));

    Router::new()
        .merge(auth_api)
        .route("/health", get(routes::health::health))
        .route("/ready", get(routes::health::ready))
        .route("/v1/models", get(v1_models))
        .route("/v1/models/search", get(routes::search::models))
        .route("/v1/models/{*id}", get(v1_model))
        .route("/v1/chat/completions", post(proxy::proxy))
        .route("/v1/messages", post(proxy::proxy))
        .route("/v1/responses", post(proxy::proxy))
        .route("/v1/responses/compact", post(proxy::compact))
        .route("/v1/messages/count_tokens", post(proxy::count_tokens))
        .route("/v1/embeddings", post(proxy::embeddings))
        .route("/v1/rerank", post(routes::rerank::rerank))
        .route("/v1/search", post(routes::search::search))
        .route(
            "/v1/files",
            post(routes::files::upload).get(routes::files::list),
        )
        .route("/v1/files/{id}", get(routes::files::get))
        .route("/v1/files/{id}/content", get(routes::files::content))
        .route(
            "/v1/batches",
            post(routes::batches::create).get(routes::batches::list),
        )
        .route("/v1/batches/{id}", get(routes::batches::get))
        .route("/v1/batches/{id}/cancel", post(routes::batches::cancel))
        .route("/v1/images/generations", post(proxy::images))
        .route("/v1/audio/speech", post(proxy::speech))
        .route("/v1/audio/transcriptions", post(proxy::transcriptions))
        .route("/v1/audio/voices", get(proxy::voices))
        .route("/", get(ui::index))
        .route("/app", get(ui::app_index))
        .route("/app/", get(ui::app_index))
        .route("/app/{*path}", get(ui::app_asset))
        .merge(ops)
        .merge(routes::ollama::router())
        .route("/{*path}", get(ui::asset))
        .nest("/api", api)
        .with_state(Arc::clone(&state))
        .layer(axum::middleware::from_fn_with_state(state, cors))
        .layer(axum::middleware::from_fn(headers::harden))
}

fn spawn_model_sync(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    START.call_once(|| {
        if let Some(handle) = models_registry::spawn_daily_sync(Arc::clone(state)) {
            let _ = MODEL_SYNC.set(handle);
        }
    });
}

static MODEL_SYNC: std::sync::OnceLock<tokio::task::JoinHandle<()>> = std::sync::OnceLock::new();

pub fn shutdown_model_sync() {
    if let Some(handle) = MODEL_SYNC.get() {
        handle.abort();
    }
}

fn spawn_free_catalog_sync(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() || state.config.load().port == 0 {
        return;
    }
    START.call_once(|| free_mode::spawn_catalog_sync(Arc::clone(state)));
}

fn spawn_provider_usage(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    START.call_once(|| provider_usage::spawn_refresh(Arc::clone(state)));
}

fn spawn_quota_ping(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    START.call_once(|| quota_ping::spawn(Arc::clone(state)));
}

fn spawn_doctor(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    START.call_once(|| {
        let _ = doctor::spawn(state);
    });
}

async fn cors(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let origin = req
        .headers()
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let preflight = req.method() == axum::http::Method::OPTIONS;
    let mut response = if preflight {
        Response::new(axum::body::Body::empty())
    } else {
        next.run(req).await
    };
    let Some(origin) = origin else {
        return response;
    };
    let Some(allow) = state.config.load().cors_origin_for(&origin) else {
        return response;
    };
    let headers = response.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&allow) {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, v);
        headers.append(VARY, HeaderValue::from_static("origin"));
    }
    headers.insert(
        ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    headers.insert(
        ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "content-type, authorization, x-api-key, x-admin-token, anthropic-version, \
             anthropic-beta, x-rrouter-playground",
        ),
    );
    headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    response
}

async fn require_admin(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let facts = probe(&state, &req);
    match access(&state, &facts).await {
        Ok(Access::Admin) => next.run(req).await,
        Ok(Access::Reader) => admin_forbidden(
            facts.dialect,
            "role_required",
            "this account cannot administer the gateway",
        ),
        Err(response) => *response,
    }
}

async fn require_reader(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let facts = probe(&state, &req);
    match access(&state, &facts).await {
        Ok(_) if facts.safe_method => next.run(req).await,
        Ok(_) => admin_forbidden(
            facts.dialect,
            "role_required",
            "this account cannot administer the gateway",
        ),
        Err(response) => *response,
    }
}

async fn require_team_admin(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let facts = probe(&state, &req);
    match access(&state, &facts).await {
        Ok(Access::Admin) => next.run(req).await,
        Ok(Access::Reader) => {
            if !facts.csrf {
                return admin_forbidden(
                    facts.dialect,
                    "csrf_required",
                    "the x-rrouter-csrf header is required for this request",
                );
            }
            let Some(team) = team_id_from_path(req.uri().path()) else {
                return admin_forbidden(
                    facts.dialect,
                    "role_required",
                    "this account cannot manage that team",
                );
            };
            let Some(user) = state.auth.current_user(&state.store, req.headers()).await else {
                return admin_forbidden(
                    facts.dialect,
                    "role_required",
                    "this account cannot manage that team",
                );
            };
            match state.store.team_member_role(team, user.id).await {
                Ok(Some(rrouter_store::TeamRole::TeamAdmin)) => next.run(req).await,
                Ok(_) => admin_forbidden(
                    facts.dialect,
                    "role_required",
                    "this account cannot manage that team",
                ),
                Err(e) => error::error_response(facts.dialect, &e),
            }
        }
        Err(response) => *response,
    }
}

fn team_id_from_path(path: &str) -> Option<uuid::Uuid> {
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    while let Some(segment) = segments.next() {
        if segment == "teams" {
            return segments
                .next()
                .and_then(|raw| uuid::Uuid::parse_str(raw).ok());
        }
    }
    None
}

enum Access {
    Admin,
    Reader,
}

struct Probe {
    dialect: rrouter_core::Dialect,
    safe_method: bool,
    presented: Option<String>,
    session: Option<String>,
    csrf: bool,
    loopback: bool,
}

fn probe(state: &AppState, req: &Request) -> Probe {
    Probe {
        dialect: state::dialect_of(req.uri()),
        safe_method: matches!(
            req.method(),
            &axum::http::Method::GET | &axum::http::Method::HEAD | &axum::http::Method::OPTIONS
        ),
        presented: admin_credential(req.headers()),
        session: state.auth.session_token(req.headers()),
        csrf: auth::csrf_ok(req.headers()),
        loopback: req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|ci| ci.0.ip().is_loopback())
            .unwrap_or(true),
    }
}

async fn access(state: &Arc<AppState>, facts: &Probe) -> Result<Access, Box<Response>> {
    let dialect = facts.dialect;
    let config = state.config.load();
    if let Some(expected) = config.admin_token.as_deref() {
        if facts
            .presented
            .as_deref()
            .is_some_and(|presented| constant_time_eq(presented, expected))
        {
            return Ok(Access::Admin);
        }
    }
    if let Some(token) = facts.session.as_deref() {
        if let Some(claims) = state.auth.verify_session(token) {
            match state.store.session_user(&claims.sid, now_unix()).await {
                Ok(Some(user)) if !user.is_admin() => return Ok(Access::Reader),
                Ok(Some(_)) if !facts.safe_method && !facts.csrf => {
                    return Err(Box::new(admin_forbidden(
                        dialect,
                        "csrf_required",
                        "the x-rrouter-csrf header is required for this request",
                    )))
                }
                Ok(Some(_)) => return Ok(Access::Admin),
                Ok(None) => {}
                Err(e) => return Err(Box::new(error::error_response(dialect, &e))),
            }
        }
    }
    if config.admin_token.is_none() && facts.loopback {
        return Ok(Access::Admin);
    }
    let key = match facts.presented.as_deref() {
        Some(token) if token.starts_with(rrouter_store::API_KEY_PREFIX) => {
            state.live_api_key(token).await
        }
        _ => Ok(None),
    };
    match key {
        Ok(Some(key)) if key.scope == rrouter_store::KeyScope::Admin => Ok(Access::Admin),
        Ok(Some(_)) => Err(Box::new(admin_required(dialect))),
        Ok(None) if config.admin_token.is_some() => Err(Box::new(admin_unauthorized(dialect))),
        Ok(None) => Err(Box::new(admin_loopback_only(dialect))),
        Err(e) => Err(Box::new(error::error_response(dialect, &e))),
    }
}

fn admin_credential(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let value = value.trim();
        let token = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
            .unwrap_or(value)
            .trim();
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn constant_time_eq(presented: &str, expected: &str) -> bool {
    let a = presented.as_bytes();
    let b = expected.as_bytes();
    let mut diff = (a.len() ^ b.len()) as u64;
    for i in 0..a.len().max(b.len()) {
        let left = a.get(i).copied().unwrap_or(0);
        let right = b.get(i).copied().unwrap_or(0);
        diff |= u64::from(left ^ right);
    }
    diff == 0
}

pub(crate) fn overloaded_response(inbound: rrouter_core::Dialect) -> Response {
    let obj = error::error_object_with(
        axum::http::StatusCode::SERVICE_UNAVAILABLE.as_u16(),
        "too many concurrent requests; retry shortly",
        Some("overloaded"),
    );
    let body = match inbound {
        rrouter_core::Dialect::AnthropicMessages => {
            serde_json::json!({"type": "error", "error": obj})
        }
        _ => serde_json::json!({"error": obj}),
    };
    let mut resp = (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(body),
    )
        .into_response();
    resp.headers_mut().insert(
        axum::http::header::RETRY_AFTER,
        HeaderValue::from_static("1"),
    );
    resp
}

async fn v1_models(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let _permit = match state.acquire_slot().await {
        Ok(Some(permit)) => permit,
        Ok(None) => return overloaded_response(rrouter_core::Dialect::OpenAiChat),
        Err(e) => return error::error_response(rrouter_core::Dialect::OpenAiChat, &e),
    };
    routes::models::list_models(axum::extract::State(state), headers).await
}

async fn v1_model(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let _permit = match state.acquire_slot().await {
        Ok(Some(permit)) => permit,
        Ok(None) => return overloaded_response(rrouter_core::Dialect::OpenAiChat),
        Err(e) => return error::error_response(rrouter_core::Dialect::OpenAiChat, &e),
    };
    routes::models::get_model(
        axum::extract::State(state),
        headers,
        axum::extract::Path(id),
    )
    .await
}

fn admin_required(dialect: rrouter_core::Dialect) -> Response {
    error::error_response(
        dialect,
        &rrouter_core::Error::Forbidden {
            code: "admin_required",
            message: "admin API requires an admin-scoped key or RROUTER_ADMIN_TOKEN".into(),
        },
    )
}

fn admin_forbidden(dialect: rrouter_core::Dialect, code: &'static str, message: &str) -> Response {
    error::error_response(
        dialect,
        &rrouter_core::Error::Forbidden {
            code,
            message: message.to_string(),
        },
    )
}

fn admin_loopback_only(dialect: rrouter_core::Dialect) -> Response {
    let mut resp = error::error_response(
        dialect,
        &rrouter_core::Error::Unauthorized(
            "admin API is loopback-only (set RROUTER_ADMIN_TOKEN to serve it remotely)".into(),
        ),
    );
    *resp.status_mut() = axum::http::StatusCode::FORBIDDEN;
    resp
}

fn admin_unauthorized(dialect: rrouter_core::Dialect) -> Response {
    let obj = error::error_object_with(
        axum::http::StatusCode::UNAUTHORIZED.as_u16(),
        "admin API requires RROUTER_ADMIN_TOKEN (Authorization: Bearer … or x-admin-token)",
        Some("admin_unauthorized"),
    );
    let body = match dialect {
        rrouter_core::Dialect::AnthropicMessages => {
            serde_json::json!({"type": "error", "error": obj})
        }
        _ => serde_json::json!({"error": obj}),
    };
    (axum::http::StatusCode::UNAUTHORIZED, axum::Json(body)).into_response()
}
