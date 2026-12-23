pub mod auth;
pub mod auth_cache;
pub mod claude_code;
pub mod combo_meta;
pub mod config;
pub mod context_analytics;
pub mod cut_text;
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
pub mod provider_icon;
pub mod provider_usage;
pub mod proxy;
pub mod quota_ping;
pub mod quota_ping_plan;
pub mod redaction;
pub mod redis_coord;
pub mod resources;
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
use axum::routing::{get, post};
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

pub const DOCS_BASE_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs");

pub fn app(state: Arc<AppState>) -> Router {
    spawn_model_sync(&state);
    spawn_free_catalog_sync(&state);
    spawn_provider_usage(&state);
    spawn_quota_ping(&state);
    spawn_doctor(&state);
    state.spawn_egress_health(std::time::Duration::from_secs(5));
    spawn_resources(&state);
    updates::spawn_daily(&state);
    routes::playground::evals::sweep_orphan_runs(&state);
    routes::operations::probes::sweep_orphan_runs(&state);
    doctor::sweep_orphan_runs(&state);
    let api_read = Router::new()
        .merge(routes::usage::api_read())
        .merge(routes::operations::api_read())
        .merge(routes::routing::api_read())
        .merge(routes::catalog::api_read())
        .merge(routes::playground::api_read())
        .merge(routes::accounts::api_read())
        .merge(routes::access::api_read())
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_reader,
        ));

    let api_team_admin = Router::new()
        .merge(routes::access::api_team_admin())
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_team_admin,
        ));

    let api = Router::new()
        .merge(routes::accounts::api())
        .merge(routes::access::api())
        .merge(routes::catalog::api())
        .merge(routes::routing::api())
        .merge(routes::playground::api())
        .merge(routes::operations::api())
        .merge(routes::usage::api())
        .route("/egress/deploy", post(egress_deploy::deploy))
        .route("/route/explain", post(routes::explain::explain))
        .route("/ui/panels", get(ui::panels))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            require_admin,
        ))
        .merge(api_read)
        .merge(api_team_admin)
        .method_not_allowed_fallback(crate::error::method_not_allowed);

    let auth_api = Router::new()
        .merge(routes::access::auth_api())
        .merge(routes::catalog::auth_api());

    let ops = Router::new().merge(routes::operations::ops()).route_layer(
        axum::middleware::from_fn_with_state(Arc::clone(&state), require_admin),
    );

    Router::new()
        .merge(auth_api)
        .merge(routes::operations::public())
        .route("/v1/models", get(v1_models))
        .route("/v1/models/{*id}", get(v1_model))
        .route("/v1/chat/completions", post(proxy::proxy))
        .route("/v1/messages", post(proxy::proxy))
        .route("/v1/responses", post(proxy::proxy))
        .route("/v1/responses/compact", post(proxy::compact))
        .route("/v1/messages/count_tokens", post(proxy::count_tokens))
        .route("/v1/embeddings", post(proxy::embeddings))
        .route("/v1/images/generations", post(proxy::images))
        .route("/v1/audio/speech", post(proxy::speech))
        .route("/v1/audio/transcriptions", post(proxy::transcriptions))
        .route("/v1/audio/voices", get(proxy::voices))
        .route("/", get(ui::index))
        .route("/app", get(ui::app_index))
        .route("/app/", get(ui::app_index))
        .route("/app/{*path}", get(ui::app_asset))
        .merge(ops)
        .merge(routes::wire::public())
        .merge(routes::wire::ollama::router())
        .route("/{*path}", axum::routing::any(ui::asset))
        .method_not_allowed_fallback(crate::error::method_not_allowed)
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

fn spawn_resources(state: &Arc<AppState>) {
    static START: std::sync::Once = std::sync::Once::new();
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    START.call_once(|| {
        let resources = Arc::clone(&state.resources);
        tokio::spawn(async move {
            loop {
                resources.refresh().await;
                tokio::time::sleep(std::time::Duration::from_secs(
                    crate::resources::INTERVAL_SECS,
                ))
                .await;
            }
        });
    });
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
                    "this request needs the x-rrouter-csrf: 1 header, which stops another \
                     site from submitting it with your session; the dashboard sends it, a \
                     script must add it",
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
                        "this request needs the x-rrouter-csrf: 1 header, which stops another \
                         site from submitting it with your session; the dashboard sends it, a \
                         script must add it",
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
    routes::catalog::models::list_models(axum::extract::State(state), headers).await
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
    routes::catalog::models::get_model(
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
