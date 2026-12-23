use super::config_file::EnvLookup;
use super::defaults::{
    DEFAULT_CACHE_MAX_ENTRIES, DEFAULT_CACHE_TTL_SECS, DEFAULT_CONNECT_TIMEOUT_SECS,
    DEFAULT_DATA_DIR, DEFAULT_DB_MAX_CONNECTIONS, DEFAULT_HEALTH_PROBE_INTERVAL_SECS,
    DEFAULT_HEDGE_MS, DEFAULT_HOST, DEFAULT_LOG, DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_CONCURRENCY,
    DEFAULT_MAX_ERROR_BODY_BYTES, DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_PORT,
    DEFAULT_REDIS_KEY_PREFIX, DEFAULT_REQUEST_TIMEOUT_SECS, DEFAULT_RETRY_ATTEMPTS,
    DEFAULT_RETRY_BASE_MS, DEFAULT_RETRY_MAX_MS, DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS,
    DEFAULT_SEMANTIC_TTL_SECS, DEFAULT_SESSION_HEADER, DEFAULT_SHUTDOWN_GRACE_SECS,
    DEFAULT_STREAM_FIRST_BYTE_TIMEOUT_SECS, DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
    DEFAULT_SUBSCRIPTION_RESERVE_PERCENT, DEFAULT_USAGE_RETENTION_DAYS, MAX_CACHE_ENTRIES,
    MAX_CACHE_TTL_SECS, MAX_DB_MAX_CONNECTIONS, MAX_HEALTH_PROBE_INTERVAL_SECS, MAX_HEDGE_MS,
    MAX_RETRY_ATTEMPTS, MAX_RETRY_BASE_MS, MAX_RETRY_MAX_MS, MAX_SEMANTIC_EMBEDDING_TIMEOUT_MS,
    MAX_USAGE_RETENTION_DAYS, MIN_SEMANTIC_EMBEDDING_TIMEOUT_MS, USAGE_RETENTION_VAR,
};

use super::config_file::FileLayer;
use super::layer::{Raw, Source};
use super::parse::{
    access_log_setting, bool_var, budget_diversion_model_setting, budget_diversion_percent_setting,
    canary_setting, clamp_attempts, clamp_cache_entries, clamp_cache_ttl, clamped_var,
    headroom_hysteresis_setting, parse_port, secs_var, secs_var_allow_zero, session_header_setting,
    strategy_setting, threshold_setting, usize_var, var,
};

use super::layer::SourceMap;
use rrouter_router::CanaryRule;
use rrouter_router::Strategy;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CacheMode {
    #[default]
    Off,
    Sqlite,
    Redis,
}

impl CacheMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Sqlite => "sqlite",
            Self::Redis => "redis",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "sqlite" => Some(Self::Sqlite),
            "redis" => Some(Self::Redis),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RedisFailurePolicy {
    #[default]
    FailOpen,
    FailClosed,
}

impl RedisFailurePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FailOpen => "fail_open",
            Self::FailClosed => "fail_closed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fail_open" | "fail-open" | "open" => Some(Self::FailOpen),
            "fail_closed" | "fail-closed" | "closed" => Some(Self::FailClosed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HaConfig {
    pub store_backend: rrouter_store::StoreBackendKind,
    pub database_url: Option<String>,
    pub db_max_connections: usize,
    pub redis_url: Option<String>,
    pub redis_key_prefix: String,
    pub redis_failure_policy: RedisFailurePolicy,
    pub replica_id: String,
}

impl Default for HaConfig {
    fn default() -> Self {
        Self {
            store_backend: rrouter_store::StoreBackendKind::Sqlite,
            database_url: None,
            db_max_connections: DEFAULT_DB_MAX_CONNECTIONS,
            redis_url: None,
            redis_key_prefix: DEFAULT_REDIS_KEY_PREFIX.to_string(),
            redis_failure_policy: RedisFailurePolicy::FailOpen,
            replica_id: uuid::Uuid::new_v4().to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

impl LogFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: IpAddr,
    pub port: u16,
    pub data_dir: PathBuf,
    pub master_key: Option<String>,
    pub require_api_key: bool,
    pub request_timeout_secs: u64,
    pub stream_first_byte_timeout_secs: u64,
    pub stream_idle_timeout_secs: u64,
    pub max_response_bytes: usize,
    pub max_error_body_bytes: usize,
    pub connect_timeout_secs: u64,
    pub log_filter: String,
    pub static_dir: Option<PathBuf>,
    pub cors_origins: Vec<String>,
    pub allow_remote_admin: bool,
    pub admin_token: Option<String>,
    pub max_concurrency: usize,
    pub max_attempts: usize,
    pub retry_attempts: usize,
    pub retry_base_ms: u64,
    pub retry_max_ms: u64,
    pub shutdown_grace_secs: u64,
    pub strategy: Strategy,
    pub cache: CacheMode,
    pub cache_ttl_secs: u64,
    pub cache_max_entries: usize,
    pub usage_retention_days: usize,
    pub log_format: LogFormat,
    pub access_log: bool,
    pub hedge_ms: u64,
    pub canary: Option<CanaryRule>,
    pub subscription_reserve_percent: u8,
    pub semantic_cache: CacheMode,
    pub semantic_cache_threshold: f64,
    pub semantic_embedding_model: Option<String>,
    pub semantic_cache_ttl_secs: u64,
    pub semantic_cache_max_entries: usize,
    pub semantic_embedding_timeout_ms: u64,
}

impl Config {
    pub fn cors_origin_for(&self, origin: &str) -> Option<String> {
        if self.cors_origins.iter().any(|o| o == origin) {
            return Some(origin.to_string());
        }
        let host = origin
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split([':', '/']).next())
            .unwrap_or("");
        matches!(host, "localhost" | "127.0.0.1" | "[::1]").then(|| origin.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoutingSettings {
    pub failure_policy: rrouter_router::FailurePolicy,
    pub health: rrouter_router::health::HealthConfig,
    pub cache_breakpoints: bool,
    pub cache_breakpoint_ttl: rrouter_translate::cache::CacheTtl,
    pub health_probe_interval_secs: u64,
    pub session_header: Option<String>,
    pub session_lease_ttl_secs: u64,
    pub session_lease_max_entries: usize,
    pub headroom_hysteresis_delta: f64,
    pub budget_diversion_percent: u8,
    pub budget_diversion_model: Option<String>,
    pub rules: rrouter_router::RuleSet,
}

impl Default for RoutingSettings {
    fn default() -> Self {
        Self {
            failure_policy: rrouter_router::FailurePolicy::default(),
            health: rrouter_router::health::HealthConfig::default().sanitized(),
            cache_breakpoints: true,
            cache_breakpoint_ttl: rrouter_translate::cache::CacheTtl::FiveMinutes,
            health_probe_interval_secs: DEFAULT_HEALTH_PROBE_INTERVAL_SECS,
            session_header: Some(DEFAULT_SESSION_HEADER.to_string()),
            session_lease_ttl_secs: rrouter_router::DEFAULT_LEASE_TTL_SECS,
            session_lease_max_entries: rrouter_router::DEFAULT_LEASE_MAX_ENTRIES,
            headroom_hysteresis_delta: rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA,
            budget_diversion_percent: 0,
            budget_diversion_model: None,
            rules: rrouter_router::RuleSet::empty(),
        }
    }
}

#[cfg(feature = "otel")]
#[derive(Debug, Clone, PartialEq)]
pub struct OtelConfig {
    pub endpoint: String,
    pub service_name: String,
    pub sample_ratio: f64,
}

#[cfg(feature = "otel")]
impl OtelConfig {
    pub const DEFAULT_SERVICE_NAME: &'static str = "rrouter";
    pub const DEFAULT_SAMPLE_RATIO: f64 = 1.0;

    pub fn validate(endpoint: &str, service_name: &str, sample_ratio: f64) -> Result<Self, String> {
        let endpoint = endpoint.trim();
        if endpoint.is_empty() {
            return Err("otel endpoint is empty".into());
        }
        if endpoint.len() > 2048 {
            return Err("otel endpoint is longer than 2048 bytes".into());
        }
        if endpoint.chars().any(char::is_whitespace) {
            return Err("otel endpoint must not contain whitespace".into());
        }
        let Some((scheme, rest)) = endpoint.split_once("://") else {
            return Err("otel endpoint must be an http(s) URL".into());
        };
        if !matches!(scheme, "http" | "https") {
            return Err(format!(
                "otel endpoint scheme {scheme:?} is not http or https"
            ));
        }
        if rest.is_empty() || rest.starts_with('/') {
            return Err("otel endpoint has no host".into());
        }
        let service_name = service_name.trim();
        if service_name.is_empty() {
            return Err("otel service name is empty".into());
        }
        if service_name.len() > 128 {
            return Err("otel service name is longer than 128 bytes".into());
        }
        if service_name.chars().any(|c| c.is_control()) {
            return Err("otel service name must not contain control characters".into());
        }
        if !sample_ratio.is_finite() || !(0.0..=1.0).contains(&sample_ratio) {
            return Err(format!(
                "otel sample ratio {sample_ratio} is outside 0.0..=1.0"
            ));
        }
        Ok(Self {
            endpoint: endpoint.to_string(),
            service_name: service_name.to_string(),
            sample_ratio,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub plan: ReloadPlan,
    pub config: Arc<Config>,
    pub applied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub field: &'static str,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartRequired {
    pub field: &'static str,
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rejected {
    pub field: &'static str,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReloadPlan {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<Changed>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub restart_required: Vec<RestartRequired>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejected>,
}

pub(super) fn push_changed(
    plan: &mut ReloadPlan,
    field: &'static str,
    from: impl Into<String>,
    to: impl Into<String>,
) {
    plan.changed.push(Changed {
        field,
        from: from.into(),
        to: to.into(),
    });
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub sources: SourceMap,
    pub config_file: Option<PathBuf>,
    pub routing: RoutingSettings,
    pub ha: HaConfig,
    #[cfg(feature = "otel")]
    pub otel: Option<OtelConfig>,
}

pub struct Redacted<'a> {
    config: &'a Config,
    sources: Option<&'a SourceMap>,
    config_file: Option<&'a Path>,
    routing: Option<&'a RoutingSettings>,
    ha: Option<&'a HaConfig>,
}

impl Serialize for Redacted<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let c = self.config;
        let extra = if self.sources.is_some() { 2 } else { 0 }
            + if self.routing.is_some() { 4 } else { 0 }
            + if self.ha.is_some() { 7 } else { 0 };
        let mut st = s.serialize_struct("Config", 38 + extra)?;
        st.serialize_field("host", &c.host.to_string())?;
        st.serialize_field("port", &c.port)?;
        st.serialize_field("data_dir", &c.data_dir.to_string_lossy())?;
        st.serialize_field("db_path", &c.db_path().to_string_lossy())?;
        st.serialize_field(
            "master_key",
            &if c.master_key.is_some() {
                "env"
            } else {
                "file"
            },
        )?;
        st.serialize_field("require_api_key", &c.require_api_key)?;
        st.serialize_field("request_timeout_secs", &c.request_timeout_secs)?;
        st.serialize_field(
            "stream_first_byte_timeout_secs",
            &c.stream_first_byte_timeout_secs,
        )?;
        st.serialize_field("stream_idle_timeout_secs", &c.stream_idle_timeout_secs)?;
        st.serialize_field("max_response_bytes", &c.max_response_bytes)?;
        st.serialize_field("max_error_body_bytes", &c.max_error_body_bytes)?;
        st.serialize_field("connect_timeout_secs", &c.connect_timeout_secs)?;
        st.serialize_field(
            "static_dir",
            &c.static_dir.as_ref().map(|p| p.to_string_lossy()),
        )?;
        st.serialize_field("cors_origins", &c.cors_origins)?;
        st.serialize_field("allow_remote_admin", &c.allow_remote_admin)?;
        st.serialize_field("log_filter", &c.log_filter)?;
        st.serialize_field(
            "admin_token",
            &if c.admin_token.is_some() {
                "set"
            } else {
                "unset"
            },
        )?;
        st.serialize_field("max_concurrency", &c.max_concurrency)?;
        st.serialize_field("max_attempts", &c.max_attempts)?;
        st.serialize_field("retry_attempts", &c.retry_attempts)?;
        st.serialize_field("retry_base_ms", &c.retry_base_ms)?;
        st.serialize_field("retry_max_ms", &c.retry_max_ms)?;
        st.serialize_field("shutdown_grace_secs", &c.shutdown_grace_secs)?;
        st.serialize_field("strategy", c.strategy.as_str())?;
        st.serialize_field("cache", c.cache.as_str())?;
        st.serialize_field("cache_ttl_secs", &c.cache_ttl_secs)?;
        st.serialize_field("cache_max_entries", &c.cache_max_entries)?;
        st.serialize_field("usage_retention_days", &c.usage_retention_days)?;
        st.serialize_field("log_format", c.log_format.as_str())?;
        st.serialize_field("access_log", &c.access_log)?;
        st.serialize_field("hedge_ms", &c.hedge_ms)?;
        st.serialize_field("canary", &c.canary.as_ref().map(CanaryRule::as_wire))?;
        st.serialize_field("semantic_cache", c.semantic_cache.as_str())?;
        st.serialize_field("semantic_cache_threshold", &c.semantic_cache_threshold)?;
        st.serialize_field("semantic_embedding_model", &c.semantic_embedding_model)?;
        st.serialize_field("semantic_cache_ttl_secs", &c.semantic_cache_ttl_secs)?;
        st.serialize_field("semantic_cache_max_entries", &c.semantic_cache_max_entries)?;
        st.serialize_field(
            "semantic_embedding_timeout_ms",
            &c.semantic_embedding_timeout_ms,
        )?;
        if let Some(sources) = self.sources {
            st.serialize_field(
                "config_file",
                &self.config_file.map(|path| path.to_string_lossy()),
            )?;
            st.serialize_field("sources", sources)?;
        }
        if let Some(routing) = self.routing {
            st.serialize_field("failure_policy", &routing.failure_policy)?;
            st.serialize_field("health", &routing.health)?;
            st.serialize_field("cache_breakpoints", &routing.cache_breakpoints)?;
            st.serialize_field(
                "cache_breakpoint_ttl",
                routing.cache_breakpoint_ttl.as_str(),
            )?;
            st.serialize_field(
                "health_probe_interval_secs",
                &routing.health_probe_interval_secs,
            )?;
        }
        if let Some(ha) = self.ha {
            st.serialize_field("store_backend", ha.store_backend.as_str())?;
            st.serialize_field(
                "database_url",
                &if ha.database_url.is_some() {
                    "set"
                } else {
                    "unset"
                },
            )?;
            st.serialize_field("db_max_connections", &ha.db_max_connections)?;
            st.serialize_field(
                "redis_url",
                &if ha.redis_url.is_some() {
                    "set"
                } else {
                    "unset"
                },
            )?;
            st.serialize_field("redis_key_prefix", &ha.redis_key_prefix)?;
            st.serialize_field("redis_failure_policy", ha.redis_failure_policy.as_str())?;
            st.serialize_field("replica_id", &ha.replica_id)?;
        }
        st.end()
    }
}

impl Config {
    pub fn redacted(&self) -> Redacted<'_> {
        Redacted {
            config: self,
            sources: None,
            config_file: None,
            routing: None,
            ha: None,
        }
    }
}

impl Loaded {
    pub fn redacted(&self) -> Redacted<'_> {
        Redacted {
            config: &self.config,
            sources: Some(&self.sources),
            config_file: self.config_file.as_deref(),
            routing: Some(&self.routing),
            ha: Some(&self.ha),
        }
    }
}

impl Config {
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("rrouter.db")
    }
}

pub(super) fn describe_session_header(value: &Option<String>) -> String {
    value.clone().unwrap_or_default()
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::load_env().map(|loaded| loaded.config)
    }

    pub fn load_env() -> Result<Loaded, String> {
        let lookup = |name: &str| var(name);
        let path = var("RROUTER_CONFIG").filter(|path| !path.is_empty());
        let file = match &path {
            Some(path) => Some(FileLayer::load(Path::new(path), &lookup)?),
            None => None,
        };
        Self::resolve(&lookup, file)
    }

    pub fn load_reloadable(path: &Path, env: EnvLookup<'_>) -> Result<Loaded, String> {
        Self::resolve(env, Some(FileLayer::load(path, env)?))
    }

    pub fn load_reloadable_env(path: &Path) -> Result<Loaded, String> {
        let lookup = |name: &str| var(name);
        Self::load_reloadable(path, &lookup)
    }

    pub fn resolve(env: EnvLookup<'_>, file: Option<FileLayer>) -> Result<Loaded, String> {
        let mut problems: Vec<String> = Vec::new();
        let mut source = Source::new(env, file.as_ref());

        let port = match source.raw("port", "RROUTER_PORT") {
            None => DEFAULT_PORT,
            Some(raw) => match parse_port(raw.text()) {
                Ok(port) => port,
                Err(problem) => {
                    problems.push(format!("{} {problem}", raw.describe()));
                    DEFAULT_PORT
                }
            },
        };
        let host = match source.raw("host", "RROUTER_HOST") {
            None => DEFAULT_HOST
                .parse()
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            Some(raw) => raw
                .number(
                    &mut problems,
                    "is not an IP address; use one this machine owns, such as 127.0.0.1 or ::1",
                )
                .unwrap_or_else(|| std::net::Ipv4Addr::LOCALHOST.into()),
        };
        let data_dir = source
            .raw("data_dir", "RROUTER_DATA_DIR")
            .map_or_else(|| PathBuf::from(DEFAULT_DATA_DIR), |raw| raw.path());
        let master_key = source
            .raw_set("master_key", "RROUTER_MASTER_KEY")
            .map(|raw| raw.secret(&mut problems, 32));
        let require_api_key = bool_var(
            source.raw("require_api_key", "RROUTER_REQUIRE_API_KEY"),
            false,
            &mut problems,
        );
        let request_timeout_secs = secs_var(
            source.raw("request_timeout_secs", "RROUTER_REQUEST_TIMEOUT_SECS"),
            DEFAULT_REQUEST_TIMEOUT_SECS,
            &mut problems,
        );
        let stream_first_byte_timeout_secs = secs_var_allow_zero(
            source.raw(
                "stream_first_byte_timeout_secs",
                "RROUTER_STREAM_FIRST_BYTE_TIMEOUT_SECS",
            ),
            DEFAULT_STREAM_FIRST_BYTE_TIMEOUT_SECS,
            &mut problems,
        );
        let stream_idle_timeout_secs = secs_var_allow_zero(
            source.raw(
                "stream_idle_timeout_secs",
                "RROUTER_STREAM_IDLE_TIMEOUT_SECS",
            ),
            DEFAULT_STREAM_IDLE_TIMEOUT_SECS,
            &mut problems,
        );
        let max_response_bytes = usize_var(
            source.raw("max_response_bytes", "RROUTER_MAX_RESPONSE_BYTES"),
            DEFAULT_MAX_RESPONSE_BYTES,
            &mut problems,
        )
        .max(1);
        let max_error_body_bytes = usize_var(
            source.raw("max_error_body_bytes", "RROUTER_MAX_ERROR_BODY_BYTES"),
            DEFAULT_MAX_ERROR_BODY_BYTES,
            &mut problems,
        )
        .max(1);
        let connect_timeout_secs = secs_var(
            source.raw("connect_timeout_secs", "RROUTER_CONNECT_TIMEOUT_SECS"),
            DEFAULT_CONNECT_TIMEOUT_SECS,
            &mut problems,
        );
        let log_filter = source
            .raw("log_filter", "RUST_LOG")
            .map_or_else(|| DEFAULT_LOG.to_string(), |raw| raw.into_owned());
        let static_dir = source
            .raw_set("static_dir", "RROUTER_STATIC_DIR")
            .map(|raw| raw.path());
        let cors_origins: Vec<String> = match source.raw("cors_origins", "RROUTER_CORS_ORIGINS") {
            None => Vec::new(),
            Some(raw) => {
                let origins: Vec<String> = raw
                    .list(',')
                    .map(|origin| origin.trim().trim_end_matches('/').to_string())
                    .filter(|origin| !origin.is_empty())
                    .collect();
                if origins.iter().any(|origin| origin == "*") {
                    problems.push(format!(
                        "{}: \"*\" is not allowed; list explicit origins instead",
                        raw.head()
                    ));
                }
                origins
            }
        };
        let allow_remote_admin = bool_var(
            source.raw("allow_remote_admin", "RROUTER_ALLOW_REMOTE_ADMIN"),
            false,
            &mut problems,
        );
        let admin_token = source
            .raw_set("admin_token", "RROUTER_ADMIN_TOKEN")
            .map(|raw| raw.into_owned());
        let max_concurrency = usize_var(
            source.raw("max_concurrency", "RROUTER_MAX_CONCURRENCY"),
            DEFAULT_MAX_CONCURRENCY,
            &mut problems,
        );
        let max_attempts = clamp_attempts(usize_var(
            source.raw("max_attempts", "RROUTER_MAX_ATTEMPTS"),
            DEFAULT_MAX_ATTEMPTS,
            &mut problems,
        ));
        let retry_attempts = clamped_var(
            source.raw("retry_attempts", "RROUTER_RETRY_ATTEMPTS"),
            DEFAULT_RETRY_ATTEMPTS,
            0,
            MAX_RETRY_ATTEMPTS,
            &mut problems,
        );
        let retry_base_ms = clamped_var(
            source.raw("retry_base_ms", "RROUTER_RETRY_BASE_MS"),
            DEFAULT_RETRY_BASE_MS,
            0,
            MAX_RETRY_BASE_MS,
            &mut problems,
        ) as u64;
        let retry_max_ms = clamped_var(
            source.raw("retry_max_ms", "RROUTER_RETRY_MAX_MS"),
            DEFAULT_RETRY_MAX_MS,
            0,
            MAX_RETRY_MAX_MS,
            &mut problems,
        ) as u64;
        let shutdown_grace_secs = secs_var_allow_zero(
            source.raw("shutdown_grace_secs", "RROUTER_SHUTDOWN_GRACE_SECS"),
            DEFAULT_SHUTDOWN_GRACE_SECS,
            &mut problems,
        );
        let strategy = strategy_setting(source.raw("strategy", "RROUTER_STRATEGY"), &mut problems);

        let cache = match source.raw("cache", "RROUTER_CACHE") {
            None => CacheMode::Off,
            Some(raw) => CacheMode::parse(raw.untrimmed()).unwrap_or_else(|| {
                problems.push(format!(
                    "{} is not one of off, sqlite, redis",
                    raw.describe()
                ));
                CacheMode::Off
            }),
        };
        let cache_ttl_secs = clamp_cache_ttl(clamped_var(
            source.raw("cache_ttl_secs", "RROUTER_CACHE_TTL_SECS"),
            DEFAULT_CACHE_TTL_SECS,
            1,
            MAX_CACHE_TTL_SECS,
            &mut problems,
        )) as u64;
        let cache_max_entries = clamp_cache_entries(clamped_var(
            source.raw("cache_max_entries", "RROUTER_CACHE_MAX_ENTRIES"),
            DEFAULT_CACHE_MAX_ENTRIES,
            1,
            MAX_CACHE_ENTRIES,
            &mut problems,
        ));
        let log_format = log_format_setting(
            source.raw("log_format", "RROUTER_LOG_FORMAT"),
            &mut problems,
        );
        let access_log = access_log_setting(
            source.raw("access_log", "RROUTER_ACCESS_LOG"),
            &mut problems,
        );
        let hedge_ms = clamped_var(
            source.raw("hedge_ms", "RROUTER_HEDGE_MS"),
            DEFAULT_HEDGE_MS,
            0,
            MAX_HEDGE_MS,
            &mut problems,
        ) as u64;
        let canary = canary_setting(source.raw("canary", "RROUTER_CANARY"), &mut problems);
        let semantic_cache = match source.raw("semantic_cache", "RROUTER_SEMANTIC_CACHE") {
            None => CacheMode::Off,
            Some(raw) => CacheMode::parse(raw.untrimmed()).unwrap_or_else(|| {
                problems.push(format!(
                    "{} is not one of off, sqlite, redis",
                    raw.describe()
                ));
                CacheMode::Off
            }),
        };
        let semantic_cache_threshold = threshold_setting(
            source.raw(
                "semantic_cache_threshold",
                "RROUTER_SEMANTIC_CACHE_THRESHOLD",
            ),
            &mut problems,
        );
        let semantic_embedding_model = source
            .raw_set(
                "semantic_embedding_model",
                "RROUTER_SEMANTIC_EMBEDDING_MODEL",
            )
            .map(|raw| raw.owned())
            .filter(|value| !value.is_empty());
        if semantic_cache != CacheMode::Off {
            match semantic_embedding_model.as_deref() {
                None => problems.push(
                    "RROUTER_SEMANTIC_EMBEDDING_MODEL is required when RROUTER_SEMANTIC_CACHE is on"
                        .to_string(),
                ),
                Some(model) => {
                    let valid = model.split_once('/').is_some_and(|(provider, id)| {
                        !id.is_empty() && rrouter_auth::get(provider).is_some()
                    });
                    if !valid {
                        problems.push(format!(
                            "RROUTER_SEMANTIC_EMBEDDING_MODEL must be provider/model with a \
                             registered provider (got {model:?})"
                        ));
                    }
                }
            }
        }
        let semantic_cache_ttl_secs = clamp_cache_ttl(clamped_var(
            source.raw("semantic_cache_ttl_secs", "RROUTER_SEMANTIC_CACHE_TTL_SECS"),
            DEFAULT_SEMANTIC_TTL_SECS,
            1,
            MAX_CACHE_TTL_SECS,
            &mut problems,
        )) as u64;
        let semantic_cache_max_entries = clamp_cache_entries(clamped_var(
            source.raw(
                "semantic_cache_max_entries",
                "RROUTER_SEMANTIC_CACHE_MAX_ENTRIES",
            ),
            DEFAULT_CACHE_MAX_ENTRIES,
            1,
            MAX_CACHE_ENTRIES,
            &mut problems,
        ));
        let semantic_embedding_timeout_ms = clamped_var(
            source.raw(
                "semantic_embedding_timeout_ms",
                "RROUTER_SEMANTIC_EMBEDDING_TIMEOUT_MS",
            ),
            DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS,
            MIN_SEMANTIC_EMBEDDING_TIMEOUT_MS,
            MAX_SEMANTIC_EMBEDDING_TIMEOUT_MS,
            &mut problems,
        ) as u64;
        let subscription_reserve_percent = match source.raw(
            "subscription_reserve_percent",
            "RROUTER_SUBSCRIPTION_RESERVE_PERCENT",
        ) {
            None => DEFAULT_SUBSCRIPTION_RESERVE_PERCENT,
            Some(raw) => match raw.untrimmed().parse::<u8>() {
                Ok(value) if value <= 100 => value,
                _ => {
                    problems.push(format!(
                        "{} must be a percentage between 0 and 100",
                        raw.describe()
                    ));
                    DEFAULT_SUBSCRIPTION_RESERVE_PERCENT
                }
            },
        };
        let usage_retention_days = clamped_var(
            source.raw("usage_retention_days", USAGE_RETENTION_VAR),
            DEFAULT_USAGE_RETENTION_DAYS,
            0,
            MAX_USAGE_RETENTION_DAYS,
            &mut problems,
        );
        let cache_breakpoints = bool_var(
            source.raw("cache_breakpoints", "RROUTER_CACHE_BREAKPOINTS"),
            true,
            &mut problems,
        );
        let cache_breakpoint_ttl =
            match source.raw("cache_breakpoint_ttl", "RROUTER_CACHE_BREAKPOINT_TTL") {
                None => rrouter_translate::cache::CacheTtl::FiveMinutes,
                Some(raw) => match rrouter_translate::cache::CacheTtl::parse(raw.untrimmed()) {
                    Some(ttl) => ttl,
                    None => {
                        problems.push(format!("{} must be \"5m\" or \"1h\"", raw.describe()));
                        rrouter_translate::cache::CacheTtl::FiveMinutes
                    }
                },
            };
        let health_probe_interval_secs = clamped_var(
            source.raw(
                "health_probe_interval_secs",
                "RROUTER_HEALTH_PROBE_INTERVAL_SECS",
            ),
            DEFAULT_HEALTH_PROBE_INTERVAL_SECS as usize,
            0,
            MAX_HEALTH_PROBE_INTERVAL_SECS,
            &mut problems,
        ) as u64;
        let session_lease_ttl_secs = clamped_var(
            source.raw("session_lease_ttl_secs", "RROUTER_SESSION_LEASE_TTL_SECS"),
            rrouter_router::DEFAULT_LEASE_TTL_SECS as usize,
            0,
            MAX_CACHE_TTL_SECS,
            &mut problems,
        ) as u64;
        let session_lease_max_entries = clamped_var(
            source.raw(
                "session_lease_max_entries",
                "RROUTER_SESSION_LEASE_MAX_ENTRIES",
            ),
            rrouter_router::DEFAULT_LEASE_MAX_ENTRIES,
            1,
            MAX_CACHE_ENTRIES,
            &mut problems,
        );
        let headroom_hysteresis_delta = headroom_hysteresis_setting(
            source.raw(
                "headroom_hysteresis_delta",
                "RROUTER_HEADROOM_HYSTERESIS_DELTA",
            ),
            &mut problems,
        );
        let routing = RoutingSettings {
            failure_policy: file
                .as_ref()
                .and_then(FileLayer::failure_policy)
                .cloned()
                .unwrap_or_default(),
            health: file
                .as_ref()
                .and_then(FileLayer::health)
                .cloned()
                .unwrap_or_default()
                .sanitized(),
            cache_breakpoints,
            cache_breakpoint_ttl,
            health_probe_interval_secs,
            session_header: session_header_setting(file.as_ref(), &mut problems),
            session_lease_ttl_secs,
            session_lease_max_entries,
            headroom_hysteresis_delta,
            budget_diversion_percent: budget_diversion_percent_setting(
                file.as_ref(),
                &mut problems,
            ),
            budget_diversion_model: budget_diversion_model_setting(file.as_ref()),
            rules: file
                .as_ref()
                .and_then(FileLayer::rules)
                .cloned()
                .unwrap_or_else(rrouter_router::RuleSet::empty),
        };

        let database_url = source
            .raw_set("database_url", "RROUTER_DATABASE_URL")
            .map(|raw| raw.owned())
            .filter(|v| !v.is_empty());
        let backend_raw = source.raw("store_backend", "RROUTER_STORE_BACKEND");
        let store_backend_named = backend_raw.is_some();
        let store_backend =
            match backend_raw {
                None => {
                    if database_url.as_deref().is_some_and(|u| {
                        u.starts_with("postgres://") || u.starts_with("postgresql://")
                    }) {
                        rrouter_store::StoreBackendKind::Postgres
                    } else {
                        rrouter_store::StoreBackendKind::Sqlite
                    }
                }
                Some(raw) => rrouter_store::StoreBackendKind::parse(raw.untrimmed())
                    .unwrap_or_else(|| {
                        problems.push(format!("{} is not one of sqlite, postgres", raw.describe()));
                        rrouter_store::StoreBackendKind::Sqlite
                    }),
            };
        if store_backend == rrouter_store::StoreBackendKind::Postgres {
            if database_url.is_none() {
                problems.push(
                    "RROUTER_DATABASE_URL is required when RROUTER_STORE_BACKEND=postgres; set \
                     it to a URL shaped like postgres://user:password@host:5432/dbname"
                        .to_string(),
                );
            }
            if master_key.is_none() {
                let why = if store_backend_named {
                    "when RROUTER_STORE_BACKEND=postgres"
                } else {
                    "because the URL in RROUTER_DATABASE_URL selects Postgres"
                };
                problems.push(format!(
                    "RROUTER_MASTER_KEY is required {why}: every replica must share one \
                     encryption key; generate one with `openssl rand -hex 32` (64 hex characters)"
                ));
            }
        }
        let db_max_connections = clamped_var(
            source.raw("db_max_connections", "RROUTER_DB_MAX_CONNECTIONS"),
            DEFAULT_DB_MAX_CONNECTIONS,
            1,
            MAX_DB_MAX_CONNECTIONS,
            &mut problems,
        );
        let redis_url = source
            .raw_set("redis_url", "RROUTER_REDIS_URL")
            .map(|raw| raw.owned())
            .filter(|v| !v.is_empty());
        let redis_key_prefix = source
            .raw("redis_key_prefix", "RROUTER_REDIS_KEY_PREFIX")
            .map(|raw| raw.owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_REDIS_KEY_PREFIX.to_string());
        let redis_failure_policy =
            match source.raw("redis_failure_policy", "RROUTER_REDIS_FAILURE_POLICY") {
                None => RedisFailurePolicy::FailOpen,
                Some(raw) => RedisFailurePolicy::parse(raw.untrimmed()).unwrap_or_else(|| {
                    problems.push(format!(
                        "{} is not one of fail_open, fail_closed",
                        raw.describe()
                    ));
                    RedisFailurePolicy::FailOpen
                }),
            };
        if (cache == CacheMode::Redis || semantic_cache == CacheMode::Redis) && redis_url.is_none()
        {
            problems.push(
                "RROUTER_REDIS_URL is required when RROUTER_CACHE=redis or RROUTER_SEMANTIC_CACHE=redis"
                    .to_string(),
            );
        }
        let replica_id = source
            .raw_set("replica_id", "RROUTER_REPLICA_ID")
            .map(|raw| raw.owned())
            .filter(|v| !v.is_empty())
            .or_else(|| env("POD_NAME").filter(|v| !v.trim().is_empty()))
            .or_else(|| env("HOSTNAME").filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ha = HaConfig {
            store_backend,
            database_url,
            db_max_connections,
            redis_url,
            redis_key_prefix,
            redis_failure_policy,
            replica_id,
        };

        #[cfg(feature = "otel")]
        let otel = otel_setting(&mut source, &mut problems);

        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        let sources = source.into_sources();
        Ok(Loaded {
            #[cfg(feature = "otel")]
            otel,
            config: Self {
                host,
                port,
                data_dir,
                master_key,
                require_api_key,
                request_timeout_secs,
                stream_first_byte_timeout_secs,
                stream_idle_timeout_secs,
                max_response_bytes,
                max_error_body_bytes,
                connect_timeout_secs,
                log_filter,
                static_dir,
                cors_origins,
                allow_remote_admin,
                admin_token,
                max_concurrency,
                max_attempts,
                retry_attempts,
                retry_base_ms,
                retry_max_ms,
                shutdown_grace_secs,
                strategy,
                cache,
                cache_ttl_secs,
                cache_max_entries,
                usage_retention_days,
                log_format,
                access_log,
                hedge_ms,
                canary,
                subscription_reserve_percent,
                semantic_cache,
                semantic_cache_threshold,
                semantic_embedding_model,
                semantic_cache_ttl_secs,
                semantic_cache_max_entries,
                semantic_embedding_timeout_ms,
            },
            sources,
            config_file: file.map(|file| file.path),
            routing,
            ha,
        })
    }
}

impl ReloadOutcome {
    pub fn changed_fields(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.plan.changed_fields()
    }
}

impl Config {
    pub fn reloaded(&self, candidate: &Config, plan: &ReloadPlan) -> Config {
        let mut next = self.clone();
        for change in &plan.changed {
            match change.field {
                "admin_token" => next.admin_token.clone_from(&candidate.admin_token),
                "allow_remote_admin" => next.allow_remote_admin = candidate.allow_remote_admin,
                "access_log" => next.access_log = candidate.access_log,
                "canary" => next.canary.clone_from(&candidate.canary),
                "subscription_reserve_percent" => {
                    next.subscription_reserve_percent = candidate.subscription_reserve_percent;
                }
                "semantic_cache" => next.semantic_cache = candidate.semantic_cache,
                "semantic_cache_threshold" => {
                    next.semantic_cache_threshold = candidate.semantic_cache_threshold;
                }
                "semantic_embedding_model" => next
                    .semantic_embedding_model
                    .clone_from(&candidate.semantic_embedding_model),
                "semantic_cache_ttl_secs" => {
                    next.semantic_cache_ttl_secs = candidate.semantic_cache_ttl_secs;
                }
                "semantic_cache_max_entries" => {
                    next.semantic_cache_max_entries = candidate.semantic_cache_max_entries;
                }
                "semantic_embedding_timeout_ms" => {
                    next.semantic_embedding_timeout_ms = candidate.semantic_embedding_timeout_ms;
                }
                "cache" => next.cache = candidate.cache,
                "cache_max_entries" => next.cache_max_entries = candidate.cache_max_entries,
                "cache_ttl_secs" => next.cache_ttl_secs = candidate.cache_ttl_secs,
                "cors_origins" => next.cors_origins.clone_from(&candidate.cors_origins),
                "log_filter" => next.log_filter.clone_from(&candidate.log_filter),
                "log_format" => next.log_format = candidate.log_format,
                "max_concurrency" => next.max_concurrency = candidate.max_concurrency,
                "request_timeout_secs" => {
                    next.request_timeout_secs = candidate.request_timeout_secs;
                }
                "stream_first_byte_timeout_secs" => {
                    next.stream_first_byte_timeout_secs = candidate.stream_first_byte_timeout_secs;
                }
                "stream_idle_timeout_secs" => {
                    next.stream_idle_timeout_secs = candidate.stream_idle_timeout_secs;
                }
                "max_response_bytes" => next.max_response_bytes = candidate.max_response_bytes,
                "max_error_body_bytes" => {
                    next.max_error_body_bytes = candidate.max_error_body_bytes;
                }
                "require_api_key" => next.require_api_key = candidate.require_api_key,
                "strategy" => next.strategy = candidate.strategy,
                "usage_retention_days" => {
                    next.usage_retention_days = candidate.usage_retention_days;
                }
                _ => {}
            }
        }
        next
    }
}

impl ReloadPlan {
    pub fn between(old: &Config, new: &Config) -> Self {
        let mut plan = Self::default();

        for (field, differs) in [
            ("host", old.host != new.host),
            ("port", old.port != new.port),
            ("data_dir", old.data_dir != new.data_dir),
        ] {
            if differs {
                plan.restart_required.push(RestartRequired {
                    field,
                    reason: "fixed when the process starts; restart to apply",
                });
            }
        }

        if old.master_key != new.master_key {
            plan.restart_required.push(RestartRequired {
                field: "master_key",
                reason: "the store's cipher is bound at open; rotation needs re-encryption",
            });
        }
        let flag_changed = old.allow_remote_admin != new.allow_remote_admin;
        let token_dropped = old.admin_token.is_some() && new.admin_token.is_none();
        let remote_admin_without_token =
            new.allow_remote_admin && new.admin_token.is_none() && (flag_changed || token_dropped);
        if remote_admin_without_token {
            const REASON: &str = "RROUTER_ALLOW_REMOTE_ADMIN=true requires RROUTER_ADMIN_TOKEN; \
                                  a restart with this combination is refused too";
            if flag_changed {
                plan.rejected.push(Rejected {
                    field: "allow_remote_admin",
                    reason: REASON,
                });
            }
            if token_dropped {
                plan.rejected.push(Rejected {
                    field: "admin_token",
                    reason: REASON,
                });
            }
        }
        if !remote_admin_without_token && old.admin_token != new.admin_token {
            let (from, to) =
                secret_transition(old.admin_token.is_some(), new.admin_token.is_some());
            push_changed(&mut plan, "admin_token", from, to);
        }

        if !remote_admin_without_token && old.allow_remote_admin != new.allow_remote_admin {
            if !new.allow_remote_admin && !new.host.is_loopback() {
                plan.rejected.push(Rejected {
                    field: "allow_remote_admin",
                    reason: "would leave the admin API unreachable on a non-loopback bind; \
                             a restart with this value is refused too",
                });
            } else {
                push_changed(
                    &mut plan,
                    "allow_remote_admin",
                    old.allow_remote_admin.to_string(),
                    new.allow_remote_admin.to_string(),
                );
            }
        }

        if old.static_dir != new.static_dir {
            plan.restart_required.push(RestartRequired {
                field: "static_dir",
                reason: "not in the v1 reloadable set; restart to apply",
            });
        }

        if old.require_api_key != new.require_api_key {
            push_changed(
                &mut plan,
                "require_api_key",
                old.require_api_key.to_string(),
                new.require_api_key.to_string(),
            );
        }
        if old.strategy != new.strategy {
            push_changed(
                &mut plan,
                "strategy",
                old.strategy.as_str(),
                new.strategy.as_str(),
            );
        }
        if old.cache != new.cache {
            push_changed(&mut plan, "cache", old.cache.as_str(), new.cache.as_str());
        }
        if old.cache_ttl_secs != new.cache_ttl_secs {
            push_changed(
                &mut plan,
                "cache_ttl_secs",
                old.cache_ttl_secs.to_string(),
                new.cache_ttl_secs.to_string(),
            );
        }
        if old.cache_max_entries != new.cache_max_entries {
            push_changed(
                &mut plan,
                "cache_max_entries",
                old.cache_max_entries.to_string(),
                new.cache_max_entries.to_string(),
            );
        }
        for (field, differs) in [
            ("max_attempts", old.max_attempts != new.max_attempts),
            ("retry_attempts", old.retry_attempts != new.retry_attempts),
            ("retry_base_ms", old.retry_base_ms != new.retry_base_ms),
            ("retry_max_ms", old.retry_max_ms != new.retry_max_ms),
            (
                "connect_timeout_secs",
                old.connect_timeout_secs != new.connect_timeout_secs,
            ),
            ("hedge_ms", old.hedge_ms != new.hedge_ms),
        ] {
            if differs {
                plan.restart_required.push(RestartRequired {
                    field,
                    reason: "built at startup (dispatcher / HTTP client); restart to apply",
                });
            }
        }
        if old.max_concurrency != new.max_concurrency {
            push_changed(
                &mut plan,
                "max_concurrency",
                old.max_concurrency.to_string(),
                new.max_concurrency.to_string(),
            );
        }
        if old.request_timeout_secs != new.request_timeout_secs {
            push_changed(
                &mut plan,
                "request_timeout_secs",
                old.request_timeout_secs.to_string(),
                new.request_timeout_secs.to_string(),
            );
        }
        for (field, old_value, new_value) in [
            (
                "stream_first_byte_timeout_secs",
                old.stream_first_byte_timeout_secs,
                new.stream_first_byte_timeout_secs,
            ),
            (
                "stream_idle_timeout_secs",
                old.stream_idle_timeout_secs,
                new.stream_idle_timeout_secs,
            ),
            (
                "max_response_bytes",
                old.max_response_bytes as u64,
                new.max_response_bytes as u64,
            ),
            (
                "max_error_body_bytes",
                old.max_error_body_bytes as u64,
                new.max_error_body_bytes as u64,
            ),
        ] {
            if old_value != new_value {
                push_changed(
                    &mut plan,
                    field,
                    old_value.to_string(),
                    new_value.to_string(),
                );
            }
        }
        if old.log_filter != new.log_filter {
            push_changed(
                &mut plan,
                "log_filter",
                old.log_filter.clone(),
                new.log_filter.clone(),
            );
        }
        if old.log_format != new.log_format {
            push_changed(
                &mut plan,
                "log_format",
                old.log_format.as_str(),
                new.log_format.as_str(),
            );
        }
        if old.access_log != new.access_log {
            push_changed(
                &mut plan,
                "access_log",
                old.access_log.to_string(),
                new.access_log.to_string(),
            );
        }
        if old.subscription_reserve_percent != new.subscription_reserve_percent {
            push_changed(
                &mut plan,
                "subscription_reserve_percent",
                old.subscription_reserve_percent.to_string(),
                new.subscription_reserve_percent.to_string(),
            );
        }
        if old.semantic_cache != new.semantic_cache {
            push_changed(
                &mut plan,
                "semantic_cache",
                old.semantic_cache.as_str(),
                new.semantic_cache.as_str(),
            );
        }
        if old.semantic_cache_threshold.to_bits() != new.semantic_cache_threshold.to_bits() {
            push_changed(
                &mut plan,
                "semantic_cache_threshold",
                old.semantic_cache_threshold.to_string(),
                new.semantic_cache_threshold.to_string(),
            );
        }
        if old.semantic_embedding_model != new.semantic_embedding_model {
            push_changed(
                &mut plan,
                "semantic_embedding_model",
                old.semantic_embedding_model.as_deref().unwrap_or_default(),
                new.semantic_embedding_model.as_deref().unwrap_or_default(),
            );
        }
        if old.semantic_cache_ttl_secs != new.semantic_cache_ttl_secs {
            push_changed(
                &mut plan,
                "semantic_cache_ttl_secs",
                old.semantic_cache_ttl_secs.to_string(),
                new.semantic_cache_ttl_secs.to_string(),
            );
        }
        if old.semantic_cache_max_entries != new.semantic_cache_max_entries {
            push_changed(
                &mut plan,
                "semantic_cache_max_entries",
                old.semantic_cache_max_entries.to_string(),
                new.semantic_cache_max_entries.to_string(),
            );
        }
        if old.semantic_embedding_timeout_ms != new.semantic_embedding_timeout_ms {
            push_changed(
                &mut plan,
                "semantic_embedding_timeout_ms",
                old.semantic_embedding_timeout_ms.to_string(),
                new.semantic_embedding_timeout_ms.to_string(),
            );
        }
        if old.canary != new.canary {
            push_changed(
                &mut plan,
                "canary",
                old.canary
                    .as_ref()
                    .map(CanaryRule::as_wire)
                    .unwrap_or_default(),
                new.canary
                    .as_ref()
                    .map(CanaryRule::as_wire)
                    .unwrap_or_default(),
            );
        }
        if old.usage_retention_days != new.usage_retention_days {
            push_changed(
                &mut plan,
                "usage_retention_days",
                old.usage_retention_days.to_string(),
                new.usage_retention_days.to_string(),
            );
        }
        if old.cors_origins != new.cors_origins {
            push_changed(
                &mut plan,
                "cors_origins",
                old.cors_origins.join(","),
                new.cors_origins.join(","),
            );
        }

        plan
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.restart_required.is_empty() && self.rejected.is_empty()
    }

    pub fn changed_fields(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.changed.iter().map(|change| change.field)
    }
}

fn secret_transition(old_set: bool, new_set: bool) -> (&'static str, &'static str) {
    match (old_set, new_set) {
        (false, true) => ("unset", "set"),
        (true, false) => ("set", "unset"),
        (true, true) => ("set", "rotated"),
        (false, false) => ("unset", "unset"),
    }
}

impl RoutingSettings {
    pub fn lease_config(&self) -> rrouter_router::LeaseConfig {
        rrouter_router::LeaseConfig {
            ttl_secs: self.session_lease_ttl_secs,
            max_entries: self.session_lease_max_entries,
            headroom_hysteresis_delta: self.headroom_hysteresis_delta,
        }
        .sanitized()
    }

    pub fn plan_against(&self, candidate: &RoutingSettings) -> ReloadPlan {
        let mut plan = ReloadPlan::default();
        if self.failure_policy != candidate.failure_policy {
            plan.restart_required.push(RestartRequired {
                field: "failure_policy",
                reason: "built into the dispatcher at startup; restart to apply",
            });
        }
        if self.health != candidate.health {
            plan.restart_required.push(RestartRequired {
                field: "health",
                reason: "the circuit breaker is built with it at startup; restart to apply",
            });
        }
        if self.cache_breakpoints != candidate.cache_breakpoints {
            push_changed(
                &mut plan,
                "cache_breakpoints",
                self.cache_breakpoints.to_string(),
                candidate.cache_breakpoints.to_string(),
            );
        }
        if self.cache_breakpoint_ttl != candidate.cache_breakpoint_ttl {
            push_changed(
                &mut plan,
                "cache_breakpoint_ttl",
                self.cache_breakpoint_ttl.as_str().to_string(),
                candidate.cache_breakpoint_ttl.as_str().to_string(),
            );
        }
        if self.health_probe_interval_secs != candidate.health_probe_interval_secs {
            push_changed(
                &mut plan,
                "health_probe_interval_secs",
                self.health_probe_interval_secs.to_string(),
                candidate.health_probe_interval_secs.to_string(),
            );
        }
        if self.session_header != candidate.session_header {
            push_changed(
                &mut plan,
                "session_header",
                describe_session_header(&self.session_header),
                describe_session_header(&candidate.session_header),
            );
        }
        if self.session_lease_ttl_secs != candidate.session_lease_ttl_secs {
            push_changed(
                &mut plan,
                "session_lease_ttl_secs",
                self.session_lease_ttl_secs.to_string(),
                candidate.session_lease_ttl_secs.to_string(),
            );
        }
        if self.session_lease_max_entries != candidate.session_lease_max_entries {
            push_changed(
                &mut plan,
                "session_lease_max_entries",
                self.session_lease_max_entries.to_string(),
                candidate.session_lease_max_entries.to_string(),
            );
        }
        if self.headroom_hysteresis_delta != candidate.headroom_hysteresis_delta {
            push_changed(
                &mut plan,
                "headroom_hysteresis_delta",
                self.headroom_hysteresis_delta.to_string(),
                candidate.headroom_hysteresis_delta.to_string(),
            );
        }
        if self.budget_diversion_percent != candidate.budget_diversion_percent {
            push_changed(
                &mut plan,
                "budget_diversion_percent",
                self.budget_diversion_percent.to_string(),
                candidate.budget_diversion_percent.to_string(),
            );
        }
        if self.budget_diversion_model != candidate.budget_diversion_model {
            push_changed(
                &mut plan,
                "budget_diversion_model",
                self.budget_diversion_model.clone().unwrap_or_default(),
                candidate.budget_diversion_model.clone().unwrap_or_default(),
            );
        }
        if self.rules != candidate.rules {
            push_changed(
                &mut plan,
                "rules",
                self.rules.rules.len().to_string(),
                candidate.rules.rules.len().to_string(),
            );
        }
        plan
    }
}

impl Loaded {
    pub fn plan_against(&self, old: &Config) -> ReloadPlan {
        ReloadPlan::between(old, &self.config)
    }
}

pub(super) fn log_format_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> LogFormat {
    match raw {
        None => LogFormat::Text,
        Some(raw) => LogFormat::parse(raw.untrimmed()).unwrap_or_else(|| {
            problems.push(format!("{} is not one of text, json", raw.describe()));
            LogFormat::Text
        }),
    }
}

#[cfg(feature = "otel")]
pub(super) fn otel_setting(source: &mut Source, problems: &mut Vec<String>) -> Option<OtelConfig> {
    if !source.present("otel_endpoint", "RROUTER_OTEL_ENDPOINT") {
        return None;
    }
    let endpoint = source.raw("otel_endpoint", "RROUTER_OTEL_ENDPOINT")?;
    let service_name = source
        .raw("otel_service_name", "RROUTER_OTEL_SERVICE_NAME")
        .map_or_else(
            || OtelConfig::DEFAULT_SERVICE_NAME.to_string(),
            |raw| raw.into_owned(),
        );
    let ratio = match source.raw("otel_sample_ratio", "RROUTER_OTEL_SAMPLE_RATIO") {
        None => OtelConfig::DEFAULT_SAMPLE_RATIO,
        Some(raw) => raw
            .number(problems, "is not a ratio between 0.0 and 1.0")
            .unwrap_or(OtelConfig::DEFAULT_SAMPLE_RATIO),
    };
    match OtelConfig::validate(endpoint.untrimmed(), &service_name, ratio) {
        Ok(config) => Some(config),
        Err(message) => {
            problems.push(format!("{}: {message}", endpoint.describe()));
            None
        }
    }
}

#[cfg(all(test, feature = "otel"))]
mod otel_config_tests {
    use super::OtelConfig;

    #[test]
    fn a_valid_endpoint_service_and_ratio_round_trip() {
        let config = OtelConfig::validate(
            "  https://collector.example:4318/v1/traces  ",
            " rrouter ",
            0.25,
        )
        .expect("valid");
        assert_eq!(config.endpoint, "https://collector.example:4318/v1/traces");
        assert_eq!(config.service_name, "rrouter");
        assert_eq!(config.sample_ratio, 0.25);
    }

    #[test]
    fn invalid_endpoints_are_rejected() {
        for endpoint in [
            "",
            "collector:4318/v1/traces",
            "ftp://collector/v1/traces",
            "https:///v1/traces",
            "https://collector example/v1/traces",
        ] {
            assert!(
                OtelConfig::validate(endpoint, "rrouter", 1.0).is_err(),
                "{endpoint:?} must be rejected"
            );
        }
    }

    #[test]
    fn service_name_and_ratio_bounds_are_enforced() {
        assert!(OtelConfig::validate("https://c/v1/traces", "", 1.0).is_err());
        assert!(OtelConfig::validate("https://c/v1/traces", "a\u{0}b", 1.0).is_err());
        assert!(OtelConfig::validate("https://c/v1/traces", "rrouter", -0.1).is_err());
        assert!(OtelConfig::validate("https://c/v1/traces", "rrouter", 1.1).is_err());
        assert!(OtelConfig::validate("https://c/v1/traces", "rrouter", f64::INFINITY).is_err());
        assert!(OtelConfig::validate("https://c/v1/traces", "rrouter", 0.0).is_ok());
        assert!(OtelConfig::validate("https://c/v1/traces", "rrouter", 1.0).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::access_log_setting;
    use super::super::tests::{base, raw_env};
    use super::{log_format_setting, CacheMode, LogFormat};

    #[test]
    fn cache_names_parse_and_unknown_values_are_refused() {
        assert_eq!(CacheMode::parse("off"), Some(CacheMode::Off));
        assert_eq!(CacheMode::parse(" SQLite "), Some(CacheMode::Sqlite));
        assert_eq!(CacheMode::parse("redis"), Some(CacheMode::Redis));
        assert_eq!(CacheMode::parse("memcached"), None);
        assert_eq!(CacheMode::parse(""), None);
        assert_eq!(CacheMode::default(), CacheMode::Off, "the cache is opt-in");
        assert_eq!(CacheMode::Off.as_str(), "off");
        assert_eq!(CacheMode::Sqlite.as_str(), "sqlite");
        assert_eq!(CacheMode::Redis.as_str(), "redis");
    }

    #[test]
    fn cors_allows_configured_and_loopback_origins_only() {
        let mut cfg = base();
        cfg.cors_origins = vec!["https://console.example".into()];
        assert_eq!(
            cfg.cors_origin_for("https://console.example"),
            Some("https://console.example".into())
        );
        assert_eq!(
            cfg.cors_origin_for("http://localhost:3000"),
            Some("http://localhost:3000".into())
        );
        assert_eq!(cfg.cors_origin_for("https://evil.example"), None);
        cfg.cors_origins = vec!["*".into()];
        assert_eq!(cfg.cors_origin_for("https://evil.example"), None);
    }

    #[test]
    fn log_format_names_parse_and_unknown_values_are_refused() {
        assert_eq!(LogFormat::parse("text"), Some(LogFormat::Text));
        assert_eq!(LogFormat::parse(" JSON "), Some(LogFormat::Json));
        assert_eq!(LogFormat::parse("pretty"), None);
        assert_eq!(LogFormat::parse(""), None);
        assert_eq!(
            LogFormat::default(),
            LogFormat::Text,
            "text stays the default"
        );
        assert_eq!(LogFormat::Json.as_str(), "json");
    }

    #[test]
    fn log_settings_default_and_refuse_garbage() {
        let mut problems = Vec::new();
        assert_eq!(log_format_setting(None, &mut problems), LogFormat::Text);
        assert!(
            access_log_setting(None, &mut problems),
            "the access line is on by default"
        );
        assert!(problems.is_empty());
        assert_eq!(
            log_format_setting(raw_env("RROUTER_LOG_FORMAT", "json"), &mut problems),
            LogFormat::Json
        );
        assert!(!access_log_setting(
            raw_env("RROUTER_ACCESS_LOG", "false"),
            &mut problems
        ));
        assert!(problems.is_empty());
        log_format_setting(raw_env("RROUTER_LOG_FORMAT", "yaml"), &mut problems);
        access_log_setting(raw_env("RROUTER_ACCESS_LOG", "maybe"), &mut problems);
        assert_eq!(
            problems.len(),
            2,
            "both bad values must fail startup: {problems:?}"
        );
        assert!(
            problems.iter().all(|p| p.contains("RROUTER_")),
            "errors name their source: {problems:?}"
        );
    }
}
