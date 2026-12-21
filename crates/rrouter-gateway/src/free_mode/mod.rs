mod apply;
mod catalog;
mod discovery;
mod document;
mod eligibility;
mod patch;
mod probe;
mod retry;
mod state;
mod vendored;
mod views;

pub use apply::{apply, ensure_rotation_seeded, ApplyReport};
pub use catalog::{
    classify_free, default_catalog_sources, parse_opencode_catalog, parse_openrouter_catalog,
    spawn_catalog_sync, sync_public_catalogs, sync_public_catalogs_from,
    DEFAULT_OPENCODE_CATALOG_URL, DEFAULT_OPENROUTER_CATALOG_URL, OPENCODE_ANONYMOUS_KEY,
    SOURCE_DOCUMENT, SOURCE_PROVIDER_LIST, SOURCE_REGISTRY,
};
pub use discovery::{discover, AccountDiscovery, DiscoveryReport, ProviderDiscovery};
pub use document::{
    public_document, validate, AccountDoc, CustomProvider, FreeModeDocument, ProviderDoc,
    RoutingKnobs, ValidationError, DOCUMENT_VERSION,
};
pub use eligibility::{
    anonymous_endpoint_for, fallback_enabled, is_chat_only_free_model, is_public_catalog_free_model,
};
pub use patch::{patch_model, patch_settings};
pub use probe::{probe_all, probe_one};
pub use retry::{
    daily_park_duration, extract_provider_error_message, free_cooldown_duration,
    free_tier_cooldown_secs, is_daily_exhaustion, is_free_usage_limit_error,
    learn_limit_from_error, parse_retry_after_secs, retry_after_header_secs, retry_hint,
    retry_hint_from_body,
};
pub use state::state_view;
pub use vendored::{
    effective_model_limits, vendored_free_rule, vendored_free_tiers, vendored_model_limits,
    vendored_provider_daily_cap, whole_key_free_model, VendoredFreeTiers, VendoredModel,
    VendoredProvider, VendoredProviderCaps, VendoredUpstream,
};
pub use views::{
    BatchProbeResponse, CatalogSource, CatalogStatus, DiscoveredCatalogModel, FreeModeStateView,
    FreeModeSummary, FreeModelView, ModelMeta, PatchModelRequest, PatchModelResponse,
    PatchSettingsRequest, ProbeRequest, ProbeResult, SingleProbeResponse,
};

pub use rrouter_router::free_mode::LimitKind;
