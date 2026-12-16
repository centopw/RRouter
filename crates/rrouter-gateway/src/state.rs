use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::OwnedMutexGuard;

use axum::http::HeaderMap;
use rrouter_auth::Credentials;
use rrouter_core::{Dialect, Error, Result};
use rrouter_router::{model_allowed, Catalog};
use rrouter_store::{ApiKey, Guardrails, KeyKind, KeyScope, Store, Team};
use uuid::Uuid;

use crate::config::{
    config_file::EnvLookup, Config, ConfigSnapshot, ReloadOutcome, RoutingSettings,
};

const MINUTE: Duration = Duration::from_secs(60);

pub const PLAYGROUND_HEADER: &str = "x-rrouter-playground";

const FIRST_SWEEP_DELAY: Duration = Duration::from_secs(10);

const BODY_READ_CEILING_SECS: u64 = 120;

const HEADER_READ_CEILING_SECS: u64 = 30;

const EGRESS_PROBE_INTERVAL: Duration = Duration::from_secs(300);

const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

const SECS_PER_DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowUsage {
    pub limit: u64,
    pub remaining: u64,
    pub reset_in: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimits {
    pub requests: Option<WindowUsage>,
    pub tokens: Option<WindowUsage>,
    pub budget_tokens_remaining: Option<u64>,
    pub budget_micros_remaining: Option<u64>,
}

pub(crate) struct BudgetHold {
    _guards: Vec<OwnedMutexGuard<()>>,
    _redis: Vec<crate::redis_coord::RedisLockGuard>,
}

#[derive(Default)]
pub struct ProxyClients {
    clients: RwLock<HashMap<String, (Instant, reqwest::Client)>>,
}

const PROXY_CLIENTS_MAX: usize = 64;

const RTK_WATERMARKS_MAX: usize = 4_096;

const RTK_WATERMARK_TTL: Duration = Duration::from_secs(3600);

const RTK_MAX_SEGMENTS: usize = 64;

#[derive(Debug, Clone)]
struct RtkWatermarkEntry {
    prefix_len: usize,
    prefix_digest: [u8; 32],
    segments: Vec<rrouter_rtk::PolicySegment>,
    last_seen: Instant,
}

#[derive(Debug)]
pub struct RtkWatermarks {
    entries: RwLock<HashMap<u64, RtkWatermarkEntry>>,
    max_entries: usize,
    ttl: Duration,
}

impl Default for RtkWatermarks {
    fn default() -> Self {
        Self::with_limits(RTK_WATERMARKS_MAX, RTK_WATERMARK_TTL)
    }
}

impl RtkWatermarks {
    pub fn with_limits(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            max_entries: max_entries.max(1),
            ttl,
        }
    }

    pub fn resolve_and_update(
        &self,
        affinity: u64,
        body: &serde_json::Value,
        current: rrouter_rtk::Policy,
    ) -> (Vec<rrouter_rtk::PolicySegment>, rrouter_rtk::Policy) {
        self.resolve_and_update_at(affinity, body, current, Instant::now())
    }

    fn resolve_and_update_at(
        &self,
        affinity: u64,
        body: &serde_json::Value,
        current: rrouter_rtk::Policy,
        now: Instant,
    ) -> (Vec<rrouter_rtk::PolicySegment>, rrouter_rtk::Policy) {
        let raw_len = rrouter_rtk::history_len(body);
        if raw_len == 0 {
            return (Vec::new(), current);
        }
        let full_digest = rrouter_rtk::prefix_digest(body, raw_len);
        let mut entries = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());

        if let Some(entry) = entries.get_mut(&affinity) {
            let alive = now.saturating_duration_since(entry.last_seen) < self.ttl;
            if alive {
                if raw_len > entry.prefix_len
                    && rrouter_rtk::prefix_digest(body, entry.prefix_len) == entry.prefix_digest
                {
                    let prefix_segments = entry.segments.clone();
                    let extend_same = entry
                        .segments
                        .last()
                        .is_some_and(|seg| seg.policy == current);
                    if extend_same {
                        if let Some(last) = entry.segments.last_mut() {
                            last.end = raw_len;
                        }
                    } else if entry.segments.len() < RTK_MAX_SEGMENTS {
                        entry.segments.push(rrouter_rtk::PolicySegment {
                            end: raw_len,
                            policy: current,
                        });
                    } else {
                        entry.segments = vec![rrouter_rtk::PolicySegment {
                            end: raw_len,
                            policy: current,
                        }];
                        entry.prefix_len = raw_len;
                        entry.prefix_digest = full_digest;
                        entry.last_seen = now;
                        return (Vec::new(), current);
                    }
                    entry.prefix_len = raw_len;
                    entry.prefix_digest = full_digest;
                    entry.last_seen = now;
                    return (prefix_segments, current);
                }
                if raw_len == entry.prefix_len && full_digest == entry.prefix_digest {
                    let last_policy = entry.segments.last().map_or(current, |seg| seg.policy);
                    if current == last_policy {
                        entry.last_seen = now;
                        return (entry.segments.clone(), current);
                    }
                }
            }
        }

        if !entries.contains_key(&affinity) && entries.len() >= self.max_entries {
            entries.retain(|_, e| now.saturating_duration_since(e.last_seen) < self.ttl);
            if entries.len() >= self.max_entries {
                let oldest = entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_seen)
                    .map(|(k, _)| *k);
                if let Some(oldest) = oldest {
                    entries.remove(&oldest);
                }
            }
        }

        entries.insert(
            affinity,
            RtkWatermarkEntry {
                prefix_len: raw_len,
                prefix_digest: full_digest,
                segments: vec![rrouter_rtk::PolicySegment {
                    end: raw_len,
                    policy: current,
                }],
                last_seen: now,
            },
        );
        (Vec::new(), current)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}

impl ProxyClients {
    fn get(&self, url: &str) -> Option<reqwest::Client> {
        let clients = self
            .clients
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        clients.get(url).map(|(_, client)| client.clone())
    }

    fn insert(&self, url: &str, client: reqwest::Client) {
        let mut clients = self
            .clients
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if clients.len() >= PROXY_CLIENTS_MAX && !clients.contains_key(url) {
            let oldest = clients
                .iter()
                .min_by_key(|(_, (added, _))| *added)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                clients.remove(&oldest);
            }
        }
        clients.insert(url.to_string(), (Instant::now(), client));
    }
}

pub struct AppState {
    pub store: Arc<Store>,
    pub catalog: Arc<Catalog>,
    pub refresher: Arc<rrouter_auth::Refresher>,
    pub planner: Arc<rrouter_router::Planner>,
    pub dispatcher: Arc<rrouter_router::Dispatcher>,
    pub http: reqwest::Client,
    pub proxy_clients: ProxyClients,
    pub rtk_watermarks: RtkWatermarks,
    pub config: ConfigSnapshot,
    pub started: Instant,
    pub oauth: rrouter_auth::OAuthFlows,
    pub counters: KeyCounters,
    pub envelope_drops: EnvelopeDrops,
    pub providers: RwLock<crate::provider_catalog::ProviderCatalog>,
    pub concurrency: RwLock<Option<Arc<tokio::sync::Semaphore>>>,
    pub auth: crate::auth::Auth,
}

pub struct SlotGuard {
    _local: Option<tokio::sync::OwnedSemaphorePermit>,
    _redis: Option<crate::redis_coord::RedisSlotGuard>,
}

pub enum Slot {
    Granted(Option<tokio::sync::OwnedSemaphorePermit>),
    Full,
}

pub fn dispatcher(config: &Config) -> rrouter_router::Dispatcher {
    dispatcher_with(config, &RoutingSettings::default())
}

pub fn dispatcher_with(config: &Config, routing: &RoutingSettings) -> rrouter_router::Dispatcher {
    rrouter_router::Dispatcher::new(rrouter_router::Breaker::with_health(routing.health))
        .with_max_attempts(config.max_attempts)
        .with_hedge((config.hedge_ms > 0).then(|| Duration::from_millis(config.hedge_ms)))
        .with_retry_policy(rrouter_router::dispatch::RetryPolicy {
            attempts: config.retry_attempts,
            base: Duration::from_millis(config.retry_base_ms),
            max: Duration::from_millis(config.retry_max_ms),
            budget: Some(Duration::from_secs(config.request_timeout_secs)),
        })
        .with_failure_policy(routing.failure_policy.clone())
}

pub fn concurrency_for(max_concurrency: usize) -> Option<Arc<tokio::sync::Semaphore>> {
    (max_concurrency > 0).then(|| {
        Arc::new(tokio::sync::Semaphore::new(
            max_concurrency.min(tokio::sync::Semaphore::MAX_PERMITS),
        ))
    })
}

#[derive(Debug, Clone, Copy)]
pub struct InternalCall;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct RetentionReport {
    pub usage: usize,
    pub compression: usize,
    pub context: usize,
    pub doctor: usize,
    pub attempts: usize,
    pub captures: usize,
    pub audit: usize,
    pub system_logs: usize,
    pub cache: usize,
    pub sessions: usize,
}

impl AppState {
    pub fn http_for(&self, creds: &Credentials) -> Result<reqwest::Client> {
        if !creds.has_proxy() {
            return Ok(self.http.clone());
        }
        let url = creds.proxy_url.as_deref().unwrap_or_default().trim();
        if let Some(client) = self.proxy_clients.get(url) {
            return Ok(client);
        }
        let connect = Duration::from_secs(self.config.load().connect_timeout_secs);
        let client = reqwest::Proxy::all(url)
            .and_then(|proxy| {
                reqwest::Client::builder()
                    .connect_timeout(connect)
                    .pool_idle_timeout(Duration::from_secs(90))
                    .proxy(proxy)
                    .build()
            })
            .map_err(|e| {
                Error::Transport(format!(
                    "account proxy {} is unusable: {}",
                    creds.proxy_masked().unwrap_or_else(|| "***".to_string()),
                    e.without_url()
                ))
            })?;
        self.proxy_clients.insert(url, client.clone());
        Ok(client)
    }

    pub fn spawn_retention(self: &Arc<Self>) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_SWEEP_DELAY).await;
            loop {
                if state.is_leader("retention", Duration::from_secs(300)).await {
                    state.retention_sweep().await;
                }
                tokio::time::sleep(SWEEP_INTERVAL).await;
            }
        });
    }

    pub fn spawn_egress_health(self: &Arc<Self>, first_delay: Duration) {
        let state = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(first_delay).await;
            loop {
                if !state.egress().is_empty() {
                    state
                        .egress()
                        .probe(&state.http, None, crate::now_unix())
                        .await;
                }
                tokio::time::sleep(EGRESS_PROBE_INTERVAL).await;
            }
        });
    }

    pub async fn retention_sweep(self: &Arc<Self>) -> RetentionReport {
        let now = crate::now_unix();
        let retention = match crate::settings::retention(self).await {
            Ok(retention) => retention,
            Err(e) => {
                tracing::warn!(error = %e, "retention settings unreadable; using the defaults");
                crate::settings::Retention {
                    usage_days: self.config.load().usage_retention_days,
                    attempts_days: self.config.load().usage_retention_days,
                    captures_days: self.config.load().usage_retention_days,
                    audit_days: self.config.load().usage_retention_days,
                    system_logs_days: 0,
                }
            }
        };
        let cutoff = |days: usize| {
            let days = i64::try_from(days).unwrap_or(i64::MAX);
            now.saturating_sub(days.saturating_mul(SECS_PER_DAY))
        };
        let mut report = RetentionReport::default();
        if retention.usage_days > 0 {
            let usage_cutoff = cutoff(retention.usage_days);
            report.usage = match self.store.prune_usage(usage_cutoff).await {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "usage retention delete failed");
                    0
                }
            };
            report.compression = match self.store.prune_compression(usage_cutoff).await {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "compression retention delete failed");
                    0
                }
            };
            report.context = match self.store.prune_context(usage_cutoff).await {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "context retention delete failed");
                    0
                }
            };
            report.doctor = match self.store.prune_doctor(usage_cutoff).await {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "doctor retention delete failed");
                    0
                }
            };
        }
        if retention.attempts_days > 0 {
            report.attempts = match self
                .store
                .prune_attempts(cutoff(retention.attempts_days))
                .await
            {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "attempt retention delete failed");
                    0
                }
            };
        }
        if retention.captures_days > 0 {
            report.captures = match self
                .store
                .prune_captures(cutoff(retention.captures_days))
                .await
            {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "capture retention delete failed");
                    0
                }
            };
        }
        if retention.audit_days > 0 {
            report.audit = match self.store.prune_audit(cutoff(retention.audit_days)).await {
                Ok(deleted) => deleted,
                Err(e) => {
                    tracing::warn!(error = %e, "audit retention delete failed");
                    0
                }
            };
        }
        if retention.system_logs_days > 0 {
            let cutoff_ms = cutoff(retention.system_logs_days).saturating_mul(1000);
            report.system_logs = crate::syslog::prune_older_than(cutoff_ms);
        }
        report.cache = match self.store.prune_expired_cache(now).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "expired cache delete failed");
                0
            }
        };
        report.sessions = match self.store.prune_sessions(now).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "expired session delete failed");
                0
            }
        };
        if let Err(e) = self.store.optimize().await {
            tracing::warn!(error = %e, "pragma optimize failed");
        }
        tracing::info!(
            usage = report.usage,
            compression = report.compression,
            context = report.context,
            doctor = report.doctor,
            attempts = report.attempts,
            captures = report.captures,
            audit = report.audit,
            system_logs = report.system_logs,
            cache = report.cache,
            sessions = report.sessions,
            "retention sweep"
        );
        report
    }

    pub fn egress(&self) -> &crate::egress::EgressPool {
        self.config.egress()
    }

    pub fn request_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.config.load().request_timeout_secs)
    }

    pub fn routing(&self) -> Arc<RoutingSettings> {
        self.config.routing()
    }

    pub fn failure_policy(&self) -> &rrouter_router::FailurePolicy {
        self.dispatcher.failure_policy()
    }

    pub fn breaker(&self) -> &rrouter_router::Breaker {
        self.dispatcher.breaker()
    }

    pub fn health(&self) -> &rrouter_router::health::Health {
        self.dispatcher.breaker().health()
    }

    pub fn health_config(&self) -> rrouter_router::health::HealthConfig {
        self.dispatcher.breaker().config()
    }

    pub fn cache_breakpoints(&self) -> bool {
        self.config.routing().cache_breakpoints
    }

    pub fn cache_breakpoint_ttl(&self) -> rrouter_translate::cache::CacheTtl {
        self.config.routing().cache_breakpoint_ttl
    }

    pub fn health_probe_interval(&self) -> Option<std::time::Duration> {
        let secs = self.config.routing().health_probe_interval_secs;
        (secs > 0).then(|| std::time::Duration::from_secs(secs))
    }

    pub fn max_request_bytes(&self) -> usize {
        crate::proxy::max_body_bytes()
    }

    pub fn body_read_timeout(&self) -> Option<std::time::Duration> {
        let secs = self.config.load().request_timeout_secs;
        (secs > 0).then(|| std::time::Duration::from_secs(secs.min(BODY_READ_CEILING_SECS)))
    }

    pub fn header_read_timeout(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(
            self.config
                .load()
                .request_timeout_secs
                .min(HEADER_READ_CEILING_SECS),
        ))
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    pub fn redis(&self) -> Option<&Arc<crate::redis_coord::RedisCoord>> {
        self.counters.redis()
    }

    pub async fn is_leader(&self, name: &str, ttl: Duration) -> bool {
        match self.redis() {
            Some(redis) => redis.try_acquire_or_renew_lease(name, ttl).await,
            None => true,
        }
    }

    pub fn try_slot(&self) -> Slot {
        let concurrency = self
            .concurrency
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(semaphore) = concurrency else {
            return Slot::Granted(None);
        };
        match semaphore.try_acquire_owned() {
            Ok(permit) => Slot::Granted(Some(permit)),
            Err(_) => Slot::Full,
        }
    }

    pub async fn acquire_slot(&self) -> Result<Option<SlotGuard>> {
        let max_concurrency = self.config.load().max_concurrency;
        let local = match self.try_slot() {
            Slot::Granted(permit) => permit,
            Slot::Full => return Ok(None),
        };
        let redis_guard = if let Some(redis) = self.redis() {
            let lease_secs = self.config.load().request_timeout_secs.clamp(30, 900);
            match redis
                .try_acquire_slot(max_concurrency, Duration::from_secs(lease_secs))
                .await?
            {
                Some(guard) => guard,
                None => return Ok(None),
            }
        } else {
            None
        };
        Ok(Some(SlotGuard {
            _local: local,
            _redis: redis_guard,
        }))
    }

    pub fn reload_from_file(&self, path: &Path) -> Result<ReloadOutcome, String> {
        let loaded = Config::load_reloadable_env(path)?;
        Ok(self.apply_reload_with(&loaded.config, &loaded.routing))
    }

    pub fn reload_from(&self, path: &Path, env: EnvLookup<'_>) -> Result<ReloadOutcome, String> {
        let loaded = Config::load_reloadable(path, env)?;
        Ok(self.apply_reload_with(&loaded.config, &loaded.routing))
    }

    pub fn apply_reload(&self, candidate: &Config) -> ReloadOutcome {
        let routing = self.config.routing();
        self.apply_reload_with(candidate, &routing)
    }

    pub fn apply_reload_with(
        &self,
        candidate: &Config,
        routing: &RoutingSettings,
    ) -> ReloadOutcome {
        let outcome = self.config.apply_routing(candidate, routing);
        if outcome.applied {
            crate::probe::nudge_liveness_probe();
            self.sync_subsystems(&outcome.config);
            self.sync_lease_config(routing);
            tracing::info!(
                changed = ?outcome.plan.changed_fields().collect::<Vec<_>>(),
                restart_required = ?outcome
                    .plan
                    .restart_required
                    .iter()
                    .map(|entry| entry.field)
                    .collect::<Vec<_>>(),
                rejected = ?outcome
                    .plan
                    .rejected
                    .iter()
                    .map(|entry| entry.field)
                    .collect::<Vec<_>>(),
                "configuration reloaded"
            );
        } else if outcome.plan.is_empty() {
            tracing::debug!("configuration unchanged; reload was a no-op");
        } else {
            tracing::warn!(
                restart_required = ?outcome
                    .plan
                    .restart_required
                    .iter()
                    .map(|entry| entry.field)
                    .collect::<Vec<_>>(),
                rejected = ?outcome
                    .plan
                    .rejected
                    .iter()
                    .map(|entry| entry.field)
                    .collect::<Vec<_>>(),
                "configuration reload not applied; restart required or field rejected"
            );
        }
        outcome
    }

    pub fn sync_lease_config(&self, routing: &RoutingSettings) {
        self.planner.set_lease_config(routing.lease_config());
    }

    fn sync_subsystems(&self, config: &Config) {
        let next = concurrency_for(config.max_concurrency);
        *self
            .concurrency
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        self.dispatcher
            .set_retry_budget(Some(Duration::from_secs(config.request_timeout_secs)));
    }

    pub async fn drain_usage(&self, bound: Duration) -> bool {
        matches!(
            tokio::time::timeout(bound, self.store.drain()).await,
            Ok(Ok(()))
        )
    }

    pub async fn authenticate(&self, headers: &HeaderMap) -> Result<Caller> {
        let presented = crate::auth_header(headers);
        let key = match &presented {
            Some(token) => self.presented_key(token).await?,
            None => None,
        };
        let Some(key) = key else {
            if !self.config.load().require_api_key {
                return Ok(Caller::Anonymous);
            }
            return Err(Error::Unauthorized(
                if presented.is_some() {
                    "invalid API key"
                } else {
                    "missing API key"
                }
                .to_string(),
            ));
        };
        if !key.is_active {
            return Err(Error::Forbidden {
                code: "api_key_inactive",
                message: format!("api key {} is disabled", key.id),
            });
        }
        if let Some(expires_at) = key.expires_at {
            if crate::now_unix() >= expires_at {
                return Err(Error::Forbidden {
                    code: "api_key_expired",
                    message: format!("api key {} expired at {expires_at}", key.id),
                });
            }
        }
        if key.scope == KeyScope::Admin {
            return Err(Error::Forbidden {
                code: "key_scope",
                message: "admin keys cannot call /v1".to_string(),
            });
        }
        if key.kind == KeyKind::Playground && !self.is_playground_request(headers).await {
            return Err(Error::Forbidden {
                code: "key_scope",
                message: "the playground key is accepted only from the dashboard playground"
                    .to_string(),
            });
        }
        if key.kind == KeyKind::Doctor && !self.is_doctor_request(headers) {
            return Err(Error::Forbidden {
                code: "key_scope",
                message: "the doctor key is accepted only from the context doctor".to_string(),
            });
        }
        self.touch_key_last_used(&key);
        Ok(Caller::Key(key))
    }

    async fn presented_key(&self, presented: &str) -> Result<Option<ApiKey>> {
        let hash = crate::auth_cache::api_key_hash(presented);
        if let Some(cached) = self.auth.cache.get_key(&hash) {
            return Ok(cached.as_deref().cloned());
        }
        let generation = self.auth.cache.generation();
        let key = self.store.verify_api_key(presented).await?;
        self.auth
            .cache
            .put_key(&hash, generation, key.clone().map(Arc::new));
        Ok(key)
    }

    fn touch_key_last_used(&self, key: &ApiKey) {
        if !self.auth.cache.note_last_used(&key.key_hash) {
            return;
        }
        let store = Arc::clone(&self.store);
        let now = crate::now_unix();
        let id = key.id;
        tokio::spawn(async move {
            if let Err(e) = store.touch_api_key_last_used(id, now).await {
                tracing::warn!(error = %e, "api key last-used stamp failed");
            }
        });
    }

    async fn key_team(&self, key: &ApiKey) -> Result<Option<Arc<Team>>> {
        if key.team_id.is_none() {
            return Ok(None);
        }
        if let Some(cached) = self.auth.cache.get_team(key.id) {
            return Ok(cached);
        }
        let team = self.store.key_team_row(key.id).await?.map(Arc::new);
        self.auth.cache.put_team(key.id, team.clone());
        Ok(team)
    }

    async fn key_model_target(&self, key_id: Uuid, from: &str) -> Result<Option<String>> {
        if let Some(models) = self.auth.cache.get_models(key_id) {
            return Ok(models.iter().find(|m| m.from == from).map(|m| m.to.clone()));
        }
        let models = Arc::new(self.store.key_models(key_id).await?);
        let target = models.iter().find(|m| m.from == from).map(|m| m.to.clone());
        self.auth.cache.put_models(key_id, models);
        Ok(target)
    }

    fn is_doctor_request(&self, headers: &HeaderMap) -> bool {
        headers
            .get(crate::headers::TAG_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == "doctor")
    }

    async fn is_playground_request(&self, headers: &HeaderMap) -> bool {
        let marked = headers
            .get(PLAYGROUND_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == "1");
        marked
            && (self.admin_token_presented(headers)
                || crate::routes::auth::current_user(self, headers)
                    .await
                    .is_some_and(|user| user.is_admin()))
    }

    fn admin_token_presented(&self, headers: &HeaderMap) -> bool {
        let config = self.config.load();
        let Some(expected) = config.admin_token.as_deref() else {
            return false;
        };
        headers
            .get("x-admin-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|presented| crate::constant_time_eq(presented.trim(), expected))
    }

    pub async fn live_api_key(&self, presented: &str) -> Result<Option<ApiKey>> {
        let Some(key) = self.store.verify_api_key(presented).await? else {
            return Ok(None);
        };
        Ok(key.is_live(crate::now_unix()).then_some(key))
    }

    pub async fn mapped_model(&self, key: Option<Uuid>, model: &str) -> Result<String> {
        let mapped = match key {
            Some(id) => self
                .key_model_target(id, model)
                .await?
                .unwrap_or_else(|| model.to_string()),
            None => model.to_string(),
        };
        self.normalize_group_ref(&mapped).await
    }

    pub async fn default_preset(&self) -> Result<Arc<Option<rrouter_store::ModelPreset>>> {
        if let Some(cached) = self.auth.cache.get_preset() {
            return Ok(cached);
        }
        let generation = self.auth.cache.generation();
        let preset = Arc::new(self.store.default_model_preset().await?);
        self.auth.cache.put_preset(generation, Arc::clone(&preset));
        Ok(preset)
    }

    async fn normalize_group_ref(&self, model: &str) -> Result<String> {
        if model == "free"
            || model.starts_with("free:")
            || model.starts_with("free/")
            || model.starts_with("combo:")
        {
            return Ok(model.to_string());
        }
        let Some((head, rest)) = model.split_once('/') else {
            return Ok(model.to_string());
        };
        if rest.is_empty() || self.provider_by_ref(head).is_some() {
            return Ok(model.to_string());
        }
        let Some((segment, id)) = rest.split_once('/') else {
            return Ok(model.to_string());
        };
        if id.is_empty() {
            return Ok(model.to_string());
        }
        let Some(provider) = self.provider_by_ref(segment) else {
            return Ok(model.to_string());
        };
        let preset = self.default_preset().await?;
        let Some(preset) = preset.as_ref() else {
            return Ok(model.to_string());
        };
        let Some((group, matched_by_name)) = preset.layout.resolve_group_prefix(head) else {
            return Ok(model.to_string());
        };
        let slug = group.effective_slug().unwrap_or(&group.name);
        if matched_by_name {
            log_legacy_group_prefix_once(head, slug);
        }
        let code = self.provider_code(&provider);
        Ok(format!("{slug}/{code}/{id}"))
    }

    pub(crate) async fn budget_hold(&self, caller: &Caller) -> Result<Option<Arc<BudgetHold>>> {
        let Caller::Key(key) = caller else {
            return Ok(None);
        };
        let mut ids = Vec::new();
        if key.budget_tokens > 0 || key.budget_micros > 0 {
            ids.push(key.id);
        }
        if let Some(team) = self.key_team(key).await? {
            if team.budget_tokens > 0 || team.budget_micros > 0 {
                ids.push(team.id);
            }
        }
        if ids.is_empty() {
            return Ok(None);
        }
        ids.sort_unstable();
        ids.dedup();
        let mut guards = Vec::with_capacity(ids.len());
        let mut redis_guards = Vec::new();
        for id in ids {
            guards.push(self.counters.budget_lock(id).lock_owned().await);
            if let Some(redis) = self.redis() {
                if let Some(guard) = redis
                    .acquire_lock(
                        "budget",
                        id,
                        Duration::from_secs(60),
                        Duration::from_secs(15),
                    )
                    .await?
                {
                    redis_guards.push(guard);
                }
            }
        }
        Ok(Some(Arc::new(BudgetHold {
            _guards: guards,
            _redis: redis_guards,
        })))
    }

    pub(crate) async fn budget_pressure(&self, caller_key: Option<Uuid>) -> Result<Option<u8>> {
        let Some(key_id) = caller_key else {
            return Ok(None);
        };
        let Some(key) = self.store.get_api_key(key_id).await? else {
            return Ok(None);
        };
        let since = rrouter_store::window_start(key.budget_window, crate::now_unix());
        let mut worst: Option<u8> = None;
        let mut consider = |used: u64, limit: u64| {
            if limit == 0 {
                return;
            }
            let percent = (used.saturating_mul(100) / limit).min(100) as u8;
            worst = Some(worst.map_or(percent, |seen| seen.max(percent)));
        };
        if key.budget_tokens > 0 {
            consider(
                self.store.api_key_spend(key_id, since).await?,
                key.budget_tokens,
            );
        }
        if key.budget_micros > 0 {
            consider(
                self.store.api_key_cost_spend(key_id, since).await?,
                key.budget_micros,
            );
        }
        if let Some(team) = self.store.key_team_row(key_id).await? {
            let spend = self.store.team_spend(team.id, since).await?;
            if team.budget_tokens > 0 {
                consider(spend.tokens, team.budget_tokens);
            }
            if team.budget_micros > 0 {
                consider(spend.cost_micros, team.budget_micros);
            }
        }
        Ok(worst)
    }

    pub async fn admit_key(&self, caller: &Caller) -> Result<Option<RateLimits>> {
        let Caller::Key(key) = caller else {
            return Ok(None);
        };
        let since = rrouter_store::window_start(key.budget_window, crate::now_unix());
        let mut budget_tokens_remaining = None;
        if key.budget_tokens > 0 {
            let spent = self.store.api_key_spend(key.id, since).await?;
            if spent >= key.budget_tokens {
                return Err(Error::Limited {
                    code: "budget_exhausted",
                    message: format!(
                        "api key {} has spent {spent} of its {} token budget",
                        key.id, key.budget_tokens
                    ),
                    retry_after_secs: 3600,
                });
            }
            budget_tokens_remaining = Some(key.budget_tokens - spent);
        }
        let mut budget_micros_remaining = None;
        if key.budget_micros > 0 {
            let spent = self.store.api_key_cost_spend(key.id, since).await?;
            if spent >= key.budget_micros {
                return Err(Error::Limited {
                    code: "budget_exhausted",
                    message: {
                        let money = |micros: u64| {
                            let usd = micros_to_usd(micros);
                            if usd < 0.01 {
                                format!("{usd:.6}")
                            } else {
                                format!("{usd:.4}")
                            }
                        };
                        format!(
                            "api key {} has spent ${} of its ${} budget",
                            key.id,
                            money(spent),
                            money(key.budget_micros)
                        )
                    },
                    retry_after_secs: 3600,
                });
            }
            budget_micros_remaining = Some(key.budget_micros - spent);
        }
        if let Some(team) = self.key_team(key).await? {
            if team.budget_tokens > 0 || team.budget_micros > 0 {
                let since = rrouter_store::window_start(team.budget_window, crate::now_unix());
                let spend = self.store.team_spend(team.id, since).await?;
                if team.budget_tokens > 0 && spend.tokens >= team.budget_tokens {
                    return Err(Error::Limited {
                        code: "team_budget_exhausted",
                        message: format!(
                            "team {} has spent {} of its {} token budget",
                            team.name, spend.tokens, team.budget_tokens
                        ),
                        retry_after_secs: 3600,
                    });
                }
                if team.budget_micros > 0 && spend.cost_micros >= team.budget_micros {
                    return Err(Error::Limited {
                        code: "team_budget_exhausted",
                        message: format!(
                            "team {} has spent ${} of its ${} budget",
                            team.name,
                            dollars(spend.cost_micros),
                            dollars(team.budget_micros)
                        ),
                        retry_after_secs: 3600,
                    });
                }
            }
        }
        if key.rpm == 0 && key.tpm == 0 {
            return Ok(Some(Self::rate_limits_from_window(
                key,
                WindowSnapshot::empty(),
                budget_tokens_remaining,
                budget_micros_remaining,
            )));
        }
        match self
            .counters
            .try_admit_snapshot_async(key.id, key.rpm, key.tpm)
            .await?
        {
            Ok(window) => Ok(Some(Self::rate_limits_from_window(
                key,
                window,
                budget_tokens_remaining,
                budget_micros_remaining,
            ))),
            Err(Cap::Rpm { limit }) => Err(Error::Limited {
                code: "rate_limited",
                message: format!(
                    "api key {} is limited to {limit} requests per minute",
                    key.id
                ),
                retry_after_secs: 1,
            }),
            Err(Cap::Tpm { limit, used }) => Err(Error::Limited {
                code: "rate_limited",
                message: format!(
                    "api key {} has used {used} of {limit} tokens per minute",
                    key.id
                ),
                retry_after_secs: 1,
            }),
        }
    }

    pub async fn admit(&self, caller: &Caller, model: &str) -> Result<Option<RateLimits>> {
        let limits = self.admit_key(caller).await?;
        self.admit_model(caller, model).await?;
        Ok(limits)
    }

    pub async fn admit_model(&self, caller: &Caller, model: &str) -> Result<()> {
        let resolved = self.resolve_alias(model).await?;
        let mut explicit_group_provider_ref: Option<String> = None;
        let mut explicit_group_checked = false;
        if let Some((head, rest)) = resolved.split_once('/') {
            if self.provider_by_ref(head).is_none() {
                let preset = self.default_preset().await?;
                if let Some(preset) = preset.as_ref() {
                    if let Some((group, matched_by_name)) = preset.layout.resolve_group_prefix(head)
                    {
                        explicit_group_checked = true;
                        let slug = group.effective_slug().unwrap_or(&group.name);
                        if matched_by_name {
                            log_legacy_group_prefix_once(head, slug);
                        }
                        if !rrouter_store::LayoutDocument::allows(
                            group,
                            caller.key_id(),
                            caller.team_id(),
                            caller.owner_user_id(),
                        ) {
                            return Err(Error::Forbidden {
                                code: "model_not_allowed",
                                message: format!(
                                    "this caller is not allowed to use model group {}",
                                    group.name
                                ),
                            });
                        }
                        if let Some((segment, id)) = rest.split_once('/') {
                            if !id.is_empty() {
                                if let Some(provider) = self.provider_by_ref(segment) {
                                    explicit_group_provider_ref = Some(format!("{provider}/{id}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        if !explicit_group_checked {
            if let Some(default_group_ref) = caller.default_group() {
                let is_free = resolved == "free"
                    || resolved.starts_with("free:")
                    || resolved.starts_with("free/");
                if !resolved.is_empty() && !is_free && !resolved.starts_with("combo:") {
                    let is_combo = self
                        .planner
                        .config(&self.store)
                        .await?
                        .combo(&self.store, &resolved)
                        .await?
                        .is_some();
                    if !is_combo {
                        let preset = self.default_preset().await?;
                        if let Some(preset) = preset.as_ref() {
                            if let Some((group, matched_by_name)) =
                                preset.layout.resolve_group_prefix(default_group_ref)
                            {
                                let slug = group.effective_slug().unwrap_or(&group.name);
                                if matched_by_name {
                                    log_legacy_group_prefix_once(default_group_ref, slug);
                                }
                                if !rrouter_store::LayoutDocument::allows(
                                    group,
                                    caller.key_id(),
                                    caller.team_id(),
                                    caller.owner_user_id(),
                                ) {
                                    return Err(Error::Forbidden {
                                        code: "model_not_allowed",
                                        message: format!(
                                            "this caller is not allowed to use model group {}",
                                            group.name
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        let Caller::Key(key) = caller else {
            return Ok(());
        };
        if let Some(allowed) = &key.allowed_models {
            let matched = model_allowed(allowed, &resolved)
                || explicit_group_provider_ref
                    .as_deref()
                    .is_some_and(|canonical| model_allowed(allowed, canonical));
            if !matched {
                return Err(Error::Forbidden {
                    code: "model_not_allowed",
                    message: format!("api key {} is not allowed to use model {model}", key.id),
                });
            }
        }
        if let Some(team) = self.key_team(key).await? {
            if let Some(allowed) = team.allowed_models.as_deref() {
                let matched = model_allowed(allowed, &resolved)
                    || explicit_group_provider_ref
                        .as_deref()
                        .is_some_and(|canonical| model_allowed(allowed, canonical));
                if !matched {
                    return Err(Error::Forbidden {
                        code: "team_model_not_allowed",
                        message: format!("team {} is not allowed to use model {model}", team.name),
                    });
                }
            }
        }
        Ok(())
    }

    pub(crate) fn refused_limits(&self, caller: &Caller) -> Option<RateLimits> {
        let Caller::Key(key) = caller else {
            return None;
        };
        if key.rpm == 0 && key.tpm == 0 {
            return None;
        }
        let window = self.counters.snapshot(key.id);
        Some(Self::rate_limits_from_window(key, window, None, None))
    }

    fn rate_limits_from_window(
        key: &ApiKey,
        window: WindowSnapshot,
        budget_tokens_remaining: Option<u64>,
        budget_micros_remaining: Option<u64>,
    ) -> RateLimits {
        let usage = |limit: u32, used: u64| {
            (limit > 0).then(|| WindowUsage {
                limit: u64::from(limit),
                remaining: u64::from(limit).saturating_sub(used),
                reset_in: window.reset_in,
            })
        };
        RateLimits {
            requests: usage(key.rpm, window.requests_used),
            tokens: usage(key.tpm, window.tokens_used),
            budget_tokens_remaining,
            budget_micros_remaining,
        }
    }

    pub fn record_tokens(&self, key: Option<Uuid>, tokens: u64) {
        if let Some(id) = key {
            self.counters.record_tokens(id, tokens);
        }
    }

    pub async fn resolve_alias(&self, model: &str) -> Result<String> {
        let config = self.planner.config(&self.store).await?;
        Ok(config
            .alias_target(model)
            .map(str::to_string)
            .unwrap_or_else(|| model.to_string()))
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Caller {
    Anonymous,
    Key(ApiKey),
}

impl Caller {
    pub fn key_id(&self) -> Option<Uuid> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => Some(key.id),
        }
    }

    pub fn tracks_tpm(&self) -> bool {
        matches!(self, Self::Key(key) if key.tpm > 0)
    }

    pub fn allowed_models(&self) -> Option<&[String]> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => key.allowed_models.as_deref(),
        }
    }

    pub fn team_id(&self) -> Option<Uuid> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => key.team_id,
        }
    }

    pub fn owner_user_id(&self) -> Option<Uuid> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => key.owner_user_id,
        }
    }

    pub fn default_group(&self) -> Option<&str> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => key.default_group.as_deref(),
        }
    }

    pub fn guardrails(&self) -> Option<&Guardrails> {
        match self {
            Self::Anonymous => None,
            Self::Key(key) => key.guardrails.as_ref(),
        }
    }

    pub fn output_guardrails(&self) -> Option<&Guardrails> {
        self.guardrails().filter(|g| g.scans_output())
    }

    fn key_id_for_refusal(&self) -> String {
        match self {
            Self::Anonymous => "-".to_string(),
            Self::Key(key) => key.id.to_string(),
        }
    }
}

pub(crate) fn log_legacy_group_prefix_once(legacy_prefix: &str, slug: &str) {
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    > = std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let key = (legacy_prefix.to_string(), slug.to_string());
    if seen.lock().is_ok_and(|mut set| set.insert(key)) {
        tracing::debug!(
            legacy_prefix = %legacy_prefix,
            group_slug = %slug,
            "resolved legacy group-name prefix to stable slug"
        );
    }
}

pub fn prompt_text(request: &rrouter_core::ChatRequest) -> String {
    let mut segments: Vec<&str> = Vec::new();
    if let Some(system) = &request.system {
        segments.push(system);
    }
    for message in &request.messages {
        for part in &message.parts {
            if let rrouter_core::Part::Text(text) = part {
                segments.push(text);
            }
        }
    }
    segments.join("\n")
}

pub fn check_prompt(caller: &Caller, prompt: &str) -> Result<()> {
    let Some(policy) = caller.guardrails() else {
        return Ok(());
    };
    if let Some(max) = policy.max_prompt_chars {
        let chars = prompt.chars().count();
        if chars > max {
            crate::metrics::guardrail_blocked(crate::metrics::Stage::Input);
            return Err(Error::Forbidden {
                code: "prompt_too_long",
                message: format!(
                    "api key {} limits prompts to {max} characters; this one has {chars}",
                    caller.key_id_for_refusal()
                ),
            });
        }
    }
    if let Some(term) = policy.hit(prompt) {
        crate::metrics::guardrail_blocked(crate::metrics::Stage::Input);
        return Err(Error::Forbidden {
            code: "guardrail_blocked",
            message: format!(
                "api key {} refused the prompt: it contains the blocked term {:?}",
                caller.key_id_for_refusal(),
                term
            ),
        });
    }
    Ok(())
}

fn micros_to_usd(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

fn dollars(micros: u64) -> String {
    let usd = micros_to_usd(micros);
    if usd < 0.01 {
        format!("{usd:.6}")
    } else {
        format!("{usd:.4}")
    }
}

const KEY_COUNTER_SHARDS: usize = 64;

pub struct KeyCounters {
    shards: [Mutex<HashMap<Uuid, Window>>; KEY_COUNTER_SHARDS],
    budget_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    redis: Option<Arc<crate::redis_coord::RedisCoord>>,
}

impl Default for KeyCounters {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashMap::new())),
            budget_locks: Mutex::new(HashMap::new()),
            redis: None,
        }
    }
}

#[derive(Default)]
struct Window {
    requests: VecDeque<Instant>,
    tokens: VecDeque<(Instant, u64)>,
    tokens_total: u64,
}

#[derive(Default)]
pub struct EnvelopeDrops {
    inner: Mutex<HashMap<(String, Uuid), Vec<&'static str>>>,
}

impl EnvelopeDrops {
    pub fn get(&self, provider: &str, connection: Uuid) -> Vec<&'static str> {
        let map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&(provider.to_string(), connection))
            .cloned()
            .unwrap_or_default()
    }

    pub fn record(&self, provider: &str, connection: Uuid, fields: &[&'static str]) {
        if fields.is_empty() {
            return;
        }
        let mut map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let known = map.entry((provider.to_string(), connection)).or_default();
        for field in fields {
            if !known.contains(field) {
                known.push(*field);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Rpm { limit: u32 },
    Tpm { limit: u32, used: u64 },
}

impl Window {
    fn prune(&mut self, now: Instant) {
        while self
            .requests
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= MINUTE)
        {
            self.requests.pop_front();
        }
        while self
            .tokens
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= MINUTE)
        {
            if let Some((_, count)) = self.tokens.pop_front() {
                self.tokens_total = self.tokens_total.saturating_sub(count);
            }
        }
    }

    fn token_total(&self) -> u64 {
        self.tokens_total
    }

    fn snapshot(&self, now: Instant) -> WindowSnapshot {
        let oldest = self
            .requests
            .front()
            .copied()
            .into_iter()
            .chain(self.tokens.front().map(|(at, _)| *at))
            .min();
        WindowSnapshot {
            requests_used: self.requests.len() as u64,
            tokens_used: self.token_total(),
            reset_in: oldest
                .map(|at| MINUTE.saturating_sub(now.saturating_duration_since(at)))
                .unwrap_or(MINUTE),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSnapshot {
    pub requests_used: u64,
    pub tokens_used: u64,
    pub reset_in: Duration,
}

impl WindowSnapshot {
    fn empty() -> Self {
        Self {
            requests_used: 0,
            tokens_used: 0,
            reset_in: MINUTE,
        }
    }
}

impl KeyCounters {
    pub fn with_redis(redis: Arc<crate::redis_coord::RedisCoord>) -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashMap::new())),
            budget_locks: Mutex::new(HashMap::new()),
            redis: Some(redis),
        }
    }

    pub fn redis(&self) -> Option<&Arc<crate::redis_coord::RedisCoord>> {
        self.redis.as_ref()
    }

    pub async fn snapshot_async(&self, id: Uuid) -> WindowSnapshot {
        if let Some(redis) = &self.redis {
            if let Some(snap) = redis.snapshot(id).await {
                return snap;
            }
        }
        self.snapshot(id)
    }

    pub async fn try_admit_async(
        &self,
        id: Uuid,
        rpm: u32,
        tpm: u32,
    ) -> Result<std::result::Result<(), Cap>> {
        self.try_admit_snapshot_async(id, rpm, tpm)
            .await
            .map(|res| res.map(|_| ()))
    }

    pub async fn try_admit_snapshot_async(
        &self,
        id: Uuid,
        rpm: u32,
        tpm: u32,
    ) -> Result<std::result::Result<WindowSnapshot, Cap>> {
        if let Some(redis) = &self.redis {
            if let Some(outcome) = redis.try_admit(id, rpm, tpm).await? {
                return match outcome {
                    Ok(()) => Ok(Ok(self.snapshot_async(id).await)),
                    Err(cap) => Ok(Err(cap)),
                };
            }
        }
        Ok(self.try_admit_snapshot(id, rpm, tpm))
    }

    fn shard(&self, id: Uuid) -> &Mutex<HashMap<Uuid, Window>> {
        let raw = id.as_u128();
        let folded = (raw as u64) ^ ((raw >> 64) as u64);
        let mixed = folded ^ (folded >> 32) ^ (folded >> 16) ^ (folded >> 8);
        &self.shards[(mixed as usize) & (KEY_COUNTER_SHARDS - 1)]
    }

    pub fn snapshot(&self, id: Uuid) -> WindowSnapshot {
        let now = Instant::now();
        let mut map = self.shard(id).lock().unwrap_or_else(|p| p.into_inner());
        let Some(window) = map.get_mut(&id) else {
            return WindowSnapshot::empty();
        };
        window.prune(now);
        window.snapshot(now)
    }

    pub fn try_admit_snapshot(
        &self,
        id: Uuid,
        rpm: u32,
        tpm: u32,
    ) -> std::result::Result<WindowSnapshot, Cap> {
        if rpm == 0 && tpm == 0 {
            return Ok(WindowSnapshot::empty());
        }
        let now = Instant::now();
        let mut map = self.shard(id).lock().unwrap_or_else(|p| p.into_inner());
        let window = map.entry(id).or_default();
        window.prune(now);
        if rpm > 0 && window.requests.len() as u32 >= rpm {
            return Err(Cap::Rpm { limit: rpm });
        }
        let used = window.token_total();
        if tpm > 0 && used >= u64::from(tpm) {
            return Err(Cap::Tpm { limit: tpm, used });
        }
        if rpm > 0 {
            window.requests.push_back(now);
        }
        Ok(window.snapshot(now))
    }

    pub fn try_admit(&self, id: Uuid, rpm: u32, tpm: u32) -> std::result::Result<(), Cap> {
        self.try_admit_snapshot(id, rpm, tpm).map(|_| ())
    }

    pub fn record_tokens(&self, id: Uuid, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let now = Instant::now();
        let mut map = self.shard(id).lock().unwrap_or_else(|p| p.into_inner());
        let window = map.entry(id).or_default();
        window.prune(now);
        window.tokens.push_back((now, tokens));
        window.tokens_total = window.tokens_total.saturating_add(tokens);
        drop(map);
        if let Some(redis) = &self.redis {
            let redis = Arc::clone(redis);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    redis.record_tokens(id, tokens).await;
                });
            }
        }
    }

    pub fn forget(&self, id: Uuid) {
        self.shard(id)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(redis) = &self.redis {
            let redis = Arc::clone(redis);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    redis.forget_key(id).await;
                });
            }
        }
    }

    fn budget_lock(&self, id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        self.budget_locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

pub fn dialect_of(uri: &axum::http::Uri) -> Dialect {
    Dialect::from_path(uri.path()).unwrap_or(Dialect::OpenAiChat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn snapshot_reports_remaining_and_resets_within_a_minute() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        assert_eq!(counters.try_admit(id, 3, 0), Ok(()));

        let first = counters.snapshot(id);
        assert_eq!(first.requests_used, 1);
        assert!(
            first.reset_in > Duration::ZERO && first.reset_in <= MINUTE,
            "reset hint was {:?}",
            first.reset_in
        );

        assert_eq!(counters.try_admit(id, 3, 0), Ok(()));
        assert_eq!(counters.try_admit(id, 3, 0), Ok(()));
        let full = counters.snapshot(id);
        assert_eq!(full.requests_used, 3);
        assert_eq!(u64::from(3u32) - full.requests_used, 0, "nothing is left");
        assert_eq!(counters.try_admit(id, 3, 0), Err(Cap::Rpm { limit: 3 }));
    }

    #[test]
    fn snapshot_does_not_count_a_request() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();

        for _ in 0..5 {
            assert_eq!(counters.snapshot(id), WindowSnapshot::empty());
        }

        assert_eq!(counters.try_admit(id, 2, 0), Ok(()));
        let before = counters.snapshot(id);
        assert_eq!(before.requests_used, 1);
        for _ in 0..5 {
            let again = counters.snapshot(id);
            assert_eq!(again.requests_used, before.requests_used);
            assert_eq!(again.tokens_used, before.tokens_used);
            assert!(again.reset_in <= before.reset_in);
        }

        assert_eq!(counters.try_admit(id, 2, 0), Ok(()));
        assert_eq!(counters.try_admit(id, 2, 0), Err(Cap::Rpm { limit: 2 }));

        counters.record_tokens(id, 10);
        assert_eq!(counters.snapshot(id).tokens_used, 10);
        for _ in 0..3 {
            assert_eq!(counters.snapshot(id).tokens_used, 10);
        }
    }

    #[tokio::test]
    async fn budget_lock_serializes_the_same_key_or_team() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let first = counters.budget_lock(id).lock_owned().await;
        assert!(
            counters.budget_lock(id).try_lock_owned().is_err(),
            "the same budget id must wait for the in-flight request"
        );
        assert!(
            counters.budget_lock(other).try_lock_owned().is_ok(),
            "an unrelated budget id is independent"
        );
        drop(first);
        assert!(
            counters.budget_lock(id).try_lock_owned().is_ok(),
            "the lock is released with the request guard"
        );
    }

    #[test]
    fn allowlist_accepts_exact_refs_and_provider_globs() {
        let exact = refs(&["claude/claude-haiku-4-5-20251001"]);
        assert!(model_allowed(&exact, "claude/claude-haiku-4-5-20251001"));
        assert!(model_allowed(&exact, "claude-haiku-4-5-20251001"));
        assert!(!model_allowed(&exact, "claude/claude-sonnet-4-5-20250929"));

        let glob = refs(&["claude/*"]);
        assert!(model_allowed(&glob, "claude/anything"));
        assert!(!model_allowed(&glob, "openai/gpt-4.1"));
        assert!(!model_allowed(&glob, "anything"));

        assert!(model_allowed(&refs(&["*"]), "whatever"));
        assert!(!model_allowed(&[], "claude/haiku"));
    }

    #[test]
    fn concurrency_cap_is_built_only_when_requested() {
        assert!(concurrency_for(0).is_none(), "0 means unlimited");
        assert_eq!(concurrency_for(3).expect("cap").available_permits(), 3);
        assert_eq!(
            concurrency_for(usize::MAX)
                .expect("cap")
                .available_permits(),
            tokio::sync::Semaphore::MAX_PERMITS
        );
    }

    #[test]
    fn sliding_window_admits_up_to_the_limit() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        assert_eq!(counters.try_admit(id, 2, 0), Ok(()));
        assert_eq!(counters.try_admit(id, 2, 0), Ok(()));
        assert_eq!(counters.try_admit(id, 2, 0), Err(Cap::Rpm { limit: 2 }));

        assert_eq!(counters.try_admit(Uuid::new_v4(), 0, 0), Ok(()));
    }

    #[test]
    fn tpm_counts_recorded_tokens_only() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        counters.record_tokens(id, 40);
        assert_eq!(counters.try_admit(id, 0, 100), Ok(()));
        counters.record_tokens(id, 40);
        assert_eq!(counters.try_admit(id, 0, 100), Ok(()));
        counters.record_tokens(id, 40);
        assert_eq!(
            counters.try_admit(id, 0, 100),
            Err(Cap::Tpm {
                limit: 100,
                used: 120
            })
        );
        assert_eq!(counters.try_admit(Uuid::new_v4(), 0, 100), Ok(()));
    }

    const RTK_OFF: rrouter_rtk::Policy = rrouter_rtk::Policy {
        rtk: false,
        context: None,
    };
    const RTK_ON: rrouter_rtk::Policy = rrouter_rtk::Policy {
        rtk: true,
        context: None,
    };

    #[test]
    fn rtk_watermarks_split_on_context_level_and_extend_equal_policies() {
        use rrouter_rtk::{ContextLevel, Policy, PolicySegment};

        let table = RtkWatermarks::default();
        let gentle = Policy {
            context: Some(ContextLevel::Gentle),
            ..RTK_OFF
        };
        let balanced = Policy {
            context: Some(ContextLevel::Balanced),
            ..RTK_OFF
        };
        let mut body = serde_json::json!({"input": []});
        for policy in [gentle, balanced, balanced] {
            body["input"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"type":"message"}));
            table.resolve_and_update(1, &body, policy);
        }
        let (segments, tail) = table.resolve_and_update(1, &body, balanced);
        assert_eq!(tail, balanced);
        assert_eq!(
            segments,
            [
                PolicySegment {
                    end: 1,
                    policy: gentle
                },
                PolicySegment {
                    end: 3,
                    policy: balanced
                },
            ]
        );
    }

    #[test]
    fn rtk_watermarks_freeze_prefix_across_toggles_and_reset_on_edit() {
        let table = RtkWatermarks::with_limits(8, Duration::from_secs(60));
        let t0 = Instant::now();
        let turn1 = serde_json::json!({
            "messages": [
                {"role": "user", "content": "read"},
                {"role": "tool", "tool_call_id": "t1", "content": "payload"}
            ]
        });
        let (segs, tail) = table.resolve_and_update_at(42, &turn1, RTK_OFF, t0);
        assert!(segs.is_empty());
        assert_eq!(tail, RTK_OFF);

        let turn2 = serde_json::json!({
            "messages": [
                {"role": "user", "content": "read"},
                {"role": "tool", "tool_call_id": "t1", "content": "payload"},
                {"role": "assistant", "content": "ok"},
                {"role": "tool", "tool_call_id": "t2", "content": "payload"}
            ]
        });
        let (segs, tail) =
            table.resolve_and_update_at(42, &turn2, RTK_ON, t0 + Duration::from_secs(5));
        assert_eq!(
            segs,
            vec![rrouter_rtk::PolicySegment {
                end: 2,
                policy: RTK_OFF
            }]
        );
        assert_eq!(tail, RTK_ON);

        let turn3_edited = serde_json::json!({
            "messages": [
                {"role": "user", "content": "edited"},
                {"role": "tool", "tool_call_id": "t1", "content": "payload"},
                {"role": "assistant", "content": "ok"},
                {"role": "tool", "tool_call_id": "t2", "content": "payload"},
                {"role": "user", "content": "next"}
            ]
        });
        let (segs, tail) =
            table.resolve_and_update_at(42, &turn3_edited, RTK_ON, t0 + Duration::from_secs(10));
        assert!(segs.is_empty());
        assert_eq!(tail, RTK_ON);
    }

    #[test]
    fn rtk_watermarks_enforce_entry_cap_and_ttl_eviction() {
        let table = RtkWatermarks::with_limits(2, Duration::from_secs(30));
        let t0 = Instant::now();
        let body = serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}]
        });

        table.resolve_and_update_at(1, &body, RTK_ON, t0);
        table.resolve_and_update_at(2, &body, RTK_ON, t0 + Duration::from_secs(1));
        assert_eq!(table.len(), 2);

        table.resolve_and_update_at(3, &body, RTK_ON, t0 + Duration::from_secs(2));
        assert_eq!(table.len(), 2);

        let turn2 = serde_json::json!({
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"}
            ]
        });
        let (segs, _) =
            table.resolve_and_update_at(2, &turn2, RTK_OFF, t0 + Duration::from_secs(60));
        assert!(segs.is_empty(), "expired watermark must reset");
    }

    #[test]
    fn tokens_total_tracks_inserts_pruning_and_forget() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        counters.record_tokens(id, 15);
        counters.record_tokens(id, 25);
        counters.record_tokens(id, 60);

        assert_eq!(counters.snapshot(id).tokens_used, 100);
        {
            let map = counters.shard(id).lock().unwrap_or_else(|p| p.into_inner());
            let window = map.get(&id).expect("window");
            let sum: u64 = window.tokens.iter().map(|(_, n)| *n).sum();
            assert_eq!(window.tokens_total, sum);
            assert_eq!(window.tokens_total, 100);
        }

        {
            let expired = Instant::now() - MINUTE - Duration::from_secs(1);
            let mut map = counters.shard(id).lock().unwrap_or_else(|p| p.into_inner());
            let window = map.get_mut(&id).expect("window");
            window.tokens[0].0 = expired;
            window.tokens[1].0 = expired;
        }

        assert_eq!(counters.snapshot(id).tokens_used, 60);
        {
            let map = counters.shard(id).lock().unwrap_or_else(|p| p.into_inner());
            let window = map.get(&id).expect("window");
            let sum: u64 = window.tokens.iter().map(|(_, n)| *n).sum();
            assert_eq!(window.tokens_total, sum);
            assert_eq!(window.tokens_total, 60);
        }

        counters.forget(id);
        {
            let map = counters.shard(id).lock().unwrap_or_else(|p| p.into_inner());
            assert!(!map.contains_key(&id));
        }
        assert_eq!(counters.snapshot(id), WindowSnapshot::empty());
    }

    #[tokio::test]
    async fn admit_key_skips_counter_writes_for_unrestricted_keys() {
        let data_dir = std::env::temp_dir().join(format!("rrouter-state-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&data_dir).expect("temp dir");
        let dir = data_dir.display().to_string();
        let env = move |name: &str| match name {
            "RROUTER_DATA_DIR" => Some(dir.clone()),
            "RROUTER_PORT" => Some("0".into()),
            _ => None,
        };
        let config = Config::resolve(&env, None).expect("config").config;
        let http = reqwest::Client::new();
        let state = AppState {
            store: Arc::new(Store::open_in_memory().expect("store")),
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(http.clone())),
            planner: Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(dispatcher(&config)),
            http,
            config: ConfigSnapshot::from(config),
            started: Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: KeyCounters::default(),
            envelope_drops: EnvelopeDrops::default(),
            providers: RwLock::default(),
            concurrency: RwLock::new(None),
            proxy_clients: ProxyClients::default(),
            rtk_watermarks: RtkWatermarks::default(),
            auth: crate::auth::Auth::load(&data_dir, false),
        };
        let (_, key) = state
            .store
            .create_api_key(Some("unrestricted"))
            .await
            .expect("key");
        assert_eq!(key.rpm, 0);
        assert_eq!(key.tpm, 0);
        let caller = Caller::Key(key.clone());

        let limits = state
            .admit_key(&caller)
            .await
            .expect("admitted")
            .expect("rate limits");
        assert_eq!(limits.requests, None);
        assert_eq!(limits.tokens, None);
        assert_eq!(state.refused_limits(&caller), None);
        assert_eq!(state.counters.snapshot(key.id), WindowSnapshot::empty());
        {
            let map = state
                .counters
                .shard(key.id)
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            assert!(!map.contains_key(&key.id));
        }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn try_admit_stays_constant_time_with_large_token_window() {
        let counters = KeyCounters::default();
        let id = Uuid::new_v4();
        for _ in 0..20_000 {
            counters.record_tokens(id, 1);
        }
        assert_eq!(counters.snapshot(id).tokens_used, 20_000);

        let started = Instant::now();
        for _ in 0..10_000 {
            assert_eq!(counters.try_admit(id, 0, u32::MAX), Ok(()));
        }
        let elapsed = started.elapsed();
        eprintln!(
            "try_admit 10000 calls with 20000 token entries: {:.2} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "try_admit regressed to linear scan: {elapsed:?}"
        );
    }
}
