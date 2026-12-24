use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::health::{Health, HealthConfig, HealthSignal};
use crate::retry::{classify, failure_cause, failure_status, retry_after, ErrorClass};
use rrouter_core::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BreakerEvent {
    ConnOpen {
        conn: Uuid,
        until_unix_ms: i64,
        consecutive_failures: u32,
        rate_limit_strikes: u32,
        #[serde(default)]
        status: u16,
        #[serde(default)]
        cause: Option<String>,
    },
    ConnClosed {
        conn: Uuid,
    },
    ModelCooldown {
        conn: Uuid,
        model: String,
        until_unix_ms: i64,
        strikes: u32,
        #[serde(default)]
        status: u16,
        #[serde(default)]
        cause: Option<String>,
        #[serde(default)]
        model_access: bool,
    },
    ModelCleared {
        conn: Uuid,
        model: String,
    },
    HealthSample {
        conn: Uuid,
        model: String,
        ok: bool,
        latency_ms: Option<u64>,
    },
}

pub type BreakerSyncHook = Arc<dyn Fn(BreakerEvent) + Send + Sync>;

fn unix_ms_after(wait: Duration) -> i64 {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    now_ms.saturating_add(wait.as_millis() as i64)
}

fn instant_from_unix_ms(until_unix_ms: i64, now: Instant) -> Option<Instant> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let rem = until_unix_ms - now_ms;
    if rem <= 0 {
        None
    } else {
        Some(now + Duration::from_millis(rem as u64))
    }
}

const OPEN_AUTH_ERROR: Duration = Duration::from_secs(300);
const BACKOFF_BASE: Duration = Duration::from_secs(30);
const BACKOFF_CAP: Duration = Duration::from_secs(3600);
const PROBE_IN_FLIGHT_WAIT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeTicket {
    None,
    Probe { epoch: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open { until: Instant },
    HalfOpen { probes: u8 },
}

struct Policy {
    failures: u32,
    open_for: Duration,
    probes: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub wait: Duration,
    pub rate_limited: bool,
    pub status: u16,
    pub model_access: bool,
    pub cause: Option<String>,
}

struct ModelEntry {
    until: Instant,
    strikes: u32,
    status: u16,
    cause: Option<String>,
    model_access: bool,
}

struct Entry {
    state: BreakerState,
    consecutive_failures: u32,
    rate_limit_strikes: u32,
    epoch: u64,
    status: u16,
    cause: Option<String>,
}

impl Entry {
    fn new() -> Self {
        Self {
            state: BreakerState::Closed,
            consecutive_failures: 0,
            rate_limit_strikes: 0,
            epoch: 0,
            status: 0,
            cause: None,
        }
    }
}

pub struct Breaker {
    policy: Policy,
    config: HealthConfig,
    entries: Mutex<HashMap<Uuid, Entry>>,
    model_entries: Mutex<HashMap<(Uuid, String), ModelEntry>>,
    health: Health,
    sync_hook: Mutex<Option<BreakerSyncHook>>,
}

impl Default for Breaker {
    fn default() -> Self {
        Self::new()
    }
}

impl Breaker {
    pub fn new() -> Self {
        Self::with_health(HealthConfig::default())
    }

    pub fn with_policy(failures: u32, open_for: Duration, probes: u8) -> Self {
        let config = HealthConfig {
            allowed_fails: failures,
            cooldown_time_secs: open_for.as_secs().max(1),
            probes,
            ..HealthConfig::default()
        }
        .sanitized();
        Self {
            policy: Policy {
                failures: failures.max(1),
                open_for,
                probes: probes.max(1),
            },
            config,
            entries: Mutex::new(HashMap::new()),
            model_entries: Mutex::new(HashMap::new()),
            health: Health::new(config),
            sync_hook: Mutex::new(None),
        }
    }

    pub fn with_health(config: HealthConfig) -> Self {
        let config = config.sanitized();
        Self {
            policy: Policy {
                failures: config.allowed_fails,
                open_for: config.cooldown(),
                probes: config.probes,
            },
            config,
            entries: Mutex::new(HashMap::new()),
            model_entries: Mutex::new(HashMap::new()),
            health: Health::new(config),
            sync_hook: Mutex::new(None),
        }
    }

    pub fn set_sync_hook(&self, hook: Option<BreakerSyncHook>) {
        *self.sync_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    fn emit(&self, event: BreakerEvent) {
        let hook = self
            .sync_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(event);
        }
    }

    pub fn apply_remote_event(&self, event: BreakerEvent) {
        let now = tokio::time::Instant::now().into_std();
        match event {
            BreakerEvent::ConnOpen {
                conn,
                until_unix_ms,
                consecutive_failures,
                rate_limit_strikes,
                status,
                cause,
            } => {
                let Some(until) = instant_from_unix_ms(until_unix_ms, now) else {
                    return;
                };
                let mut map = self.lock();
                let entry = map.entry(conn).or_insert_with(Entry::new);
                let should_update = match entry.state {
                    BreakerState::Open { until: existing } => until > existing,
                    _ => true,
                };
                if should_update {
                    entry.state = BreakerState::Open { until };
                    if status != 0 {
                        entry.status = status;
                    }
                    if cause.is_some() {
                        entry.cause = cause;
                    }
                }
                entry.consecutive_failures = entry.consecutive_failures.max(consecutive_failures);
                entry.rate_limit_strikes = entry.rate_limit_strikes.max(rate_limit_strikes);
            }
            BreakerEvent::ConnClosed { conn } => {
                let mut map = self.lock();
                let entry = map.entry(conn).or_insert_with(Entry::new);
                entry.state = BreakerState::Closed;
                entry.consecutive_failures = 0;
                entry.rate_limit_strikes = 0;
                entry.status = 0;
                entry.cause = None;
            }
            BreakerEvent::ModelCooldown {
                conn,
                model,
                until_unix_ms,
                strikes,
                status,
                cause,
                model_access,
            } => {
                let Some(until) = instant_from_unix_ms(until_unix_ms, now) else {
                    return;
                };
                let mut map = self.model_lock();
                let entry = map.entry((conn, model)).or_insert(ModelEntry {
                    until: now,
                    strikes: 0,
                    status: 0,
                    cause: None,
                    model_access: false,
                });
                entry.until = entry.until.max(until);
                entry.strikes = entry.strikes.max(strikes);
                if status != 0 {
                    entry.status = status;
                }
                if cause.is_some() {
                    entry.cause = cause;
                }
                entry.model_access = model_access;
            }
            BreakerEvent::ModelCleared { conn, model } => {
                self.model_lock().remove(&(conn, model));
            }
            BreakerEvent::HealthSample {
                conn,
                model,
                ok,
                latency_ms,
            } => {
                self.health
                    .record_at(conn, &model, ok, latency_ms.map(Duration::from_millis), now);
            }
        }
    }

    pub fn config(&self) -> HealthConfig {
        self.config
    }

    pub fn health(&self) -> &Health {
        &self.health
    }

    pub fn health_view(&self) -> crate::health::HealthView {
        self.health.view()
    }

    pub fn health_view_at(&self, now: Instant) -> crate::health::HealthView {
        self.health.view_at(now)
    }

    pub fn health_signal(&self, conn: Uuid, model: &str) -> HealthSignal {
        self.health.signal(conn, model)
    }

    pub fn is_unhealthy(&self, conn: Uuid, model: &str) -> bool {
        self.health.benched_for(conn, model).is_some()
    }

    pub fn is_degraded(&self, conn: Uuid, model: &str) -> bool {
        self.config.is_degraded(&self.health.signal(conn, model))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn model_lock(&self) -> std::sync::MutexGuard<'_, HashMap<(Uuid, String), ModelEntry>> {
        self.model_entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn check_model(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.check_model_at(conn, model, tokio::time::Instant::now().into_std())
    }

    pub fn check_model_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<Duration> {
        let mut map = self.model_lock();
        let key = (conn, model.to_string());
        let entry = map.get(&key)?;
        if now >= entry.until {
            map.remove(&key);
            return None;
        }
        Some(entry.until.duration_since(now))
    }

    pub fn check_candidate(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.check_candidate_at(conn, model, tokio::time::Instant::now().into_std())
    }

    pub fn check_candidate_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<Duration> {
        self.block_reason_at(conn, model, now)
            .map(|blocked| blocked.wait)
    }

    pub fn block_reason(&self, conn: Uuid, model: &str) -> Option<Blocked> {
        self.block_reason_at(conn, model, tokio::time::Instant::now().into_std())
    }

    pub fn block_reason_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<Blocked> {
        let mut blocked = self.block_for_connection(conn, now);
        if let Some(info) = self.block_for_model(conn, model, now) {
            blocked = Some(match blocked {
                Some(existing) if existing.wait >= info.wait => existing,
                _ => info,
            });
        }
        if let Some(wait) = self.health.signal_at(conn, model, now).benched_for {
            let info = Blocked {
                wait,
                rate_limited: false,
                status: 0,
                model_access: false,
                cause: None,
            };
            blocked = Some(match blocked {
                Some(existing) if existing.wait >= info.wait => existing,
                _ => info,
            });
        }
        blocked
    }

    fn block_for_connection(&self, conn: Uuid, now: Instant) -> Option<Blocked> {
        let wait = self.check_at(conn, now)?;
        let map = self.lock();
        let (status, cause) = map
            .get(&conn)
            .map(|entry| (entry.status, entry.cause.clone()))
            .unwrap_or((0, None));
        Some(Blocked {
            wait,
            rate_limited: status == 429,
            status,
            model_access: false,
            cause,
        })
    }

    fn block_for_model(&self, conn: Uuid, model: &str, now: Instant) -> Option<Blocked> {
        let wait = self.check_model_at(conn, model, now)?;
        let map = self.model_lock();
        let (status, cause, model_access) = map
            .get(&(conn, model.to_string()))
            .map(|entry| (entry.status, entry.cause.clone(), entry.model_access))
            .unwrap_or((0, None, false));
        Some(Blocked {
            wait,
            rate_limited: status == 429,
            status,
            model_access,
            cause,
        })
    }

    pub fn claim_candidate(&self, conn: Uuid, model: &str) -> Result<ProbeTicket, Duration> {
        self.claim_candidate_at(conn, model, tokio::time::Instant::now().into_std())
    }

    pub fn claim_candidate_at(
        &self,
        conn: Uuid,
        model: &str,
        now: Instant,
    ) -> Result<ProbeTicket, Duration> {
        if let Some(wait) = self.check_candidate_at(conn, model, now) {
            return Err(wait);
        }
        self.claim_at(conn, now)
    }

    pub fn check(&self, conn: Uuid) -> Option<Duration> {
        self.check_at(conn, tokio::time::Instant::now().into_std())
    }

    pub fn check_at(&self, conn: Uuid, now: Instant) -> Option<Duration> {
        let map = self.lock();
        match map.get(&conn).map(|e| e.state) {
            None | Some(BreakerState::Closed) => None,
            Some(BreakerState::Open { until }) if now >= until => None,
            Some(BreakerState::Open { until }) => Some(until.duration_since(now)),
            Some(BreakerState::HalfOpen { probes }) if probes < self.policy.probes => None,
            Some(BreakerState::HalfOpen { .. }) => Some(PROBE_IN_FLIGHT_WAIT),
        }
    }

    pub fn claim(&self, conn: Uuid) -> Result<ProbeTicket, Duration> {
        self.claim_at(conn, tokio::time::Instant::now().into_std())
    }

    pub fn claim_at(&self, conn: Uuid, now: Instant) -> Result<ProbeTicket, Duration> {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);
        if let BreakerState::Open { until } = entry.state {
            if now >= until {
                entry.state = BreakerState::HalfOpen { probes: 0 };
                entry.epoch = entry.epoch.wrapping_add(1);
            }
        }
        match entry.state {
            BreakerState::Closed => Ok(ProbeTicket::None),
            BreakerState::HalfOpen { probes } if probes < self.policy.probes => {
                entry.state = BreakerState::HalfOpen { probes: probes + 1 };
                Ok(ProbeTicket::Probe { epoch: entry.epoch })
            }
            BreakerState::HalfOpen { .. } => Err(PROBE_IN_FLIGHT_WAIT),
            BreakerState::Open { until } => Err(until.duration_since(now)),
        }
    }

    pub fn record_success(&self, conn: Uuid) {
        let changed = {
            let mut map = self.lock();
            let entry = map.entry(conn).or_insert_with(Entry::new);
            let was_open = !matches!(entry.state, BreakerState::Closed)
                || entry.consecutive_failures > 0
                || entry.rate_limit_strikes > 0;
            entry.state = BreakerState::Closed;
            entry.consecutive_failures = 0;
            entry.rate_limit_strikes = 0;
            entry.status = 0;
            entry.cause = None;
            was_open
        };
        if changed {
            self.emit(BreakerEvent::ConnClosed { conn });
        }
    }

    pub fn record_success_for(&self, conn: Uuid, model: &str) {
        let removed = self
            .model_lock()
            .remove(&(conn, model.to_string()))
            .is_some();
        self.record_success(conn);
        self.health.record(conn, model, true, None);
        if removed {
            self.emit(BreakerEvent::ModelCleared {
                conn,
                model: model.to_string(),
            });
        }
        self.emit(BreakerEvent::HealthSample {
            conn,
            model: model.to_string(),
            ok: true,
            latency_ms: None,
        });
    }

    pub fn record_success_ticket(&self, conn: Uuid, ticket: ProbeTicket) {
        self.apply_success(conn, ticket);
    }

    pub fn record_success_for_ticket(&self, conn: Uuid, model: &str, ticket: ProbeTicket) {
        if !self.apply_success(conn, ticket) {
            return;
        }
        let removed = self
            .model_lock()
            .remove(&(conn, model.to_string()))
            .is_some();
        self.health.record(conn, model, true, None);
        if removed {
            self.emit(BreakerEvent::ModelCleared {
                conn,
                model: model.to_string(),
            });
        }
        self.emit(BreakerEvent::HealthSample {
            conn,
            model: model.to_string(),
            ok: true,
            latency_ms: None,
        });
    }

    fn apply_success(&self, conn: Uuid, ticket: ProbeTicket) -> bool {
        let (current, changed) = {
            let mut map = self.lock();
            let entry = map.entry(conn).or_insert_with(Entry::new);
            let current = match (entry.state, ticket) {
                (BreakerState::Closed, _) => true,
                (BreakerState::HalfOpen { .. }, ProbeTicket::Probe { epoch }) => {
                    epoch == entry.epoch
                }
                _ => false,
            };
            let changed = current
                && (!matches!(entry.state, BreakerState::Closed)
                    || entry.consecutive_failures > 0
                    || entry.rate_limit_strikes > 0);
            if current {
                entry.state = BreakerState::Closed;
                entry.consecutive_failures = 0;
                entry.rate_limit_strikes = 0;
                entry.status = 0;
                entry.cause = None;
            }
            (current, changed)
        };
        if changed {
            self.emit(BreakerEvent::ConnClosed { conn });
        }
        current
    }

    fn ticket_is_current(&self, conn: Uuid, ticket: ProbeTicket) -> bool {
        let map = self.lock();
        let entry = map.get(&conn);
        match (entry.map(|entry| entry.state), ticket) {
            (None, ProbeTicket::None) | (Some(BreakerState::Closed), _) => true,
            (Some(BreakerState::HalfOpen { .. }), ProbeTicket::Probe { epoch }) => {
                entry.is_some_and(|entry| entry.epoch == epoch)
            }
            _ => false,
        }
    }

    pub fn record_probe_ok(&self, conn: Uuid, model: &str, ticket: ProbeTicket) -> bool {
        self.record_probe_ok_at(conn, model, ticket, tokio::time::Instant::now().into_std())
    }

    pub fn record_probe_ok_at(
        &self,
        conn: Uuid,
        model: &str,
        ticket: ProbeTicket,
        now: Instant,
    ) -> bool {
        if !self.apply_success(conn, ticket) {
            return false;
        }
        let removed = self
            .model_lock()
            .remove(&(conn, model.to_string()))
            .is_some();
        self.health.record_at(conn, model, true, None, now);
        if removed {
            self.emit(BreakerEvent::ModelCleared {
                conn,
                model: model.to_string(),
            });
        }
        self.emit(BreakerEvent::HealthSample {
            conn,
            model: model.to_string(),
            ok: true,
            latency_ms: None,
        });
        true
    }

    pub fn record_probe_fail(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        ticket: ProbeTicket,
    ) -> bool {
        self.record_probe_fail_at(
            conn,
            model,
            status,
            retry_after,
            ticket,
            tokio::time::Instant::now().into_std(),
        )
    }

    pub fn record_probe_fail_at(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        ticket: ProbeTicket,
        now: Instant,
    ) -> bool {
        if !self.ticket_is_current(conn, ticket) {
            return false;
        }
        self.record_failure_for_ticket_at(conn, model, status, retry_after, ticket, now);
        true
    }

    pub fn observe(&self, conn: Uuid, model: &str, ok: bool, latency: Option<Duration>) {
        self.health.record(conn, model, ok, latency);
    }

    pub fn observe_at(
        &self,
        conn: Uuid,
        model: &str,
        ok: bool,
        latency: Option<Duration>,
        now: Instant,
    ) {
        self.health.record_at(conn, model, ok, latency, now);
        self.emit(BreakerEvent::HealthSample {
            conn,
            model: model.to_string(),
            ok,
            latency_ms: latency.map(|d| d.as_millis() as u64),
        });
    }

    fn settle_answered_probe(&self, conn: Uuid, ticket: ProbeTicket) {
        let ProbeTicket::Probe { epoch } = ticket else {
            return;
        };
        let mut map = self.lock();
        let Some(entry) = map.get_mut(&conn) else {
            return;
        };
        if entry.epoch != epoch {
            return;
        }
        if matches!(entry.state, BreakerState::HalfOpen { .. }) {
            entry.state = BreakerState::Closed;
        }
    }

    pub fn record_failure_for(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
    ) {
        self.record_failure_for_at(
            conn,
            model,
            status,
            retry_after,
            tokio::time::Instant::now().into_std(),
        );
    }

    pub fn record_failure_for_at(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        now: Instant,
    ) {
        self.record_failure_for_ticket_at(conn, model, status, retry_after, ProbeTicket::None, now);
    }

    pub fn record_failure_for_ticket_at(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        ticket: ProbeTicket,
        now: Instant,
    ) {
        self.record_failure_for_detail_at(
            conn,
            model,
            status,
            retry_after,
            None,
            None,
            ticket,
            now,
        );
    }

    pub fn record_error_for(&self, conn: Uuid, model: &str, err: &Error) {
        self.record_error_for_at(conn, model, err, tokio::time::Instant::now().into_std());
    }

    pub fn record_error_for_at(&self, conn: Uuid, model: &str, err: &Error, now: Instant) {
        self.record_error_for_ticket_at(conn, model, err, ProbeTicket::None, now);
    }

    pub fn record_error_for_ticket(
        &self,
        conn: Uuid,
        model: &str,
        err: &Error,
        ticket: ProbeTicket,
    ) {
        self.record_error_for_ticket_at(
            conn,
            model,
            err,
            ticket,
            tokio::time::Instant::now().into_std(),
        );
    }

    pub fn record_error_for_ticket_at(
        &self,
        conn: Uuid,
        model: &str,
        err: &Error,
        ticket: ProbeTicket,
        now: Instant,
    ) {
        let class = classify(err);
        let status = failure_status(err);
        let hint = retry_after(err);
        let cause = failure_cause(err);
        self.record_failure_for_detail_at(
            conn,
            model,
            status,
            hint,
            Some(class),
            Some(&cause),
            ticket,
            now,
        );
    }

    pub(crate) fn record_failure_for_detail(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        class: Option<ErrorClass>,
        cause: Option<&str>,
    ) {
        self.record_failure_for_detail_at(
            conn,
            model,
            status,
            retry_after,
            class,
            cause,
            ProbeTicket::None,
            tokio::time::Instant::now().into_std(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_failure_for_detail_at(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        class: Option<ErrorClass>,
        cause: Option<&str>,
        ticket: ProbeTicket,
        now: Instant,
    ) {
        self.health.record_at(conn, model, false, None, now);
        self.emit(BreakerEvent::HealthSample {
            conn,
            model: model.to_string(),
            ok: false,
            latency_ms: None,
        });
        if class == Some(ErrorClass::ModelAccess) {
            let hinted = retry_after.unwrap_or(Duration::ZERO).min(BACKOFF_CAP);
            let wait = OPEN_AUTH_ERROR.max(hinted);
            let strikes = {
                let mut map = self.model_lock();
                let entry = map.entry((conn, model.to_string())).or_insert(ModelEntry {
                    until: now,
                    strikes: 0,
                    status: 0,
                    cause: None,
                    model_access: false,
                });
                entry.until = entry.until.max(now + wait);
                entry.status = status;
                entry.cause = cause.map(str::to_string);
                entry.model_access = true;
                entry.strikes
            };
            self.emit(BreakerEvent::ModelCooldown {
                conn,
                model: model.to_string(),
                until_unix_ms: unix_ms_after(wait),
                strikes,
                status,
                cause: cause.map(str::to_string),
                model_access: true,
            });
            self.settle_answered_probe(conn, ticket);
            return;
        }
        if status == 429 {
            let (wait, strikes) = {
                let mut map = self.model_lock();
                let entry = map.entry((conn, model.to_string())).or_insert(ModelEntry {
                    until: now,
                    strikes: 0,
                    status: 0,
                    cause: None,
                    model_access: false,
                });
                entry.strikes = entry.strikes.saturating_add(1);
                let exponential = BACKOFF_BASE
                    .checked_mul(1u32 << (entry.strikes - 1).min(16))
                    .unwrap_or(BACKOFF_CAP)
                    .min(BACKOFF_CAP);
                let wait = retry_after.unwrap_or(exponential).min(BACKOFF_CAP);
                entry.until = now + wait;
                entry.status = status;
                entry.cause = cause.map(str::to_string);
                entry.model_access = false;
                (wait, entry.strikes)
            };
            self.emit(BreakerEvent::ModelCooldown {
                conn,
                model: model.to_string(),
                until_unix_ms: unix_ms_after(wait),
                strikes,
                status,
                cause: cause.map(str::to_string),
                model_access: false,
            });
            self.settle_answered_probe(conn, ticket);
            return;
        }
        if let Some(hint) = retry_after {
            let wait = hint.min(BACKOFF_CAP);
            let strikes = {
                let mut map = self.model_lock();
                let entry = map.entry((conn, model.to_string())).or_insert(ModelEntry {
                    until: now,
                    strikes: 0,
                    status: 0,
                    cause: None,
                    model_access: false,
                });
                entry.until = entry.until.max(now + wait);
                entry.status = status;
                entry.cause = cause.map(str::to_string);
                entry.model_access = false;
                entry.strikes
            };
            self.emit(BreakerEvent::ModelCooldown {
                conn,
                model: model.to_string(),
                until_unix_ms: unix_ms_after(wait),
                strikes,
                status,
                cause: cause.map(str::to_string),
                model_access: false,
            });
        }
        self.record_failure_at_detail(conn, status, retry_after, cause, now);
    }

    pub fn release_probe(&self, conn: Uuid, ticket: ProbeTicket) {
        let ProbeTicket::Probe { epoch } = ticket else {
            return;
        };
        let mut map = self.lock();
        if let Some(entry) = map.get_mut(&conn) {
            if entry.epoch == epoch {
                if let BreakerState::HalfOpen { probes } = entry.state {
                    entry.state = BreakerState::HalfOpen {
                        probes: probes.saturating_sub(1),
                    };
                }
            }
        }
    }

    pub fn record_failure(&self, conn: Uuid, status: u16, retry_after: Option<Duration>) {
        self.record_failure_at(
            conn,
            status,
            retry_after,
            tokio::time::Instant::now().into_std(),
        );
    }

    pub fn record_failure_at(
        &self,
        conn: Uuid,
        status: u16,
        retry_after: Option<Duration>,
        now: Instant,
    ) {
        self.record_failure_at_detail(conn, status, retry_after, None, now);
    }

    fn record_failure_at_detail(
        &self,
        conn: Uuid,
        status: u16,
        retry_after: Option<Duration>,
        cause: Option<&str>,
        now: Instant,
    ) {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);

        let was_half_open = matches!(entry.state, BreakerState::HalfOpen { .. });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);

        let hinted = retry_after.unwrap_or(Duration::ZERO).min(BACKOFF_CAP);
        let open_for = match status {
            429 => {
                entry.rate_limit_strikes = entry.rate_limit_strikes.saturating_add(1);
                let exp = BACKOFF_BASE
                    .checked_mul(1u32 << (entry.rate_limit_strikes - 1).min(16))
                    .unwrap_or(BACKOFF_CAP)
                    .min(BACKOFF_CAP);
                retry_after.unwrap_or(exp).min(BACKOFF_CAP)
            }
            401 | 403 => OPEN_AUTH_ERROR.max(hinted),
            _ => self.policy.open_for.max(hinted),
        };

        let tripped = status == 429
            || status == 401
            || status == 403
            || entry.consecutive_failures >= self.policy.failures;
        let opened = if tripped || was_half_open {
            entry.state = BreakerState::Open {
                until: now + open_for,
            };
            entry.status = status;
            entry.cause = cause.map(str::to_string);
            Some((
                entry.consecutive_failures,
                entry.rate_limit_strikes,
                open_for,
            ))
        } else {
            None
        };
        drop(map);
        if let Some((consecutive_failures, rate_limit_strikes, open_for)) = opened {
            self.emit(BreakerEvent::ConnOpen {
                conn,
                until_unix_ms: unix_ms_after(open_for),
                consecutive_failures,
                rate_limit_strikes,
                status,
                cause: cause.map(str::to_string),
            });
        }
    }

    pub fn liveness(&self) -> Liveness<'_> {
        Liveness { breaker: self }
    }

    pub fn is_available(&self, conn: Uuid) -> bool {
        self.check(conn).is_none()
    }

    pub fn state(&self, conn: Uuid) -> BreakerState {
        self.state_at(conn, tokio::time::Instant::now().into_std())
    }

    pub fn state_at(&self, conn: Uuid, now: Instant) -> BreakerState {
        let map = self.lock();
        match map.get(&conn) {
            None => BreakerState::Closed,
            Some(e) => match e.state {
                BreakerState::Open { until } if now >= until => {
                    BreakerState::HalfOpen { probes: 0 }
                }
                other => other,
            },
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Ok,
    Failed {
        status: u16,
        retry_after: Option<Duration>,
    },
    Abandoned,
}

#[derive(Clone, Copy)]
pub struct Liveness<'a> {
    breaker: &'a Breaker,
}

impl<'a> Liveness<'a> {
    pub fn config(&self) -> HealthConfig {
        self.breaker.config
    }

    pub fn snapshot_at(&self, now: Instant) -> Vec<(Uuid, String, HealthSignal)> {
        self.breaker.health.snapshot_at(now)
    }

    pub fn claim(&self, conn: Uuid, model: &str) -> Option<ProbeTicket> {
        self.breaker.claim_candidate(conn, model).ok()
    }

    pub fn claim_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<ProbeTicket> {
        self.breaker.claim_candidate_at(conn, model, now).ok()
    }

    pub fn record_success(&self, conn: Uuid, model: &str, ticket: ProbeTicket) {
        self.breaker.record_success_for_ticket(conn, model, ticket);
    }

    pub fn settle_at(
        &self,
        conn: Uuid,
        model: &str,
        ticket: ProbeTicket,
        now: Instant,
        outcome: ProbeOutcome,
    ) {
        match outcome {
            ProbeOutcome::Ok => {
                self.breaker.record_probe_ok_at(conn, model, ticket, now);
            }
            ProbeOutcome::Failed {
                status,
                retry_after,
            } => {
                self.breaker
                    .record_probe_fail_at(conn, model, status, retry_after, ticket, now);
            }
            ProbeOutcome::Abandoned => self.breaker.release_probe(conn, ticket),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_success_from_a_stale_probe_epoch_does_not_close_the_breaker() {
        let breaker = Breaker::with_policy(1, Duration::from_secs(1), 1);
        let conn = Uuid::new_v4();
        let start = tokio::time::Instant::now().into_std();
        breaker.record_failure_at(conn, 500, None, start);
        let stale = breaker
            .claim_at(conn, start + Duration::from_secs(2))
            .expect("half-open probe");
        breaker.record_failure_at(conn, 500, None, start + Duration::from_secs(3));
        breaker.record_success_ticket(conn, stale);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(3))
            .is_some());
        let current = breaker
            .claim_at(conn, start + Duration::from_secs(5))
            .expect("second half-open probe");
        breaker.record_success_ticket(conn, stale);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(5))
            .is_some());
        breaker.record_success_ticket(conn, current);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(5))
            .is_none());
    }

    #[test]
    fn a_success_while_closed_stays_closed() {
        let breaker = Breaker::new();
        let conn = Uuid::new_v4();
        breaker.record_success_ticket(conn, ProbeTicket::None);
        assert!(breaker.check(conn).is_none());
    }

    #[test]
    fn legacy_breaker_events_round_trip_without_cause_fields() {
        let conn = Uuid::new_v4();
        let legacy_cooldown = format!(
            r#"{{"kind":"model_cooldown","conn":"{conn}","model":"m","until_unix_ms":123,"strikes":2}}"#
        );
        match serde_json::from_str::<BreakerEvent>(&legacy_cooldown).unwrap() {
            BreakerEvent::ModelCooldown { status, cause, .. } => {
                assert_eq!(status, 0);
                assert!(cause.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        let legacy_open = format!(
            r#"{{"kind":"conn_open","conn":"{conn}","until_unix_ms":123,"consecutive_failures":1,"rate_limit_strikes":0}}"#
        );
        match serde_json::from_str::<BreakerEvent>(&legacy_open).unwrap() {
            BreakerEvent::ConnOpen { status, cause, .. } => {
                assert_eq!(status, 0);
                assert!(cause.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        let current = BreakerEvent::ModelCooldown {
            conn,
            model: "m".into(),
            until_unix_ms: 456,
            strikes: 1,
            status: 403,
            cause: Some("upstream 403 from vilao: not subscribed".into()),
            model_access: true,
        };
        let encoded = serde_json::to_string(&current).unwrap();
        assert_eq!(
            serde_json::from_str::<BreakerEvent>(&encoded).unwrap(),
            current
        );
    }
}
