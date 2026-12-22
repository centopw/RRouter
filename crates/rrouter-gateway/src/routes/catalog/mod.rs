mod capabilities;
mod combos;
mod model_presets;
pub(crate) mod models;
pub(crate) mod provider_refs;
pub mod providers;

use std::sync::Arc;

use axum::routing::{get, patch, post, put};
use axum::Router;

use crate::state::AppState;

pub(crate) fn api_read() -> Router<Arc<AppState>> {
    Router::new()
        .route("/models", get(models::registry_list))
        .route("/models/count", get(models::registry_count))
        .route("/model-presets", get(model_presets::list))
        .route("/model-presets/active", get(model_presets::active))
        .route("/model-presets/{id}", get(model_presets::get))
        .route("/models/providers", get(models::providers))
        .route("/models/providers/{id}/icon", get(providers::icon))
}

pub(crate) fn api() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/aliases",
            get(models::list_aliases)
                .post(models::create_alias)
                .put(models::update_alias)
                .delete(models::delete_alias),
        )
        .route("/disabled/{model}", put(models::disable))
        .route("/disabled/{model}/enable", put(models::enable))
        .route("/model-presets", post(model_presets::create))
        .route(
            "/model-presets/{id}",
            patch(model_presets::update).delete(model_presets::remove),
        )
        .route(
            "/model-presets/{id}/duplicate",
            post(model_presets::duplicate),
        )
        .route(
            "/model-presets/{id}/layout",
            put(model_presets::save_layout),
        )
        .route(
            "/model-groups/{group_id}/access",
            put(model_presets::set_group_access),
        )
        .route(
            "/model-presets/{id}/default",
            post(model_presets::set_default),
        )
        .route("/models/sync", post(models::sync).get(models::sync_status))
        .route("/models/fetch", post(models::fetch))
        .route("/models/providers", post(providers::create))
        .route(
            "/models/providers/{id}",
            patch(providers::patch).delete(providers::delete),
        )
        .route(
            "/models/custom",
            post(models::custom).delete(models::delete_custom),
        )
        .route("/models/test", post(models::test))
        .route("/capabilities", get(capabilities::list))
        .route(
            "/combos",
            get(combos::list)
                .post(combos::create)
                .delete(combos::remove),
        )
}

pub(crate) fn auth_api() -> Router<Arc<AppState>> {
    Router::new().route(
        "/api/model-presets/{id}/activate",
        post(model_presets::activate),
    )
}
