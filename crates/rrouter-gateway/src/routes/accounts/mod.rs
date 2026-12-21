mod connections;
mod egress;
mod quota_pings;
mod quotas;

use std::sync::Arc;

use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/connections", get(connections::list))
        .route("/connections/{id}", get(connections::get))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route("/connections", post(connections::create))
        .route(
            "/connections/{id}",
            patch(connections::update).delete(connections::remove),
        )
        .route("/connections/{id}/test", post(connections::test))
        .route("/egress", get(egress::list).post(egress::create))
        .route("/egress/pool", get(egress::list))
        .route("/egress/health", post(egress::health))
        .route("/egress/onboard", post(egress::onboard))
        .route(
            "/egress/{id}",
            get(egress::get).patch(egress::patch).delete(egress::remove),
        )
        .route("/accounts/quotas", get(quotas::list))
        .route("/accounts/usage", get(quotas::usage))
        .route("/accounts/usage/{id}/history", get(quotas::usage_history))
        .route("/quota-pings", get(quota_pings::list))
        .route("/quota-pings/{connection_id}", put(quota_pings::update))
        .route(
            "/accounts/quotas/{id}",
            put(quotas::update).delete(quotas::remove),
        )
}
