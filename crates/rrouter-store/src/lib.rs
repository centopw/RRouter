mod audit;
pub mod backend;
mod crypto;
mod evals;
pub mod export;
mod migrations;
mod names;
mod pg_migrations;
mod presets;
mod probes;
mod read_pool;
mod store;
mod teams;
mod users;
mod webhooks;
mod writer;

pub use audit::{AuditCategory, AuditEvent};
pub use backend::StoreBackendKind;
pub use crypto::KEY_FILE_NAME;
pub use evals::{
    eval_passes, EvalCase, EvalResult, EvalRun, EvalRunStatus, EvalSuite, EvalSummary,
    EVAL_RUN_PAGE, MAX_EVAL_CASES, MAX_EVAL_MODEL, MAX_EVAL_NAME, MAX_EVAL_SYSTEM_PROMPT,
    MAX_EVAL_TEXT,
};
pub use export::{migrate_sqlite_to_postgres, MigrationReport};
pub use migrations::SCHEMA_VERSION;
pub use names::{canonical_name, canonical_ref, same_ref, MAX_CANONICAL_NAME};
pub use presets::{
    GroupAccess, LayoutDocument, LayoutGroup, LayoutItem, ModelPreset, ModelPresetVersion,
    PresetUpdateOutcome, DEFAULT_MODEL_PRESET_ID, LAYOUT_SCHEMA_VERSION, MAX_GROUP_ACCESS,
    MAX_LAYOUT_GROUPS, MAX_LAYOUT_GROUP_ID, MAX_LAYOUT_GROUP_NAME, MAX_LAYOUT_ITEMS,
    MAX_LAYOUT_MODEL_ID, MAX_LAYOUT_PROVIDER, MAX_PRESET_ACTOR, MAX_PRESET_DESCRIPTION,
    MAX_PRESET_NAME, MAX_PRESET_VERSIONS,
};
pub use probes::{ProbeRun, ProbeRunStatus, MAX_PROBE_MODEL};
pub use rrouter_auth::{CredentialStore, Credentials};
pub use store::{
    cache_key, window_reset, window_start, zero_config_routing, AccountQuota, AccountQuotaState,
    AccountUsage, ApiKey, ApiKeyPatch, AttemptRecord, BudgetScope, BudgetUtilisation, BudgetWindow,
    CacheEntry, CaptureRecord, Combo, ComboStrategy, ComboTier, CompressionEvent,
    CompressionSummary, Connection, ConnectionScope, ContextClientSummary, ContextClientUnused,
    ContextSnapshotRecord, ContextSnapshotRow, ContextSnapshotSummary, ContextToolGroupPricing,
    ContextToolGroupRecord, ContextToolGroupRow, ContextToolGroupSummary, DoctorDismissal,
    DoctorFinding, DoctorRun, DoctorStart, ExhaustedAccounts, FreeModeConfig, FreeModel,
    Guardrails, KeyKind, KeyModel, KeyScope, LegacyCustomEndpoint, ModelAlias, ModelCost, ModelRow,
    PromptTemplate, PromptTemplateVersion, ProviderProfile, QuotaPing, QuotaPingMode,
    SemanticCacheCandidate, SemanticCacheEntry, SemanticCacheHit, SemanticCacheScope, StatusFilter,
    Store, UsageAttributionQuery, UsageAttributionSummary, UsageBucket, UsageDimension,
    UsageModelBucket, UsageQuery, UsageRecord, UsageSummary, UsageSummaryByConnection,
    API_KEY_PREFIX, MAX_API_KEY_NAME, MAX_ATTRIBUTION_ROWS, MAX_COMBO_ROUTER_MODEL,
    MAX_CONNECTION_NAME, MAX_QUOTA_PING_MODEL, SEMANTIC_BODY_FORMAT_CANONICAL,
};
pub use teams::{normalize_name, Team, TeamMember, TeamPatch, TeamRole, TeamSpend, MAX_TEAM_NAME};
pub use users::{
    hash_password, hash_secret, normalize_email, random_recovery_codes, random_setup_code,
    random_token, verify_password, Invite, SessionInfo, User, UserRole, MAX_SESSION_IP,
    MAX_SESSION_USER_AGENT,
};
pub use webhooks::{
    OutboxEvent, OutboxStatus, WebhookEndpoint, WebhookPatch, DELIVERY_LEASE_SECS, MAX_EVENT_TYPES,
    MAX_PAYLOAD_LEN, MAX_SECRET_ENV_LEN, MAX_URL_LEN, MAX_WEBHOOKS, OUTBOX_RETENTION_SECS,
    STATUS_DEAD, STATUS_DELIVERED, STATUS_DELIVERING, STATUS_PENDING, STATUS_UNMATCHED,
};

pub fn sqlite_memstatus_disabled() -> bool {
    read_pool::memstatus_disabled()
}
