use std::sync::Arc;
use std::time::Duration;

use crate::state::AppState;

const FIRST_SWEEP_DELAY: Duration = Duration::from_secs(10);

const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

const SECS_PER_DAY: i64 = 86_400;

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

pub fn spawn_retention(state: &Arc<AppState>) {
    let state = Arc::clone(state);
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_SWEEP_DELAY).await;
        loop {
            if state.is_leader("retention", Duration::from_secs(300)).await {
                retention_sweep(&state).await;
            }
            tokio::time::sleep(SWEEP_INTERVAL).await;
        }
    });
}

pub async fn retention_sweep(state: &Arc<AppState>) -> RetentionReport {
    let now = crate::now_unix();
    let retention = match crate::settings::retention(state).await {
        Ok(retention) => retention,
        Err(e) => {
            tracing::warn!(error = %e, "retention settings unreadable; using the defaults");
            crate::settings::Retention {
                usage_days: state.config.load().usage_retention_days,
                attempts_days: state.config.load().usage_retention_days,
                captures_days: state.config.load().usage_retention_days,
                audit_days: state.config.load().usage_retention_days,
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
        report.usage = match state.store.prune_usage(usage_cutoff).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "usage retention delete failed");
                0
            }
        };
        report.compression = match state.store.prune_compression(usage_cutoff).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "compression retention delete failed");
                0
            }
        };
        report.context = match state.store.prune_context(usage_cutoff).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "context retention delete failed");
                0
            }
        };
        report.doctor = match state.store.prune_doctor(usage_cutoff).await {
            Ok(deleted) => deleted,
            Err(e) => {
                tracing::warn!(error = %e, "doctor retention delete failed");
                0
            }
        };
    }
    if retention.attempts_days > 0 {
        report.attempts = match state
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
        report.captures = match state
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
        report.audit = match state.store.prune_audit(cutoff(retention.audit_days)).await {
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
    report.cache = match state.store.prune_expired_cache(now).await {
        Ok(deleted) => deleted,
        Err(e) => {
            tracing::warn!(error = %e, "expired cache delete failed");
            0
        }
    };
    report.sessions = match state.store.prune_sessions(now).await {
        Ok(deleted) => deleted,
        Err(e) => {
            tracing::warn!(error = %e, "expired session delete failed");
            0
        }
    };
    if let Err(e) = state.store.optimize().await {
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
