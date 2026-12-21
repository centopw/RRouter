mod audit;
pub(crate) mod auth;
mod keys;
mod oauth;
pub(crate) mod teams;
mod users;

use std::sync::Arc;

use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/teams", get(teams::list))
        .route("/teams/{id}", get(teams::get))
        .route("/teams/{id}/members", get(teams::members))
        .route("/teams/{id}/keys", get(teams::keys))
}

pub(crate) fn api_team_admin() -> Router<Arc<AppState>> {
    Router::new()
        .route("/teams/{id}/members", post(teams::add_member))
        .route(
            "/teams/{id}/members/{user_id}",
            axum::routing::delete(teams::remove_member),
        )
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route("/keys", get(keys::list).post(keys::create))
        .route("/keys/{id}", patch(keys::update).delete(keys::remove))
        .route(
            "/keys/{id}/models",
            get(keys::list_models).put(keys::put_models),
        )
        .route("/playground/key", post(keys::ensure_playground))
        .route("/teams", post(teams::create))
        .route("/teams/{id}", patch(teams::update).delete(teams::remove))
        .route("/audit", get(audit::list))
        .route("/users", get(users::list))
        .route("/users/{id}", put(users::update).delete(users::remove))
        .route(
            "/users/invites",
            get(auth::list_invites).post(auth::create_invite),
        )
        .route(
            "/users/invites/{id}",
            axum::routing::delete(auth::revoke_invite),
        )
        .route("/oauth/providers", get(oauth::providers))
        .route("/oauth/{provider}/start", post(oauth::start))
        .route("/oauth/{provider}/status/{id}", get(oauth::status))
        .route("/oauth/{provider}/complete", post(oauth::complete))
        .route(
            "/oauth/{provider}/{id}",
            axum::routing::delete(oauth::cancel),
        )
}

pub(crate) fn auth_api() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/auth/state", get(auth::state))
        .route("/api/auth/setup", post(auth::setup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/refresh", post(auth::refresh))
        .route("/api/auth/recover", post(auth::recover))
        .route("/api/auth/invites/{token}", get(auth::invite))
        .route("/api/auth/me", get(auth::me).put(auth::update_me))
        .route(
            "/api/auth/me/sessions/revoke-others",
            post(auth::revoke_other_sessions),
        )
        .route(
            "/api/auth/me/sessions/{id}",
            axum::routing::delete(auth::revoke_session),
        )
        .route("/api/auth/signup", post(auth::signup))
}
