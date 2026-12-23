mod doctor;
mod health;
mod metrics;
pub(crate) mod probes;
mod resources;
mod settings;
mod system;
mod system_logs;
mod updates;
mod webhooks;

use std::sync::Arc;

use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/doctor", get(doctor::get))
        .route("/probes/runs/{id}", get(probes::get_run))
        .route("/probes/latest", get(probes::latest))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route("/probes", post(probes::start))
        .route("/probes/runs/{id}/apply", post(probes::apply))
        .route("/doctor/run", post(doctor::start_run))
        .route("/doctor/preview", get(doctor::preview))
        .route(
            "/doctor/findings/{fingerprint}",
            put(doctor::dismiss_finding),
        )
        .route("/webhooks", get(webhooks::list).post(webhooks::create))
        .route("/webhooks/status", get(webhooks::status))
        .route(
            "/webhooks/{id}",
            patch(webhooks::update).delete(webhooks::remove),
        )
        .route("/system", get(system::system))
        .route("/system/resources", get(resources::resources))
        .route(
            "/system/logs",
            get(system_logs::list)
                .put(system_logs::update)
                .delete(system_logs::clear),
        )
        .route(
            "/system/logs/{id}",
            axum::routing::delete(system_logs::remove),
        )
        .route(
            "/settings",
            get(settings::get_settings).put(settings::put_settings),
        )
        .route("/update", get(updates::status))
        .route("/update/check", post(updates::check))
        .route("/update/download", post(updates::download))
        .route("/update/apply", post(updates::apply))
        .route("/settings/retention", get(settings::retention_status))
        .route(
            "/settings/retention/sweep",
            axum::routing::post(settings::sweep_now),
        )
        .route("/update/settings", put(updates::settings))
}

pub(crate) fn public() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health::health))
        .route("/ready", get(health::ready))
}

pub(crate) fn ops() -> Router<Arc<AppState>> {
    Router::new().route("/metrics", get(metrics::scrape))
}
