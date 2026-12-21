use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use rrouter_router::{CanaryRule, Strategy};
use serde::Serialize;

#[path = "config_file.rs"]
pub mod config_file;

use config_file::{EnvLookup, FileLayer};

pub const DEFAULT_PORT: u16 = 20128;
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_DATA_DIR: &str = "./data";
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 600;
const DEFAULT_STREAM_FIRST_BYTE_TIMEOUT_SECS: u64 = 60;
const DEFAULT_STREAM_IDLE_TIMEOUT_SECS: u64 = 120;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 15;
const DEFAULT_MAX_CONCURRENCY: usize = 512;
const DEFAULT_LOG: &str = "rrouter=info";
const DEFAULT_HEDGE_MS: usize = 0;
const MAX_HEDGE_MS: usize = 60_000;
const DEFAULT_MAX_ATTEMPTS: usize = 4;
const MAX_ATTEMPTS_CEILING: usize = 8;
const DEFAULT_RETRY_ATTEMPTS: usize = 1;
const MAX_RETRY_ATTEMPTS: usize = 5;
const DEFAULT_RETRY_BASE_MS: usize = 200;
const MAX_RETRY_BASE_MS: usize = 5_000;
const DEFAULT_RETRY_MAX_MS: usize = 5_000;
const MAX_RETRY_MAX_MS: usize = 60_000;
const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 20;
const DEFAULT_CACHE_TTL_SECS: usize = 300;
const MAX_CACHE_TTL_SECS: usize = 86_400;
const DEFAULT_CACHE_MAX_ENTRIES: usize = 1_000;
const MAX_CACHE_ENTRIES: usize = 100_000;
const DEFAULT_SEMANTIC_TTL_SECS: usize = 3_600;
const DEFAULT_SEMANTIC_THRESHOLD: f64 = 0.92;
const DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 1_500;
const MIN_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 10;
const MAX_SEMANTIC_EMBEDDING_TIMEOUT_MS: usize = 30_000;
const DEFAULT_HEALTH_PROBE_INTERVAL_SECS: u64 = 30;
const MAX_HEALTH_PROBE_INTERVAL_SECS: usize = 86_400;
const DEFAULT_SUBSCRIPTION_RESERVE_PERCENT: u8 = 90;

const DEFAULT_USAGE_RETENTION_DAYS: usize = 0;
const MAX_USAGE_RETENTION_DAYS: usize = 3650;
const USAGE_RETENTION_VAR: &str = "RROUTER_USAGE_RETENTION_DAYS";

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

const DEFAULT_DB_MAX_CONNECTIONS: usize = 16;
const MAX_DB_MAX_CONNECTIONS: usize = 256;
const DEFAULT_REDIS_KEY_PREFIX: &str = "rrouter";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Default,
    File,
    Env,
}

#[derive(Debug, Clone)]
struct Raw {
    value: String,
    origin: Origin,
    head: String,
}

impl Raw {
    fn env(name: &str, value: String) -> Self {
        Self {
            value,
            origin: Origin::Env,
            head: name.to_string(),
        }
    }

    fn file(path: &Path, field: &str, value: &str) -> Self {
        Self {
            value: value.to_string(),
            origin: Origin::File,
            head: format!("config file {}: field {field:?}", path.display()),
        }
    }

    fn describe(&self) -> String {
        match self.origin {
            Origin::Env => format!("{}={:?}", self.head, self.value),
            _ => format!("{} = {:?}", self.head, self.value),
        }
    }

    fn head(&self) -> &str {
        &self.head
    }

    fn text(&self) -> &str {
        self.value.trim()
    }

    fn untrimmed(&self) -> &str {
        &self.value
    }

    fn owned(&self) -> String {
        self.text().to_string()
    }

    fn into_owned(self) -> String {
        self.value
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(&self.value)
    }

    fn list(&self, separator: char) -> impl Iterator<Item = &str> {
        self.value.split(separator)
    }

    fn number<T: std::str::FromStr>(
        &self,
        problems: &mut Vec<String>,
        expected: &str,
    ) -> Option<T> {
        match self.value.parse::<T>() {
            Ok(value) => Some(value),
            Err(_) => {
                problems.push(format!("{} {expected}", self.describe()));
                None
            }
        }
    }

    fn flag(&self, problems: &mut Vec<String>, fallback: bool) -> bool {
        parse_bool(&self.value).unwrap_or_else(|| {
            problems.push(format!("{} is not a boolean", self.describe()));
            fallback
        })
    }

    fn count(&self, problems: &mut Vec<String>, fallback: usize) -> usize {
        self.number(problems, "is not a non-negative integer")
            .unwrap_or(fallback)
    }

    fn secs(&self, problems: &mut Vec<String>, allow_zero: bool, fallback: u64) -> u64 {
        match self.value.parse::<u64>() {
            Ok(seconds) if seconds > 0 || (allow_zero && seconds == 0) => seconds,
            _ => {
                problems.push(if allow_zero {
                    format!(
                        "{}={:?} is not a number of seconds (0 disables the wait)",
                        self.head, self.value
                    )
                } else {
                    format!(
                        "{}={:?} is not a positive number of seconds",
                        self.head, self.value
                    )
                });
                fallback
            }
        }
    }

    fn secret(&self, problems: &mut Vec<String>, bytes: usize) -> String {
        let characters = bytes * 2;
        if self.value.len() != characters || !self.value.bytes().all(|b| b.is_ascii_hexdigit()) {
            problems.push(format!(
                "{} must be {characters} hex characters ({bytes} bytes)",
                self.head
            ));
        }
        self.value.clone()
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

#[derive(Debug, Clone, Default, Serialize)]
#[serde(transparent)]
pub struct SourceMap(BTreeMap<&'static str, Origin>);

impl SourceMap {
    pub fn origin(&self, field: &str) -> Option<Origin> {
        self.0.get(field).copied()
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for origin in self.0.values() {
            match origin {
                Origin::Env => counts.0 += 1,
                Origin::File => counts.1 += 1,
                Origin::Default => counts.2 += 1,
            }
        }
        counts
    }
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

#[cfg(feature = "otel")]
fn otel_setting(source: &mut Source, problems: &mut Vec<String>) -> Option<OtelConfig> {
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
            .number(&mut problems, "is not a ratio between 0.0 and 1.0")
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

    pub fn plan_against(&self, old: &Config) -> ReloadPlan {
        ReloadPlan::between(old, &self.config)
    }
}

#[derive(Debug)]
pub struct ConfigSnapshot {
    config: RwLock<Arc<Config>>,
    routing: RwLock<Arc<RoutingSettings>>,
    ha: RwLock<Arc<HaConfig>>,
    egress: crate::egress::EgressPool,
}

impl ConfigSnapshot {
    pub fn new(config: Config) -> Self {
        let egress = crate::egress::EgressPool::seeded(&config.data_dir);
        Self {
            config: RwLock::new(Arc::new(config)),
            routing: RwLock::new(Arc::new(RoutingSettings::default())),
            ha: RwLock::new(Arc::new(HaConfig::default())),
            egress,
        }
    }

    pub fn with_routing(mut self, routing: RoutingSettings) -> Self {
        self.routing = RwLock::new(Arc::new(routing));
        self
    }

    pub fn with_ha(mut self, ha: HaConfig) -> Self {
        self.ha = RwLock::new(Arc::new(ha));
        self
    }

    pub fn ha(&self) -> Arc<HaConfig> {
        let guard = self
            .ha
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn egress(&self) -> &crate::egress::EgressPool {
        &self.egress
    }

    pub fn load(&self) -> Arc<Config> {
        let guard = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn routing(&self) -> Arc<RoutingSettings> {
        let guard = self
            .routing
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&guard)
    }

    pub fn store(&self, config: Arc<Config>) -> Arc<Config> {
        std::mem::replace(
            &mut *self
                .config
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            config,
        )
    }

    pub fn apply(&self, candidate: &Config) -> ReloadOutcome {
        let current = self.load();
        let plan = ReloadPlan::between(&current, candidate);
        if plan.changed.is_empty() {
            return ReloadOutcome {
                plan,
                config: current,
                applied: false,
            };
        }
        let next = Arc::new(current.reloaded(candidate, &plan));
        let _previous = self.store(Arc::clone(&next));
        ReloadOutcome {
            plan,
            config: next,
            applied: true,
        }
    }

    pub fn apply_routing(&self, candidate: &Config, routing: &RoutingSettings) -> ReloadOutcome {
        let current = self.load();
        let mut plan = ReloadPlan::between(&current, candidate);
        let previous_routing = self.routing();
        let routing_plan = previous_routing.plan_against(routing);
        plan.changed.extend(routing_plan.changed);
        plan.restart_required.extend(routing_plan.restart_required);
        plan.rejected.extend(routing_plan.rejected);
        if plan.changed.is_empty() && plan.restart_required.is_empty() {
            return ReloadOutcome {
                plan,
                config: current,
                applied: false,
            };
        }
        let applied = !plan.changed.is_empty();
        let next = Arc::new(current.reloaded(candidate, &plan));
        let _previous = self.store(Arc::clone(&next));
        *self
            .routing
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(routing.clone());
        ReloadOutcome {
            plan,
            config: next,
            applied,
        }
    }
}

impl From<Config> for ConfigSnapshot {
    fn from(config: Config) -> Self {
        Self::new(config)
    }
}

#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub plan: ReloadPlan,
    pub config: Arc<Config>,
    pub applied: bool,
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

fn push_changed(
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

fn secret_transition(old_set: bool, new_set: bool) -> (&'static str, &'static str) {
    match (old_set, new_set) {
        (false, true) => ("unset", "set"),
        (true, false) => ("set", "unset"),
        (true, true) => ("set", "rotated"),
        (false, false) => ("unset", "unset"),
    }
}

struct Source<'a> {
    env: EnvLookup<'a>,
    file: Option<&'a FileLayer>,
    sources: SourceMap,
}

impl Source<'_> {
    fn raw(&mut self, field: &'static str, env_name: &str) -> Option<Raw> {
        self.pick(field, env_name, true)
    }

    fn raw_set(&mut self, field: &'static str, env_name: &str) -> Option<Raw> {
        self.pick(field, env_name, false)
    }

    #[cfg_attr(not(feature = "otel"), allow(dead_code))]
    fn present(&self, field: &str, env_name: &str) -> bool {
        let usable = |value: String| !value.is_empty();
        (self.env)(env_name).is_some_and(usable)
            || self
                .file
                .and_then(|file| file.get(field))
                .is_some_and(|value| usable(value.to_string()))
    }

    fn pick(&mut self, field: &'static str, env_name: &str, allow_empty: bool) -> Option<Raw> {
        let usable = |value: String| {
            if allow_empty || !value.is_empty() {
                Some(value)
            } else {
                None
            }
        };
        if let Some(value) = (self.env)(env_name).and_then(usable) {
            self.sources.0.insert(field, Origin::Env);
            return Some(Raw::env(env_name, value));
        }
        if let Some(file) = self.file {
            if let Some(value) = file.get(field).and_then(|v| usable(v.to_string())) {
                self.sources.0.insert(field, Origin::File);
                return Some(Raw::file(&file.path, field, &value));
            }
        }
        self.sources.0.insert(field, Origin::Default);
        None
    }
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
        let mut source = Source {
            env,
            file: file.as_ref(),
            sources: SourceMap::default(),
        };

        let port = match source.raw("port", "RROUTER_PORT") {
            None => DEFAULT_PORT,
            Some(raw) => raw
                .number(&mut problems, "is not a port number")
                .unwrap_or(0),
        };
        let host = match source.raw("host", "RROUTER_HOST") {
            None => DEFAULT_HOST
                .parse()
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            Some(raw) => raw
                .number(&mut problems, "is not an IP address")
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
        let store_backend =
            match source.raw("store_backend", "RROUTER_STORE_BACKEND") {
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
                    "RROUTER_DATABASE_URL is required when RROUTER_STORE_BACKEND=postgres"
                        .to_string(),
                );
            }
            if master_key.is_none() {
                problems.push(
                    "RROUTER_MASTER_KEY is required when RROUTER_STORE_BACKEND=postgres so all replicas share one encryption key"
                        .to_string(),
                );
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
        let sources = std::mem::take(&mut source.sources);
        drop(source);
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

    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("rrouter.db")
    }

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

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string())
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn bool_var(raw: Option<Raw>, default: bool, problems: &mut Vec<String>) -> bool {
    match raw {
        None => default,
        Some(raw) => raw.flag(problems, default),
    }
}

fn secs_var(raw: Option<Raw>, default: u64, problems: &mut Vec<String>) -> u64 {
    secs_var_in(raw, default, false, problems)
}

fn secs_var_allow_zero(raw: Option<Raw>, default: u64, problems: &mut Vec<String>) -> u64 {
    secs_var_in(raw, default, true, problems)
}

fn secs_var_in(
    raw: Option<Raw>,
    default: u64,
    allow_zero: bool,
    problems: &mut Vec<String>,
) -> u64 {
    match raw {
        None => default,
        Some(raw) => raw.secs(problems, allow_zero, default),
    }
}

fn usize_var(raw: Option<Raw>, default: usize, problems: &mut Vec<String>) -> usize {
    match raw {
        None => default,
        Some(raw) => raw.count(problems, default),
    }
}

fn clamp_attempts(raw: usize) -> usize {
    raw.clamp(1, MAX_ATTEMPTS_CEILING)
}

fn clamped_var(
    raw: Option<Raw>,
    default: usize,
    min: usize,
    max: usize,
    problems: &mut Vec<String>,
) -> usize {
    match raw {
        None => default,
        Some(raw) => raw
            .number::<usize>(problems, "is not a non-negative integer")
            .map_or(default, |value| value.clamp(min, max)),
    }
}

fn clamp_cache_ttl(raw: usize) -> usize {
    raw.clamp(1, MAX_CACHE_TTL_SECS)
}

fn clamp_cache_entries(raw: usize) -> usize {
    raw.clamp(1, MAX_CACHE_ENTRIES)
}

fn log_format_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> LogFormat {
    match raw {
        None => LogFormat::Text,
        Some(raw) => LogFormat::parse(raw.untrimmed()).unwrap_or_else(|| {
            problems.push(format!("{} is not one of text, json", raw.describe()));
            LogFormat::Text
        }),
    }
}

const DEFAULT_SESSION_HEADER: &str = "x-rrouter-session";

fn describe_session_header(value: &Option<String>) -> String {
    value.clone().unwrap_or_default()
}

fn session_header_setting(file: Option<&FileLayer>, problems: &mut Vec<String>) -> Option<String> {
    let Some(raw) = file.and_then(FileLayer::session_header) else {
        return Some(DEFAULT_SESSION_HEADER.to_string());
    };
    if raw.is_empty() {
        return None;
    }
    let name = raw.trim().to_ascii_lowercase();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        problems.push(format!("session_header {raw:?} is not an HTTP header name"));
        return Some(DEFAULT_SESSION_HEADER.to_string());
    }
    Some(name)
}

fn budget_diversion_percent_setting(file: Option<&FileLayer>, problems: &mut Vec<String>) -> u8 {
    match file.and_then(FileLayer::budget_diversion_percent) {
        None => 0,
        Some(percent) if percent <= 100 => percent,
        Some(percent) => {
            problems.push(format!(
                "budget_diversion_percent {percent} is not a percentage between 0 and 100"
            ));
            0
        }
    }
}

fn budget_diversion_model_setting(file: Option<&FileLayer>) -> Option<String> {
    file.and_then(FileLayer::budget_diversion_model)
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty())
}

fn strategy_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> Strategy {
    match raw {
        None => Strategy::Priority,
        Some(raw) => Strategy::parse(raw.untrimmed()).unwrap_or_else(|| {
            problems.push(format!(
                "{} is not one of priority, weighted, least_latency, least_busy,                  usage_based, cheapest",
                raw.describe()
            ));
            Strategy::Priority
        }),
    }
}

fn access_log_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> bool {
    match raw {
        None => true,
        Some(raw) => raw.flag(problems, true),
    }
}

fn canary_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> Option<CanaryRule> {
    let raw = raw?;
    let value = raw.text();
    if value.is_empty() || value.eq_ignore_ascii_case("off") {
        return None;
    }
    let parsed = value.split_once('=').and_then(|(model, rest)| {
        rest.rsplit_once(':')
            .map(|(provider, percent)| (model, provider, percent))
    });
    let Some((model, provider, percent)) = parsed else {
        problems.push(format!(
            "{} must be model=provider:percent (for example gpt-4.1=azure:10)",
            raw.describe()
        ));
        return None;
    };
    let model = model.trim();
    let provider = provider.trim();
    if model.is_empty() || rrouter_auth::get(provider).is_none() {
        problems.push(format!(
            "{} must name a model ref and a registered provider (got {value:?})",
            raw.describe()
        ));
        return None;
    }
    let Ok(percent) = percent.trim().parse::<u8>() else {
        problems.push(format!(
            "{} has a percentage that is not 0..=100",
            raw.describe()
        ));
        return None;
    };
    if percent > 100 {
        problems.push(format!(
            "{} has a percentage that is not 0..=100",
            raw.describe()
        ));
        return None;
    }
    Some(CanaryRule {
        model: model.to_string(),
        provider: provider.to_string(),
        percent,
    })
}

fn threshold_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> f64 {
    match raw {
        None => DEFAULT_SEMANTIC_THRESHOLD,
        Some(raw) => match raw.text().parse::<f64>() {
            Ok(value) if (0.0..=1.0).contains(&value) => value,
            _ => {
                problems.push(format!("{} must be a number in 0..=1", raw.describe()));
                DEFAULT_SEMANTIC_THRESHOLD
            }
        },
    }
}

fn headroom_hysteresis_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> f64 {
    match raw {
        None => rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA,
        Some(raw) => match raw.text().parse::<f64>() {
            Ok(value) if value.is_finite() && (0.0..=1.0).contains(&value) => value,
            _ => {
                problems.push(format!("{} must be a number in 0..=1", raw.describe()));
                rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA
            }
        },
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_booleans_and_rejects_garbage() {
        assert_eq!(parse_bool("TRUE"), Some(true));
        assert_eq!(parse_bool("0"), Some(false));
        assert_eq!(parse_bool("maybe"), None);
    }

    fn base() -> Config {
        Config {
            host: "127.0.0.1".parse().expect("ip"),
            port: DEFAULT_PORT,
            data_dir: PathBuf::from("/tmp/x"),
            master_key: None,
            require_api_key: false,
            request_timeout_secs: 600,
            stream_first_byte_timeout_secs: 60,
            stream_idle_timeout_secs: 120,
            max_response_bytes: 32 * 1024 * 1024,
            max_error_body_bytes: 64 * 1024,
            connect_timeout_secs: 15,
            log_filter: DEFAULT_LOG.into(),
            static_dir: None,
            cors_origins: vec![],
            allow_remote_admin: false,
            admin_token: None,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_attempts: DEFAULT_RETRY_ATTEMPTS,
            retry_base_ms: DEFAULT_RETRY_BASE_MS as u64,
            retry_max_ms: DEFAULT_RETRY_MAX_MS as u64,
            shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
            strategy: Strategy::Priority,
            cache: CacheMode::Off,
            cache_ttl_secs: DEFAULT_CACHE_TTL_SECS as u64,
            cache_max_entries: DEFAULT_CACHE_MAX_ENTRIES,
            usage_retention_days: DEFAULT_USAGE_RETENTION_DAYS,
            log_format: LogFormat::Text,
            access_log: true,
            hedge_ms: 0,
            canary: None,
            subscription_reserve_percent: 90,
            semantic_cache: CacheMode::Off,
            semantic_cache_threshold: 0.92,
            semantic_embedding_model: None,
            semantic_cache_ttl_secs: 3600,
            semantic_cache_max_entries: 1000,
            semantic_embedding_timeout_ms: DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS as u64,
        }
    }

    #[test]
    fn canary_setting_parses_and_refuses_garbage() {
        let mut problems = Vec::new();
        assert_eq!(
            canary_setting(raw_env("RROUTER_CANARY", "gpt-4.1=azure:10"), &mut problems),
            Some(CanaryRule {
                model: "gpt-4.1".to_string(),
                provider: "azure".to_string(),
                percent: 10,
            })
        );
        assert!(canary_setting(raw_env("RROUTER_CANARY", "off"), &mut problems).is_none());
        assert!(canary_setting(None, &mut problems).is_none());
        assert!(problems.is_empty(), "{problems:?}");

        for bad in [
            "nonsense",
            "gpt-4.1=nope:10",
            "gpt-4.1=azure:101",
            "gpt-4.1=azure:x",
            "=azure:10",
        ] {
            let mut problems = Vec::new();
            assert!(
                canary_setting(raw_env("RROUTER_CANARY", bad), &mut problems).is_none(),
                "{bad} must be refused"
            );
            assert_eq!(problems.len(), 1, "{bad}");
            assert!(
                problems[0].contains("RROUTER_CANARY"),
                "{bad}: {:?}",
                problems[0]
            );
        }
    }

    #[test]
    fn hedge_delay_is_clamped_and_garbage_is_refused() {
        let mut problems = Vec::new();
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "50"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            50
        );
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "999999"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            MAX_HEDGE_MS,
            "an oversized delay is clamped, not refused"
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "soon"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            DEFAULT_HEDGE_MS
        );
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn semantic_cache_settings_are_validated_at_startup() {
        let disabled = Config::resolve(&env_map(&[]), None).expect("defaults");
        assert_eq!(disabled.config.semantic_cache, CacheMode::Off);
        assert_eq!(disabled.config.semantic_cache_threshold, 0.92);
        assert!(disabled.config.semantic_embedding_model.is_none());

        let valid = Config::resolve(
            &env_map(&[
                ("RROUTER_SEMANTIC_CACHE", "sqlite"),
                ("RROUTER_SEMANTIC_CACHE_THRESHOLD", "0.8"),
                (
                    "RROUTER_SEMANTIC_EMBEDDING_MODEL",
                    "openai/text-embedding-3-small",
                ),
                ("RROUTER_SEMANTIC_CACHE_TTL_SECS", "120"),
                ("RROUTER_SEMANTIC_CACHE_MAX_ENTRIES", "10"),
            ]),
            None,
        )
        .expect("a complete configuration resolves");
        assert_eq!(valid.config.semantic_cache, CacheMode::Sqlite);
        assert!((valid.config.semantic_cache_threshold - 0.8).abs() < 1e-9);
        assert_eq!(
            valid.config.semantic_embedding_model.as_deref(),
            Some("openai/text-embedding-3-small")
        );
        assert_eq!(valid.config.semantic_cache_ttl_secs, 120);
        assert_eq!(valid.config.semantic_cache_max_entries, 10);

        for (env, expected) in [
            (
                vec![("RROUTER_SEMANTIC_CACHE", "sqlite")],
                "RROUTER_SEMANTIC_EMBEDDING_MODEL is required",
            ),
            (
                vec![
                    ("RROUTER_SEMANTIC_CACHE", "sqlite"),
                    ("RROUTER_SEMANTIC_EMBEDDING_MODEL", "not-a-ref"),
                ],
                "must be provider/model",
            ),
            (
                vec![
                    ("RROUTER_SEMANTIC_CACHE", "sqlite"),
                    ("RROUTER_SEMANTIC_EMBEDDING_MODEL", "nope/model"),
                ],
                "must be provider/model",
            ),
            (
                vec![("RROUTER_SEMANTIC_CACHE", "banana")],
                "is not one of off, sqlite",
            ),
            (
                vec![("RROUTER_SEMANTIC_CACHE_THRESHOLD", "1.5")],
                "must be a number in 0..=1",
            ),
        ] {
            let error = Config::resolve(&env_map(&env), None)
                .expect_err(&format!("{env:?} must be refused"));
            assert!(
                error.contains(expected),
                "{env:?}: {error} is missing {expected:?}"
            );
        }
    }

    #[test]
    fn strategy_names_parse_and_unknown_values_are_refused() {
        assert_eq!(Strategy::parse("priority"), Some(Strategy::Priority));
        assert_eq!(Strategy::parse(" Weighted "), Some(Strategy::Weighted));
        assert_eq!(
            Strategy::parse("least_latency"),
            Some(Strategy::LeastLatency)
        );
        assert_eq!(Strategy::parse("CHEAPEST"), Some(Strategy::Cheapest));
        assert_eq!(Strategy::parse("least-latency"), None);
        assert_eq!(Strategy::parse(""), None);
        let mut problems = Vec::new();
        assert_eq!(strategy_setting(None, &mut problems), Strategy::Priority);
        assert_eq!(
            strategy_setting(raw_env("RROUTER_STRATEGY", "cheapest"), &mut problems),
            Strategy::Cheapest
        );
        assert!(
            problems.is_empty(),
            "valid settings must not report problems"
        );
        assert_eq!(
            strategy_setting(raw_env("RROUTER_STRATEGY", "round_robin"), &mut problems),
            Strategy::Priority
        );
        assert_eq!(problems.len(), 1);
        for name in ["priority", "weighted", "least_latency", "cheapest"] {
            assert!(
                problems[0].contains(name),
                "{name} missing from {:?}",
                problems[0]
            );
        }
        assert!(
            problems[0].contains("RROUTER_STRATEGY"),
            "the error must name the source: {:?}",
            problems[0]
        );
    }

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
    fn cache_numbers_are_clamped_into_the_supported_range() {
        assert_eq!(
            clamp_cache_ttl(0),
            1,
            "zero would make every entry expire at once"
        );
        assert_eq!(clamp_cache_ttl(300), 300);
        assert_eq!(clamp_cache_ttl(86_400), 86_400);
        assert_eq!(clamp_cache_ttl(usize::MAX), MAX_CACHE_TTL_SECS);
        assert_eq!(clamp_cache_entries(0), 1);
        assert_eq!(clamp_cache_entries(1_000), 1_000);
        assert_eq!(clamp_cache_entries(100_000), 100_000);
        assert_eq!(clamp_cache_entries(usize::MAX), MAX_CACHE_ENTRIES);
    }

    #[test]
    fn attempts_are_clamped_into_the_supported_range() {
        assert_eq!(clamp_attempts(0), 1, "zero sends would fail every request");
        assert_eq!(clamp_attempts(1), 1);
        assert_eq!(clamp_attempts(4), 4);
        assert_eq!(clamp_attempts(8), 8);
        assert_eq!(clamp_attempts(100), MAX_ATTEMPTS_CEILING);
        assert_eq!(clamp_attempts(usize::MAX), MAX_ATTEMPTS_CEILING);
    }

    #[test]
    fn retry_settings_default_clamp_and_refuse_garbage() {
        static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|p| p.into_inner());
        let read = |name: &str, default: usize, max: usize, problems: &mut Vec<String>| {
            clamped_var(
                var(name).map(|value| Raw::env(name, value)),
                default,
                0,
                max,
                problems,
            )
        };

        for name in [
            "RROUTER_RETRY_ATTEMPTS",
            "RROUTER_RETRY_BASE_MS",
            "RROUTER_RETRY_MAX_MS",
        ] {
            std::env::remove_var(name);
        }
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            1,
            "one retry per candidate is the default"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            200
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            5_000
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "2");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "1");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "50");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            2
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            1
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            50
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "0");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "0");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "0");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            0,
            "zero retries is a legitimate off switch"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            0
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            0
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "99");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "999999");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "999999");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            MAX_RETRY_ATTEMPTS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            MAX_RETRY_BASE_MS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            MAX_RETRY_MAX_MS
        );
        assert!(
            problems.is_empty(),
            "an oversized bound is clamped, not refused"
        );

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "many");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "-1");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "5s");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            DEFAULT_RETRY_ATTEMPTS,
            "garbage falls back to the default"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            DEFAULT_RETRY_BASE_MS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            DEFAULT_RETRY_MAX_MS
        );
        assert_eq!(
            problems.len(),
            3,
            "each bad value must fail startup: {problems:?}"
        );

        for name in [
            "RROUTER_RETRY_ATTEMPTS",
            "RROUTER_RETRY_BASE_MS",
            "RROUTER_RETRY_MAX_MS",
        ] {
            std::env::remove_var(name);
        }
    }

    #[test]
    fn usage_retention_defaults_to_zero_and_is_clamped() {
        static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|p| p.into_inner());
        let read = |problems: &mut Vec<String>| {
            clamped_var(
                var(USAGE_RETENTION_VAR).map(|value| Raw::env(USAGE_RETENTION_VAR, value)),
                DEFAULT_USAGE_RETENTION_DAYS,
                0,
                MAX_USAGE_RETENTION_DAYS,
                problems,
            )
        };

        std::env::remove_var(USAGE_RETENTION_VAR);
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), 0, "unset keeps history forever");
        assert!(problems.is_empty());

        std::env::set_var(USAGE_RETENTION_VAR, "30");
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), 30);
        assert!(problems.is_empty());

        std::env::set_var(USAGE_RETENTION_VAR, "99999");
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), MAX_USAGE_RETENTION_DAYS);
        assert!(
            problems.is_empty(),
            "an oversized bound is clamped, not refused"
        );

        std::env::set_var(USAGE_RETENTION_VAR, "-1");
        let mut problems = Vec::new();
        assert_eq!(
            read(&mut problems),
            0,
            "a bad value falls back to the default"
        );
        assert_eq!(problems.len(), 1, "garbage must fail startup: {problems:?}");

        std::env::remove_var(USAGE_RETENTION_VAR);
    }

    #[test]
    fn redacted_view_hides_the_key_material() {
        let mut cfg = base();
        cfg.master_key = Some("ab".repeat(32));
        let json = serde_json::to_string(&cfg.redacted()).expect("serialize");
        assert!(json.contains("\"port\":20128"));
        assert!(!json.contains(&"ab".repeat(32)));
        assert!(json.contains("\"master_key\":\"env\""));
        assert!(json.contains("\"admin_token\":\"unset\""));
    }

    #[test]
    fn redacted_view_says_whether_an_admin_token_is_configured_without_showing_it() {
        let token = "adm-0123456789abcdef";
        let mut cfg = base();
        cfg.admin_token = Some(token.into());
        cfg.max_concurrency = 7;
        cfg.max_attempts = 2;
        cfg.shutdown_grace_secs = 0;
        cfg.cache = CacheMode::Sqlite;
        cfg.cache_ttl_secs = 60;
        cfg.cache_max_entries = 5;
        let json = serde_json::to_string(&cfg.redacted()).expect("serialize");
        assert!(json.contains("\"admin_token\":\"set\""));
        assert!(
            !json.contains(token),
            "the token itself must never be printed: {json}"
        );
        assert!(json.contains("\"max_concurrency\":7"));
        assert!(json.contains("\"max_attempts\":2"));
        assert!(json.contains("\"shutdown_grace_secs\":0"));
        assert!(json.contains("\"strategy\":\"priority\""));
        assert!(json.contains("\"cache\":\"sqlite\""));
        assert!(json.contains("\"cache_ttl_secs\":60"));
        assert!(json.contains("\"cache_max_entries\":5"));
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

    fn raw_env(name: &str, value: &str) -> Option<Raw> {
        Some(Raw::env(name, value.to_string()))
    }

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn file_at(path: &str, json: &str) -> Result<FileLayer, String> {
        FileLayer::parse(Path::new(path), json, &env_map(&[]))
    }

    #[test]
    fn defaults_are_unchanged_without_a_file_or_environment() {
        let loaded = Config::resolve(&env_map(&[]), None).expect("defaults must always resolve");
        let expected = base();
        assert_eq!(loaded.config.host, expected.host);
        assert_eq!(loaded.config.port, DEFAULT_PORT);
        assert_eq!(loaded.config.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        assert!(!loaded.config.require_api_key);
        assert_eq!(loaded.config.max_attempts, DEFAULT_MAX_ATTEMPTS);
        assert_eq!(loaded.config.retry_attempts, DEFAULT_RETRY_ATTEMPTS);
        assert_eq!(loaded.config.strategy, Strategy::Priority);
        assert_eq!(loaded.config.cache, CacheMode::Off);
        assert_eq!(loaded.config.cache_ttl_secs, DEFAULT_CACHE_TTL_SECS as u64);
        assert_eq!(loaded.config.log_format, LogFormat::Text);
        assert!(loaded.config.access_log);
        assert!(loaded.config.master_key.is_none());
        assert!(loaded.config.admin_token.is_none());
        assert!(loaded.config.cors_origins.is_empty());
        assert_eq!(loaded.sources.counts(), (0, 0, 51));
        assert!(loaded.config_file.is_none());
    }

    #[test]
    fn the_environment_overrides_the_file() {
        let file = file_at(
            "/etc/rrouter.json",
            r#"{"cache":"sqlite","max_concurrency":7,"max_attempts":2,"strategy":"weighted"}"#,
        )
        .expect("file parses");
        let env = env_map(&[("RROUTER_CACHE", "off"), ("RROUTER_MAX_CONCURRENCY", "9")]);
        let loaded = Config::resolve(&env, Some(file)).expect("merge");

        assert_eq!(loaded.config.cache, CacheMode::Off, "env wins over file");
        assert_eq!(loaded.config.max_concurrency, 9);
        assert_eq!(
            loaded.config.max_attempts, 2,
            "the file still applies where the environment is silent"
        );
        assert_eq!(loaded.config.strategy, Strategy::Weighted);
        assert_eq!(loaded.sources.origin("cache"), Some(Origin::Env));
        assert_eq!(loaded.sources.origin("max_concurrency"), Some(Origin::Env));
        assert_eq!(loaded.sources.origin("max_attempts"), Some(Origin::File));
        assert_eq!(loaded.sources.origin("port"), Some(Origin::Default));
        assert_eq!(
            loaded.config_file.as_deref().and_then(|p| p.to_str()),
            Some("/etc/rrouter.json")
        );
    }

    #[test]
    fn an_unknown_file_key_names_the_key_and_its_line() {
        let error = file_at("/etc/rrouter.json", "{\n  \"prot\": 8080\n}")
            .expect_err("unknown keys must be refused");
        assert!(error.contains("/etc/rrouter.json"), "{error}");
        assert!(error.contains("prot"), "the key must be named: {error}");
        assert!(error.contains("line 2"), "the line must be named: {error}");
    }

    #[test]
    fn a_file_value_with_the_wrong_type_names_the_line() {
        let error = file_at("/etc/rrouter.json", "{\n  \"port\": \"8080\"\n}")
            .expect_err("a string port must be refused");
        assert!(error.contains("invalid type"), "{error}");
        assert!(error.contains("line 2"), "{error}");
        assert!(!error.contains("RROUTER_PORT"), "{error}");
    }

    #[test]
    fn duplicate_file_keys_are_refused_with_the_second_line() {
        let error = file_at(
            "/etc/rrouter.json",
            "{\"cache\":\"off\",\n\"cache\":\"sqlite\"}",
        )
        .expect_err("duplicate keys must be refused");
        assert!(error.contains("duplicate key \"cache\""), "{error}");
        assert!(error.contains("line 2"), "{error}");
    }

    #[test]
    fn an_inline_secret_is_refused() {
        let error = file_at(
            "/etc/rrouter.json",
            r#"{"admin_token":"adm-inline-secret"}"#,
        )
        .expect_err("inline secrets must be refused");
        assert!(error.contains("inline secrets are not allowed"), "{error}");
        assert!(error.contains("key_env"), "{error}");
        assert!(error.contains("key_file"), "{error}");
        assert!(
            !error.contains("adm-inline-secret"),
            "the rejected value must not be echoed: {error}"
        );
    }

    #[test]
    fn secret_references_resolve_from_the_environment_and_a_file() {
        let key_file =
            std::env::temp_dir().join(format!("rrouter-master-{}.key", uuid::Uuid::new_v4()));
        std::fs::write(&key_file, format!("{}\n", "ab".repeat(32))).expect("write key");
        let json = format!(
            r#"{{"admin_token":{{"key_env":"ADMIN_TOKEN"}},"master_key":{{"key_file":"{}"}}}}"#,
            key_file.display()
        );
        let env = env_map(&[("ADMIN_TOKEN", "token-from-env")]);
        let layer = FileLayer::parse(Path::new("/etc/rrouter.json"), &json, &env)
            .expect("secret refs parse");
        let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
        std::fs::remove_file(&key_file).ok();

        let expected_master = "ab".repeat(32);
        assert_eq!(loaded.config.admin_token.as_deref(), Some("token-from-env"));
        assert_eq!(
            loaded.config.master_key.as_deref(),
            Some(expected_master.as_str())
        );
        assert_eq!(loaded.sources.origin("admin_token"), Some(Origin::File));
        assert_eq!(loaded.sources.origin("master_key"), Some(Origin::File));
    }

    #[test]
    fn a_missing_secret_reference_fails_with_its_name() {
        let error = file_at(
            "/etc/rrouter.json",
            r#"{"admin_token":{"key_env":"ABSENT_FOR_THE_TEST"}}"#,
        )
        .expect_err("an unset key_env must fail");
        assert!(error.contains("ABSENT_FOR_THE_TEST"), "{error}");
        assert!(error.contains("not set"), "{error}");

        let error = file_at(
            "/etc/rrouter.json",
            r#"{"admin_token":{"key_env":"A","key_file":"/tmp/b"}}"#,
        )
        .expect_err("both references must fail");
        assert!(error.contains("mutually exclusive"), "{error}");

        let error = file_at("/etc/rrouter.json", r#"{"admin_token":{}}"#)
            .expect_err("an empty reference must fail");
        assert!(error.contains("key_env"), "{error}");
    }

    #[test]
    fn the_file_cannot_set_the_bind_address() {
        let error = file_at("/etc/rrouter.json", r#"{"host":"0.0.0.0","port":8081}"#)
            .expect_err("bind settings are environment-only");
        assert!(error.contains("RROUTER_HOST"), "{error}");
        assert!(error.contains("RROUTER_PORT"), "{error}");
        assert!(error.contains("startup"), "{error}");
    }

    #[test]
    fn a_wildcard_origin_from_the_file_is_refused() {
        let layer = file_at("/etc/rrouter.json", r#"{"cors_origins":["*"]}"#).expect("file parses");
        let error = Config::resolve(&env_map(&[]), Some(layer)).expect_err("wildcard refused");
        assert!(error.contains("not allowed"), "{error}");
        assert!(error.contains("/etc/rrouter.json"), "{error}");
        assert!(error.contains("cors_origins"), "{error}");
    }

    #[test]
    fn print_config_reports_sources_and_redacts_secrets() {
        let env = env_map(&[
            ("ADMIN_TOKEN", "super-secret-admin-token"),
            ("RROUTER_STRATEGY", "weighted"),
        ]);
        let layer = FileLayer::parse(
            Path::new("/etc/rrouter.json"),
            r#"{"admin_token":{"key_env":"ADMIN_TOKEN"},"max_concurrency":3}"#,
            &env,
        )
        .expect("file parses");
        let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
        let sources = loaded.sources.clone();
        let rendered = serde_json::to_string(&loaded.redacted()).expect("serialize");

        assert!(!rendered.contains("super-secret-admin-token"), "{rendered}");
        assert!(rendered.contains("\"admin_token\":\"set\""), "{rendered}");
        assert!(rendered.contains("\"max_concurrency\":3"), "{rendered}");
        assert!(rendered.contains("\"strategy\":\"weighted\""), "{rendered}");
        assert!(
            rendered.contains("\"config_file\":\"/etc/rrouter.json\""),
            "{rendered}"
        );
        assert!(rendered.contains("\"sources\":{"), "{rendered}");
        assert!(
            rendered.contains("\"max_concurrency\":\"file\""),
            "file provenance missing: {rendered}"
        );
        assert!(
            rendered.contains("\"strategy\":\"env\""),
            "env provenance missing: {rendered}"
        );
        assert!(
            rendered.contains("\"port\":\"default\""),
            "default provenance missing: {rendered}"
        );
        assert_eq!(sources.counts(), (1, 2, 48));
    }

    #[test]
    fn check_config_counts_every_setting() {
        let layer = file_at(
            "/etc/rrouter.json",
            r#"{"cache":"sqlite","cache_ttl_secs":60}"#,
        )
        .expect("file parses");
        let env = env_map(&[("RROUTER_STRATEGY", "cheapest")]);
        let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
        let (env, file, defaults) = loaded.sources.counts();
        assert_eq!((env, file, defaults), (1, 2, 48));
        assert_eq!(env + file + defaults, 51);
    }

    fn temp_file(tag: &str, body: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rrouter-{tag}-{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&path, body).expect("write temp file");
        path
    }

    #[test]
    fn a_changed_strategy_is_a_reload_plan_not_a_restart() {
        let old = Config::resolve(&env_map(&[]), None).expect("old");
        let new =
            Config::resolve(&env_map(&[("RROUTER_STRATEGY", "weighted")]), None).expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);

        assert_eq!(plan.changed.len(), 1, "{plan:?}");
        assert_eq!(plan.changed[0].field, "strategy");
        assert_eq!(plan.changed[0].from, "priority");
        assert_eq!(plan.changed[0].to, "weighted");
        assert!(plan.restart_required.is_empty(), "{plan:?}");
        assert!(plan.rejected.is_empty(), "{plan:?}");
        assert!(!plan.is_empty());
        assert_eq!(plan, ReloadPlan::between(&old.config, &new.config));
    }

    #[test]
    fn a_changed_subscription_reserve_is_reloadable() {
        let old = Config::resolve(&env_map(&[]), None).expect("old");
        let new = Config::resolve(
            &env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", "50")]),
            None,
        )
        .expect("new");
        assert_eq!(new.config.subscription_reserve_percent, 50);
        let plan = ReloadPlan::between(&old.config, &new.config);
        assert_eq!(plan.changed.len(), 1, "{plan:?}");
        assert_eq!(plan.changed[0].field, "subscription_reserve_percent");
        assert_eq!(plan.changed[0].to, "50");
        assert_eq!(
            old.config
                .reloaded(&new.config, &plan)
                .subscription_reserve_percent,
            50
        );
    }

    #[test]
    fn subscription_reserve_rejects_an_out_of_range_percentage() {
        for value in ["101", "-1", "ninety"] {
            let env = env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", value)]);
            let error = Config::resolve(&env, None).expect_err("invalid reserve");
            assert!(
                error.contains("SUBSCRIPTION_RESERVE_PERCENT")
                    || error.contains("subscription_reserve_percent"),
                "{value}: {error}"
            );
        }
        let env = env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", "0")]);
        assert_eq!(
            Config::resolve(&env, None)
                .expect("0 disables")
                .config
                .subscription_reserve_percent,
            0
        );
    }

    #[test]
    fn host_port_and_data_dir_require_a_restart_and_never_change_live() {
        let old = Config::resolve(&env_map(&[]), None).expect("old");
        let new = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_PORT", "20999"),
                ("RROUTER_DATA_DIR", "/srv/rrouter"),
            ]),
            None,
        )
        .expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);

        let fields: Vec<&str> = plan
            .restart_required
            .iter()
            .map(|entry| entry.field)
            .collect();
        assert_eq!(fields, vec!["host", "port", "data_dir"], "{plan:?}");
        assert!(
            plan.changed.is_empty(),
            "startup-only settings must never be applied by a reload: {plan:?}"
        );
        assert_eq!(old.config.port, DEFAULT_PORT);
        assert_eq!(old.config.host.to_string(), DEFAULT_HOST);
        assert_eq!(old.config.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
    }

    #[test]
    fn an_invalid_reload_file_returns_an_error_and_leaves_the_old_config_alone() {
        let old = Config::resolve(&env_map(&[]), None).expect("old");
        let before = old.config.clone();
        let path = temp_file("reload-invalid", "{\"cache\":\"memcached\"}");

        let error = Config::load_reloadable(&path, &env_map(&[])).expect_err("invalid file");
        std::fs::remove_file(&path).ok();

        assert!(error.contains("cache"), "{error}");
        assert!(error.contains("off, sqlite, redis"), "{error}");
        assert_eq!(old.config.cache, before.cache);
        assert_eq!(old.config.port, before.port);
        assert!(ReloadPlan::between(&before, &old.config).is_empty());
    }

    #[test]
    fn postgres_backend_requires_master_key_and_database_url() {
        let err = Config::resolve(&env_map(&[("RROUTER_STORE_BACKEND", "postgres")]), None)
            .expect_err("postgres without url or master key must fail");
        assert!(err.contains("RROUTER_DATABASE_URL"), "{err}");
        assert!(err.contains("RROUTER_MASTER_KEY"), "{err}");

        let err = Config::resolve(
            &env_map(&[
                ("RROUTER_STORE_BACKEND", "postgres"),
                (
                    "RROUTER_DATABASE_URL",
                    "postgres://user:pass@localhost/rrouter",
                ),
            ]),
            None,
        )
        .expect_err("postgres without master key must fail");
        assert!(err.contains("RROUTER_MASTER_KEY"), "{err}");

        let ok = Config::resolve(
            &env_map(&[
                ("RROUTER_STORE_BACKEND", "postgres"),
                (
                    "RROUTER_DATABASE_URL",
                    "postgres://user:pass@localhost/rrouter",
                ),
                (
                    "RROUTER_MASTER_KEY",
                    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                ),
            ]),
            None,
        )
        .expect("postgres with url and master key succeeds");
        assert_eq!(
            ok.ha.store_backend,
            rrouter_store::StoreBackendKind::Postgres
        );
        assert_eq!(ok.ha.redis_failure_policy, RedisFailurePolicy::FailOpen);
    }

    #[test]
    fn redis_cache_requires_redis_url_and_parses_failure_policy() {
        let err = Config::resolve(&env_map(&[("RROUTER_CACHE", "redis")]), None)
            .expect_err("redis cache without url must fail");
        assert!(err.contains("RROUTER_REDIS_URL"), "{err}");

        let ok = Config::resolve(
            &env_map(&[
                ("RROUTER_CACHE", "redis"),
                ("RROUTER_REDIS_URL", "redis://127.0.0.1:6379/0"),
                ("RROUTER_REDIS_FAILURE_POLICY", "fail_closed"),
            ]),
            None,
        )
        .expect("redis cache with url succeeds");
        assert_eq!(ok.config.cache, CacheMode::Redis);
        assert_eq!(ok.ha.redis_failure_policy, RedisFailurePolicy::FailClosed);
    }

    #[test]
    fn an_identical_file_produces_an_empty_plan() {
        let path = temp_file(
            "reload-same",
            r#"{"cache":"sqlite","cache_ttl_secs":60,"strategy":"weighted"}"#,
        );
        let env = env_map(&[]);
        let first = Config::load_reloadable(&path, &env).expect("first");
        let second = Config::load_reloadable(&path, &env).expect("second");
        std::fs::remove_file(&path).ok();

        let plan = second.plan_against(&first.config);
        assert!(plan.is_empty(), "{plan:?}");
        assert_eq!(plan.changed_fields().count(), 0);
    }

    #[test]
    fn a_reload_reads_the_named_file_and_still_lets_the_environment_win() {
        let path = temp_file(
            "reload-env",
            r#"{"cache":"sqlite","log_filter":"rrouter=debug"}"#,
        );
        let env = env_map(&[
            ("RROUTER_CACHE", "off"),
            ("RROUTER_CONFIG", "/nonexistent/ignored.json"),
        ]);

        let loaded = Config::load_reloadable(&path, &env).expect("reload");
        std::fs::remove_file(&path).ok();

        assert_eq!(loaded.config.cache, CacheMode::Off, "environment wins");
        assert_eq!(
            loaded.config.log_filter, "rrouter=debug",
            "the file applies where the environment is silent"
        );
        assert_eq!(loaded.sources.origin("cache"), Some(Origin::Env));
        assert_eq!(loaded.sources.origin("log_filter"), Some(Origin::File));
    }

    #[test]
    fn a_secret_change_is_reported_without_its_value() {
        let old = Config::resolve(
            &env_map(&[("RROUTER_ADMIN_TOKEN", "old-secret-token")]),
            None,
        )
        .expect("old");
        let new = Config::resolve(
            &env_map(&[("RROUTER_ADMIN_TOKEN", "new-secret-token")]),
            None,
        )
        .expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);
        let rendered = serde_json::to_string(&plan).expect("serialize");

        assert!(!rendered.contains("old-secret-token"), "{rendered}");
        assert!(!rendered.contains("new-secret-token"), "{rendered}");
        assert_eq!(plan.changed.len(), 1, "{plan:?}");
        assert_eq!(plan.changed[0].field, "admin_token");
        assert_eq!(plan.changed[0].from, "set");
        assert_eq!(plan.changed[0].to, "rotated");
    }

    #[test]
    fn master_key_rotation_requires_a_restart_and_prints_no_key() {
        let old_key = "aa".repeat(32);
        let new_key = "bb".repeat(32);
        let old =
            Config::resolve(&env_map(&[("RROUTER_MASTER_KEY", &old_key)]), None).expect("old");
        let new =
            Config::resolve(&env_map(&[("RROUTER_MASTER_KEY", &new_key)]), None).expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);
        let rendered = serde_json::to_string(&plan).expect("serialize");

        assert!(plan.changed.is_empty(), "{plan:?}");
        assert_eq!(plan.restart_required.len(), 1, "{plan:?}");
        assert_eq!(plan.restart_required[0].field, "master_key");
        assert!(!rendered.contains(&old_key), "{rendered}");
        assert!(!rendered.contains(&new_key), "{rendered}");
    }

    #[test]
    fn a_reload_cannot_silently_make_the_admin_api_unreachable() {
        let old = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
            ]),
            None,
        )
        .expect("old");
        let new = Config::resolve(&env_map(&[("RROUTER_HOST", "0.0.0.0")]), None).expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);

        assert_eq!(plan.rejected.len(), 1, "{plan:?}");
        assert_eq!(plan.rejected[0].field, "allow_remote_admin");
        assert!(
            !plan
                .changed_fields()
                .any(|field| field == "allow_remote_admin"),
            "a rejected field must not also be applied: {plan:?}"
        );
    }

    #[test]
    fn a_reload_cannot_enable_remote_admin_without_a_token() {
        let old = Config::resolve(&env_map(&[("RROUTER_HOST", "0.0.0.0")]), None).expect("old");
        let new = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
            ]),
            None,
        )
        .expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);

        assert_eq!(plan.rejected.len(), 1, "{plan:?}");
        assert_eq!(plan.rejected[0].field, "allow_remote_admin");
        assert!(
            !plan
                .changed_fields()
                .any(|field| field == "allow_remote_admin"),
            "a rejected field must not also be applied: {plan:?}"
        );
    }

    #[test]
    fn a_reload_cannot_drop_the_token_of_a_remote_admin_deployment() {
        let old = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
                ("RROUTER_ADMIN_TOKEN", "live-token-0123456789"),
            ]),
            None,
        )
        .expect("old");
        let new = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
            ]),
            None,
        )
        .expect("new");

        let plan = ReloadPlan::between(&old.config, &new.config);

        assert_eq!(plan.rejected.len(), 1, "{plan:?}");
        assert_eq!(plan.rejected[0].field, "admin_token");
        assert!(
            !plan.changed_fields().any(|field| field == "admin_token"),
            "the live credential must stay: {plan:?}"
        );
    }

    fn candidate_from(live: &Config) -> Config {
        live.clone()
    }

    #[test]
    fn a_reload_swaps_only_reloadable_fields() {
        let mut old = base();
        old.data_dir = PathBuf::from("/live");
        old.master_key = Some("ab".repeat(32));
        let snapshot = ConfigSnapshot::new(old.clone());
        let held = snapshot.load();

        let mut candidate = candidate_from(&old);
        candidate.strategy = Strategy::Weighted;
        candidate.cache = CacheMode::Sqlite;
        candidate.cache_ttl_secs = 60;
        candidate.cache_max_entries = 5;
        candidate.max_concurrency = 4;
        candidate.request_timeout_secs = 120;
        candidate.log_filter = "rrouter=debug".into();
        candidate.log_format = LogFormat::Json;
        candidate.access_log = false;
        candidate.usage_retention_days = 7;
        candidate.cors_origins = vec!["https://console.example".into()];
        candidate.require_api_key = true;
        candidate.allow_remote_admin = true;
        candidate.admin_token = Some("new-admin-token".into());
        candidate.host = "0.0.0.0".parse().expect("ip");
        candidate.port = 20_999;
        candidate.data_dir = PathBuf::from("/other");
        candidate.static_dir = Some(PathBuf::from("/ext"));
        candidate.max_attempts = 8;
        candidate.retry_attempts = 3;
        candidate.retry_base_ms = 50;
        candidate.retry_max_ms = 900;
        candidate.connect_timeout_secs = 5;
        candidate.master_key = Some("cd".repeat(32));

        let outcome = snapshot.apply(&candidate);
        assert!(outcome.applied, "{:?}", outcome.plan);
        let live = snapshot.load();

        assert_eq!(live.strategy, Strategy::Weighted);
        assert_eq!(live.cache, CacheMode::Sqlite);
        assert_eq!(live.cache_ttl_secs, 60);
        assert_eq!(live.cache_max_entries, 5);
        assert_eq!(live.max_concurrency, 4);
        assert_eq!(live.request_timeout_secs, 120);
        assert_eq!(live.log_filter, "rrouter=debug");
        assert_eq!(live.log_format, LogFormat::Json);
        assert!(!live.access_log);
        assert_eq!(live.usage_retention_days, 7);
        assert_eq!(
            live.cors_origins,
            vec!["https://console.example".to_string()]
        );
        assert!(live.require_api_key);
        assert!(live.allow_remote_admin);
        assert_eq!(live.admin_token.as_deref(), Some("new-admin-token"));

        assert_eq!(live.host, old.host);
        assert_eq!(live.port, old.port);
        assert_eq!(live.data_dir, PathBuf::from("/live"));
        assert_eq!(live.static_dir, None);
        assert_eq!(live.max_attempts, 4);
        assert_eq!(live.retry_attempts, 1);
        assert_eq!(live.connect_timeout_secs, 15);
        assert_eq!(live.master_key, old.master_key);

        assert_eq!(held.strategy, Strategy::Priority);
        assert_eq!(held.port, old.port);

        let restart: Vec<&str> = outcome
            .plan
            .restart_required
            .iter()
            .map(|entry| entry.field)
            .collect();
        for field in [
            "host",
            "port",
            "data_dir",
            "static_dir",
            "master_key",
            "max_attempts",
            "retry_attempts",
            "retry_base_ms",
            "retry_max_ms",
            "connect_timeout_secs",
        ] {
            assert!(restart.contains(&field), "{field} missing from {restart:?}");
        }
    }

    #[test]
    fn an_unchanged_candidate_keeps_the_same_arc_and_reports_no_change() {
        let snapshot = ConfigSnapshot::new(base());
        let before = snapshot.load();

        let outcome = snapshot.apply(&before);

        assert!(!outcome.applied);
        assert!(outcome.plan.is_empty());
        assert!(std::sync::Arc::ptr_eq(&before, &outcome.config));
        assert!(std::sync::Arc::ptr_eq(&before, &snapshot.load()));
    }

    #[test]
    fn a_rejected_field_is_reported_and_not_applied() {
        let old = Config::resolve(
            &env_map(&[
                ("RROUTER_HOST", "0.0.0.0"),
                ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
            ]),
            None,
        )
        .expect("old");
        let snapshot = ConfigSnapshot::new(old.config.clone());
        let mut candidate = candidate_from(&old.config);
        candidate.allow_remote_admin = false;

        let outcome = snapshot.apply(&candidate);

        assert!(!outcome.applied);
        assert_eq!(outcome.plan.rejected.len(), 1, "{:?}", outcome.plan);
        assert_eq!(outcome.plan.rejected[0].field, "allow_remote_admin");
        assert!(!outcome
            .plan
            .changed_fields()
            .any(|f| f == "allow_remote_admin"));
        assert!(
            snapshot.load().allow_remote_admin,
            "live value must not change"
        );
    }

    #[test]
    fn a_reload_outcome_never_carries_secret_values() {
        let mut old = base();
        old.admin_token = Some("secret-old-0123456789".into());
        let snapshot = ConfigSnapshot::new(old.clone());
        let mut candidate = candidate_from(&old);
        candidate.admin_token = Some("secret-new-abcdefghij".into());
        candidate.master_key = Some("ef".repeat(32));

        let outcome = snapshot.apply(&candidate);
        assert!(outcome.applied, "{:?}", outcome.plan);

        let rendered = format!("{:?}", outcome.plan);
        for secret in ["secret-old-0123456789", "secret-new-abcdefghij"] {
            assert!(!rendered.contains(secret), "{rendered}");
        }
        assert!(rendered.contains("rotated"), "{rendered}");
    }

    #[test]
    fn concurrent_readers_never_observe_a_mixed_snapshot() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut priority = base();
        priority.strategy = Strategy::Priority;
        priority.cache_ttl_secs = 10;
        let mut weighted = base();
        weighted.strategy = Strategy::Weighted;
        weighted.cache_ttl_secs = 20;

        let snapshot = std::sync::Arc::new(ConfigSnapshot::new(priority.clone()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let start = std::sync::Arc::new(std::sync::Barrier::new(5));
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let snapshot = std::sync::Arc::clone(&snapshot);
                let stop = std::sync::Arc::clone(&stop);
                let start = std::sync::Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    let mut observed = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let config = snapshot.load();
                        let pair = (config.strategy, config.cache_ttl_secs);
                        assert!(
                            pair == (Strategy::Priority, 10) || pair == (Strategy::Weighted, 20),
                            "a reader observed a mixed snapshot: {pair:?}"
                        );
                        observed += 1;
                    }
                    observed
                })
            })
            .collect();

        start.wait();
        for _ in 0..500 {
            snapshot.apply(&weighted);
            snapshot.apply(&priority);
        }
        stop.store(true, Ordering::Relaxed);
        let total: u64 = readers
            .into_iter()
            .map(|reader| reader.join().expect("reader"))
            .sum();
        assert!(total > 0, "readers must have observed a snapshot");
    }

    #[test]
    fn a_multi_line_key_file_is_refused() {
        let material = "deadbeef".repeat(8);
        let key = temp_file("multiline-key", &format!("{material}\n{material}\n"));
        let json = format!(r#"{{"master_key":{{"key_file":"{}"}}}}"#, key.display());
        let error = file_at("/etc/rrouter.json", &json).expect_err("multi-line key file");
        std::fs::remove_file(&key).ok();

        assert!(error.contains("single line"), "{error}");
        assert!(
            !error.contains(&material),
            "the material must never be echoed: {error}"
        );
    }

    #[test]
    fn a_key_file_may_end_with_whitespace() {
        let material = "cafe".repeat(16);
        let key = temp_file("newline-key", &format!("{material}\n\n"));
        let json = format!(r#"{{"master_key":{{"key_file":"{}"}}}}"#, key.display());
        let layer = file_at("/etc/rrouter.json", &json).expect("a trailing newline is normal");
        std::fs::remove_file(&key).ok();

        assert_eq!(layer.get("master_key"), Some(material.as_str()));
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
