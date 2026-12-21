pub const DEFAULT_PORT: u16 = 20128;

pub const DEFAULT_HOST: &str = "127.0.0.1";

pub const DEFAULT_DATA_DIR: &str = "./data";

pub(super) const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 600;

pub(super) const DEFAULT_STREAM_FIRST_BYTE_TIMEOUT_SECS: u64 = 60;

pub(super) const DEFAULT_STREAM_IDLE_TIMEOUT_SECS: u64 = 120;

pub(super) const DEFAULT_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

pub(super) const DEFAULT_MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

pub(super) const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 15;

pub(super) const DEFAULT_MAX_CONCURRENCY: usize = 512;

pub(super) const DEFAULT_LOG: &str = "rrouter=info";

pub(super) const DEFAULT_HEDGE_MS: usize = 0;

pub(super) const MAX_HEDGE_MS: usize = 60_000;

pub(super) const DEFAULT_MAX_ATTEMPTS: usize = 4;

pub(super) const MAX_ATTEMPTS_CEILING: usize = 8;

pub(super) const DEFAULT_RETRY_ATTEMPTS: usize = 1;

pub(super) const MAX_RETRY_ATTEMPTS: usize = 5;

pub(super) const DEFAULT_RETRY_BASE_MS: usize = 200;

pub(super) const MAX_RETRY_BASE_MS: usize = 5_000;

pub(super) const DEFAULT_RETRY_MAX_MS: usize = 5_000;

pub(super) const MAX_RETRY_MAX_MS: usize = 60_000;

pub(super) const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 20;

pub(super) const DEFAULT_CACHE_TTL_SECS: usize = 300;

pub(super) const MAX_CACHE_TTL_SECS: usize = 86_400;

pub(super) const DEFAULT_CACHE_MAX_ENTRIES: usize = 1_000;

pub(super) const MAX_CACHE_ENTRIES: usize = 100_000;

pub(super) const DEFAULT_SEMANTIC_TTL_SECS: usize = 3_600;

pub(super) const DEFAULT_SEMANTIC_THRESHOLD: f64 = 0.92;

pub(super) const DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 1_500;

pub(super) const MIN_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 10;

pub(super) const MAX_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 30_000;

pub(super) const DEFAULT_HEALTH_PROBE_INTERVAL_SECS: u64 = 30;

pub(super) const MAX_HEALTH_PROBE_INTERVAL_SECS: usize = 86_400;

pub(super) const DEFAULT_SUBSCRIPTION_RESERVE_PERCENT: u8 = 90;

pub(super) const DEFAULT_USAGE_RETENTION_DAYS: usize = 0;

pub(super) const MAX_USAGE_RETENTION_DAYS: usize = 3650;

pub(super) const USAGE_RETENTION_VAR: &str = "RROUTER_USAGE_RETENTION_DAYS";

pub(super) const DEFAULT_DB_MAX_CONNECTIONS: usize = 16;

pub(super) const MAX_DB_MAX_CONNECTIONS: usize = 256;

pub(super) const DEFAULT_REDIS_KEY_PREFIX: &str = "rrouter";

pub(super) const DEFAULT_SESSION_HEADER: &str = "x-rrouter-session";
