use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rrouter_core::Result;
use serde::{Deserialize, Serialize};

use crate::state::AppState;

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);

const CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);

const STEP_PAUSE: Duration = Duration::from_millis(50);

const LEASE: &str = "retention";

const LEASE_TTL: Duration = Duration::from_secs(300);

const LEASE_RENEW: Duration = Duration::from_secs(60);

const SWEEP_PERIOD: i64 = 86_400;

const SECS_PER_DAY: i64 = 86_400;

const RETRY_BASE: i64 = 300;

const RETRY_MAX: i64 = 3_600;

const KEEP_RUNS: usize = 20;

pub const RETENTION_STATE_KEY: &str = "maintenance:retention";

const CONVERT_FIRST_DELAY: Duration = Duration::from_secs(5);

const CONVERT_BATCH: usize = 25;

const CONVERT_PAUSE: Duration = Duration::from_millis(250);

const CONVERT_IDLE: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct RetentionReport {
    pub usage: usize,
    pub compression: usize,
    pub context: usize,
    pub doctor: usize,
    pub attempts: usize,
    pub captures: usize,
    pub capture_orphans: usize,
    pub audit: usize,
    pub system_logs: usize,
    pub cache: usize,
    pub sessions: usize,
    pub errors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Automatic,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub started_at: i64,
    pub finished_at: i64,
    pub trigger: Trigger,
    #[serde(default)]
    pub removed: BTreeMap<String, usize>,
    #[serde(default)]
    pub errors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RunLog {
    #[serde(default)]
    runs: Vec<Run>,
    #[serde(default)]
    last_success_at: Option<i64>,
    #[serde(default)]
    last_finished_at: Option<i64>,
    #[serde(default)]
    consecutive_failures: u32,
    #[serde(default)]
    policy: Option<String>,
}

impl RunLog {
    fn record(&mut self, run: Run, policy: Option<&str>) {
        self.last_finished_at = Some(run.finished_at);
        if run.errors.is_empty() {
            self.last_success_at = Some(run.finished_at);
            self.consecutive_failures = 0;
            if let Some(policy) = policy {
                self.policy = Some(policy.to_string());
            }
        } else {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        }
        self.runs.push(run);
        self.runs
            .sort_by_key(|run| std::cmp::Reverse(run.finished_at));
        self.runs.truncate(KEEP_RUNS);
    }
}

#[derive(Debug, Default)]
pub struct RetentionGate {
    lease: tokio::sync::Mutex<()>,
    active: AtomicBool,
    stopping: AtomicBool,
    wake: tokio::sync::Notify,
}

pub struct Running<'a> {
    gate: &'a RetentionGate,
    _lease: tokio::sync::MutexGuard<'a, ()>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.gate.active.store(false, Ordering::SeqCst);
    }
}

impl RetentionGate {
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn begin(&self) -> Option<Running<'_>> {
        match self.lease.try_lock() {
            Ok(lease) => {
                self.active.store(true, Ordering::SeqCst);
                Some(Running {
                    gate: self,
                    _lease: lease,
                })
            }
            Err(_) => None,
        }
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    async fn woken(&self) {
        self.wake.notified().await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    Busy,
    NotLeader,
    Stopping,
}

struct Lease {
    renew: Option<tokio::task::JoinHandle<()>>,
    lost: Arc<AtomicBool>,
}

impl Lease {
    fn start(state: &Arc<AppState>) -> Lease {
        let lost = Arc::new(AtomicBool::new(false));
        let renew = state.redis().map(|_| {
            let state = Arc::clone(state);
            let lost = Arc::clone(&lost);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(LEASE_RENEW).await;
                    if !state.is_leader(LEASE, LEASE_TTL).await {
                        lost.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            })
        });
        Lease { renew, lost }
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(renew) = &self.renew {
            renew.abort();
        }
    }
}

async fn release_lease(state: &AppState) {
    if let Some(redis) = state.redis() {
        redis.release_lease(LEASE).await;
    }
}

#[derive(Default)]
struct Steps {
    removed: BTreeMap<String, usize>,
    errors: BTreeMap<String, String>,
    policy: Option<String>,
    stopped: bool,
}

impl Steps {
    fn shutdown(&mut self) {
        self.stopped = true;
        self.errors.insert(
            "shutdown".to_string(),
            "the run stopped because the gateway is shutting down; the rest runs on the next start"
                .to_string(),
        );
    }

    fn lease_lost(&mut self) {
        self.stopped = true;
        self.errors.insert(
            "lease".to_string(),
            "another instance took the retention lease while this run was working, so it stopped here; the rest runs on the next sweep"
                .to_string(),
        );
    }

    async fn capture_step<F>(&mut self, state: &AppState, lease: &Lease, work: F) -> bool
    where
        F: Future<Output = Result<rrouter_store::CaptureSweep>>,
    {
        if state.retention.stopping() {
            self.shutdown();
            return false;
        }
        if lease.lost() {
            self.lease_lost();
            return false;
        }
        match work.await {
            Ok(sweep) => {
                self.removed.insert("captures".to_string(), sweep.captures);
                self.removed
                    .insert("capture_orphans".to_string(), sweep.blocks);
            }
            Err(error) => {
                tracing::warn!(%error, kind = "capture_orphans", "retention step failed");
                self.errors.insert(
                    "capture_orphans".to_string(),
                    format!("could not delete capture rows and blocks: {error}"),
                );
            }
        }
        tokio::time::sleep(STEP_PAUSE).await;
        true
    }

    async fn step<F>(
        &mut self,
        state: &AppState,
        lease: &Lease,
        kind: &'static str,
        label: &'static str,
        work: F,
    ) -> bool
    where
        F: Future<Output = Result<usize>>,
    {
        if state.retention.stopping() {
            self.shutdown();
            return false;
        }
        if lease.lost() {
            self.lease_lost();
            return false;
        }
        match work.await {
            Ok(deleted) => {
                self.removed.insert(kind.to_string(), deleted);
            }
            Err(error) => {
                tracing::warn!(%error, kind, "retention step failed");
                self.errors.insert(
                    kind.to_string(),
                    format!("could not delete {label}: {error}"),
                );
            }
        }
        tokio::time::sleep(STEP_PAUSE).await;
        true
    }
}

fn into_report(run: &Run) -> RetentionReport {
    let count = |kind: &str| run.removed.get(kind).copied().unwrap_or(0);
    RetentionReport {
        usage: count("usage"),
        compression: count("compression"),
        context: count("context"),
        doctor: count("doctor"),
        attempts: count("attempts"),
        captures: count("captures"),
        capture_orphans: count("capture_orphans"),
        audit: count("audit"),
        system_logs: count("system_logs"),
        cache: count("cache"),
        sessions: count("sessions"),
        errors: run.errors.clone(),
    }
}

fn retry_delay(failures: u32) -> i64 {
    let shift = failures.saturating_sub(1).min(4);
    RETRY_BASE.saturating_mul(1_i64 << shift).min(RETRY_MAX)
}

fn next_due_at(log: &RunLog, policy: &str, now: i64) -> i64 {
    if log.consecutive_failures > 0 {
        return log
            .last_finished_at
            .unwrap_or(now)
            .saturating_add(retry_delay(log.consecutive_failures));
    }
    match log.last_success_at {
        Some(last) if log.policy.as_deref() == Some(policy) => last.saturating_add(SWEEP_PERIOD),
        _ => now,
    }
}

fn is_due(log: &RunLog, policy: &str, now: i64) -> bool {
    next_due_at(log, policy, now) <= now
}

pub fn spawn_capture_conversion(state: &Arc<AppState>) {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        tokio::time::sleep(CONVERT_FIRST_DELAY).await;
        loop {
            if state
                .is_leader("capture-conversion", Duration::from_secs(300))
                .await
            {
                loop {
                    match state.store.convert_capture_blocks(CONVERT_BATCH).await {
                        Ok(0) => break,
                        Ok(_) => {
                            tokio::time::sleep(CONVERT_PAUSE).await;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "capture block conversion failed");
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(CONVERT_IDLE).await;
        }
    });
}

pub fn spawn_retention(state: &Arc<AppState>) {
    spawn_capture_conversion(state);
    let state = Arc::clone(state);
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        while !state.retention.stopping() {
            check_now(&state).await;
            tokio::select! {
                _ = tokio::time::sleep(CHECK_INTERVAL) => {}
                _ = state.retention.woken() => {}
            }
        }
    });
}

async fn still_due(state: &Arc<AppState>) -> bool {
    match crate::settings::retention_limits(state).await {
        Ok(limits) => is_due(
            &load_log(state).await,
            &limits.fingerprint(),
            crate::now_unix(),
        ),
        Err(_) => true,
    }
}

pub async fn check_now(state: &Arc<AppState>) -> Option<RetentionReport> {
    if !still_due(state).await {
        return None;
    }
    let gate = match admit(state).await {
        Ok(gate) => gate,
        Err(StartError::NotLeader) => {
            tracing::debug!(
                "the retention lease is held by another replica; retrying on the next check"
            );
            return None;
        }
        Err(StartError::Busy) | Err(StartError::Stopping) => return None,
    };
    if !still_due(state).await {
        release_lease(state).await;
        return None;
    }
    Some(sweep(state, Trigger::Automatic, gate).await)
}

pub async fn retention_status(state: &Arc<AppState>) -> Result<serde_json::Value> {
    let limits = crate::settings::retention_limits(state).await?;
    let log = load_log(state).await;
    let active = state.retention.is_active();
    let next_due_at = if active {
        None
    } else {
        Some(next_due_at(&log, &limits.fingerprint(), crate::now_unix()))
    };
    Ok(serde_json::json!({
        "limits": limits_value(&limits),
        "active": active,
        "next_due_at": next_due_at,
        "runs": log.runs,
    }))
}

fn limits_value(limits: &crate::settings::RetentionLimits) -> serde_json::Value {
    let one = |limit: crate::settings::Limit| serde_json::json!({"days": limit.days, "source": limit.source.as_str()});
    serde_json::json!({
        "usage": one(limits.usage),
        "attempts": one(limits.attempts),
        "captures": one(limits.captures),
        "audit": one(limits.audit),
        "system_logs": one(limits.system_logs),
    })
}

async fn admit(state: &Arc<AppState>) -> std::result::Result<Running<'_>, StartError> {
    if state.retention.stopping() {
        return Err(StartError::Stopping);
    }
    let Some(gate) = state.retention.begin() else {
        return Err(StartError::Busy);
    };
    if !state.is_leader(LEASE, LEASE_TTL).await {
        return Err(StartError::NotLeader);
    }
    Ok(gate)
}

pub async fn sweep_now(state: &Arc<AppState>) -> std::result::Result<RetentionReport, StartError> {
    let gate = admit(state).await?;
    Ok(sweep(state, Trigger::Manual, gate).await)
}

async fn sweep<'a>(
    state: &'a Arc<AppState>,
    trigger: Trigger,
    gate: Running<'a>,
) -> RetentionReport {
    let started_at = crate::now_unix();
    let lease = Lease::start(state);
    let steps = sweep_steps(state, &lease).await;
    let run = Run {
        started_at,
        finished_at: crate::now_unix(),
        trigger,
        removed: steps.removed,
        errors: steps.errors,
    };
    persist_run(state, &run, steps.policy.as_deref()).await;
    drop(lease);
    release_lease(state).await;
    drop(gate);
    into_report(&run)
}

async fn sweep_steps(state: &Arc<AppState>, lease: &Lease) -> Steps {
    let now = crate::now_unix();
    let mut steps = Steps::default();
    let limits = match crate::settings::retention_limits(state).await {
        Ok(limits) => {
            steps.policy = Some(limits.fingerprint());
            Some(limits)
        }
        Err(error) => {
            tracing::warn!(%error, "retention settings unreadable; no age-based deletion ran");
            steps.errors.insert(
                "settings".to_string(),
                format!("the retention limits could not be read, so nothing was deleted by age: {error}"),
            );
            None
        }
    };
    let cutoff = |days: usize| {
        let days = i64::try_from(days).unwrap_or(i64::MAX);
        now.saturating_sub(days.saturating_mul(SECS_PER_DAY))
    };
    macro_rules! step {
        ($kind:literal, $label:literal, $work:expr) => {
            if steps.stopped || !steps.step(state, lease, $kind, $label, $work).await {
                return steps;
            }
        };
    }
    if let Some(limits) = &limits {
        if limits.usage.days > 0 {
            let usage_cutoff = cutoff(limits.usage.days);
            step!("usage", "usage rows", state.store.prune_usage(usage_cutoff));
            step!(
                "compression",
                "compression counters",
                state.store.prune_compression(usage_cutoff)
            );
            step!(
                "context",
                "context counters",
                state.store.prune_context(usage_cutoff)
            );
            step!(
                "doctor",
                "doctor runs",
                state.store.prune_doctor(usage_cutoff)
            );
        }
        if limits.attempts.days > 0 {
            step!(
                "attempts",
                "attempts",
                state.store.prune_attempts(cutoff(limits.attempts.days))
            );
        }
    }
    let capture_cutoff = limits
        .as_ref()
        .filter(|limits| limits.captures.days > 0)
        .map(|limits| cutoff(limits.captures.days));
    if steps.stopped
        || !steps
            .capture_step(state, lease, state.store.capture_sweep(capture_cutoff))
            .await
    {
        return steps;
    }
    if let Some(limits) = &limits {
        if limits.audit.days > 0 {
            step!(
                "audit",
                "audit events",
                state.store.prune_audit(cutoff(limits.audit.days))
            );
        }
        if limits.system_logs.days > 0 {
            let cutoff_ms = cutoff(limits.system_logs.days).saturating_mul(1000);
            step!("system_logs", "system log lines", async move {
                Ok::<usize, rrouter_core::Error>(crate::syslog::prune_older_than(cutoff_ms))
            });
        }
    }
    step!(
        "cache",
        "expired cache entries",
        state.store.prune_expired_cache(now)
    );
    step!(
        "sessions",
        "expired sessions",
        state.store.prune_sessions(now)
    );
    if let Err(e) = state.store.optimize().await {
        tracing::warn!(error = %e, "pragma optimize failed");
    }
    steps
}

async fn load_log(state: &Arc<AppState>) -> RunLog {
    match crate::settings::read_store_value(state, RETENTION_STATE_KEY).await {
        Ok(Some(raw)) => match serde_json::from_str::<RunLog>(&raw) {
            Ok(log) => log,
            Err(error) => {
                tracing::warn!(%error, "retention run log unreadable; starting a new one");
                RunLog::default()
            }
        },
        Ok(None) => RunLog::default(),
        Err(error) => {
            tracing::warn!(%error, "retention run log unreadable; starting a new one");
            RunLog::default()
        }
    }
}

async fn persist_run(state: &Arc<AppState>, run: &Run, policy: Option<&str>) {
    let mut log = load_log(state).await;
    log.record(run.clone(), policy);
    let raw = match serde_json::to_string(&log) {
        Ok(raw) => raw,
        Err(error) => {
            tracing::warn!(%error, "retention run log not serialized");
            return;
        }
    };
    if let Err(error) = crate::settings::write_store_value(state, RETENTION_STATE_KEY, &raw).await {
        tracing::warn!(%error, "retention run log not saved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(at: i64, trigger: Trigger) -> Run {
        Run {
            started_at: at,
            finished_at: at,
            trigger,
            removed: BTreeMap::new(),
            errors: BTreeMap::new(),
        }
    }

    fn failed(at: i64) -> Run {
        let mut run = run(at, Trigger::Automatic);
        run.errors.insert(
            "usage".to_string(),
            "could not delete usage rows".to_string(),
        );
        run
    }

    #[test]
    fn a_first_start_is_due_at_once() {
        let log = RunLog::default();
        assert!(is_due(&log, "30/30/30/30/0", 1000));
        assert_eq!(next_due_at(&log, "30/30/30/30/0", 1000), 1000);
    }

    #[test]
    fn a_successful_run_is_due_a_day_later_across_a_restart() {
        let mut log = RunLog::default();
        log.record(run(5_000, Trigger::Automatic), Some("30/30/30/30/0"));
        let after_restart = serde_json::from_str::<RunLog>(&serde_json::to_string(&log).unwrap())
            .expect("the log survives the process");
        assert!(!is_due(&after_restart, "30/30/30/30/0", 5_000 + 3_600));
        assert_eq!(
            next_due_at(&after_restart, "30/30/30/30/0", 5_000 + 3_600),
            5_000 + SWEEP_PERIOD
        );
        assert!(is_due(
            &after_restart,
            "30/30/30/30/0",
            5_000 + SWEEP_PERIOD
        ));
    }

    #[test]
    fn a_new_limit_is_due_now() {
        let mut log = RunLog::default();
        log.record(run(5_000, Trigger::Automatic), Some("30/30/30/30/0"));
        assert!(
            !is_due(&log, "30/30/30/30/0", 5_001),
            "the same limits wait"
        );
        assert!(
            is_due(&log, "10/10/10/10/0", 5_001),
            "a new limit is due now"
        );
        assert_eq!(next_due_at(&log, "10/10/10/10/0", 5_001), 5_001);
    }

    #[test]
    fn a_failure_is_retried_with_back_off_not_a_day_later() {
        let mut log = RunLog::default();
        log.record(failed(5_000), Some("30/30/30/30/0"));
        assert_eq!(next_due_at(&log, "30/30/30/30/0", 5_000), 5_300);
        assert!(!is_due(&log, "30/30/30/30/0", 5_200));
        assert!(is_due(&log, "30/30/30/30/0", 5_300));
        log.record(failed(5_300), Some("30/30/30/30/0"));
        assert_eq!(next_due_at(&log, "30/30/30/30/0", 5_300), 5_900);
        for at in [0, 1, 2, 3, 4, 5, 9] {
            log.record(failed(5_900 + at), Some("30/30/30/30/0"));
        }
        assert_eq!(next_due_at(&log, "30/30/30/30/0", 0), 5_900 + 9 + RETRY_MAX);
    }

    #[test]
    fn history_keeps_the_twenty_newest_runs_newest_first() {
        let mut log = RunLog::default();
        for at in 1..=25 {
            log.record(run(at, Trigger::Manual), Some("30/30/30/30/0"));
        }
        assert_eq!(log.runs.len(), KEEP_RUNS);
        assert_eq!(log.runs[0].finished_at, 25);
        assert_eq!(log.runs[KEEP_RUNS - 1].finished_at, 6);
    }

    #[test]
    fn a_failed_run_keeps_the_previous_policy_and_the_last_success() {
        let mut log = RunLog::default();
        log.record(run(5_000, Trigger::Automatic), Some("30/30/30/30/0"));
        log.record(failed(6_000), Some("10/10/10/10/0"));
        assert_eq!(log.last_success_at, Some(5_000));
        assert_eq!(log.policy.as_deref(), Some("30/30/30/30/0"));
        assert_eq!(log.consecutive_failures, 1);
        assert!(is_due(&log, "10/10/10/10/0", 6_300));
    }

    #[test]
    fn a_report_carries_each_kind_and_its_errors() {
        let mut run = run(5_000, Trigger::Manual);
        run.removed.insert("usage".to_string(), 7);
        run.removed.insert("cache".to_string(), 2);
        run.errors.insert(
            "audit".to_string(),
            "could not delete audit events".to_string(),
        );
        let report = into_report(&run);
        assert_eq!(report.usage, 7);
        assert_eq!(report.cache, 2);
        assert_eq!(report.attempts, 0);
        assert_eq!(
            report.errors.get("audit").map(String::as_str),
            Some("could not delete audit events")
        );
    }
}
