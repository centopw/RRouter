use super::catalog::SOURCE_SYNCED;
use super::models_dev::download_models_dev;
use super::upstream::refresh_and_sweep;
use crate::state::AppState;
use rrouter_core::Result;
use rrouter_store::{ModelRow, Store};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 6 * 60 * 60;

pub const MIN_SYNC_INTERVAL_SECS: u64 = 300;

pub const SYNC_INTERVAL_ENV: &str = "RROUTER_MODEL_SYNC_INTERVAL_SECS";

const SYNC_BOOT_DELAY_SECS: u64 = 60;

static LAST_SYNC_AT: AtomicI64 = AtomicI64::new(0);

static LAST_SYNC_MODELS: AtomicUsize = AtomicUsize::new(0);

static LAST_SYNC_PROVIDERS: AtomicUsize = AtomicUsize::new(0);

pub async fn sync(state: &AppState) -> Result<(usize, usize, i64)> {
    match replace_synced_rows(state).await {
        Ok((models, providers, at)) => {
            crate::metrics::model_sync_ok(models, providers);
            Ok((models, providers, at))
        }
        Err(error) => {
            crate::metrics::model_sync_error();
            Err(error)
        }
    }
}

async fn replace_synced_rows(state: &AppState) -> Result<(usize, usize, i64)> {
    let rows = download_models_dev(state).await?;
    let store: &Store = state.store.as_ref();
    store.clear_models_by_source(SOURCE_SYNCED).await?;
    for row in &rows {
        store.upsert_model(row).await?;
    }
    let stored = store.list_models().await?;
    let synced: Vec<&ModelRow> = stored
        .iter()
        .filter(|row| row.source == SOURCE_SYNCED)
        .collect();
    let providers = synced
        .iter()
        .map(|row| row.provider.as_str())
        .collect::<BTreeSet<&str>>()
        .len();
    state.planner.invalidate_models();
    let at = crate::now_unix();
    LAST_SYNC_AT.store(at, Ordering::Relaxed);
    LAST_SYNC_MODELS.store(synced.len(), Ordering::Relaxed);
    LAST_SYNC_PROVIDERS.store(providers, Ordering::Relaxed);
    Ok((synced.len(), providers, at))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncStatus {
    pub models: usize,
    pub providers: usize,
    pub synced_at: i64,
    pub interval_secs: u64,
}

pub fn last_sync() -> SyncStatus {
    SyncStatus {
        models: LAST_SYNC_MODELS.load(Ordering::Relaxed),
        providers: LAST_SYNC_PROVIDERS.load(Ordering::Relaxed),
        synced_at: LAST_SYNC_AT.load(Ordering::Relaxed),
        interval_secs: sync_interval_secs(),
    }
}

pub fn sync_interval_secs() -> u64 {
    parse_sync_interval(std::env::var(SYNC_INTERVAL_ENV).ok().as_deref())
        .map_or(0, |interval| interval.as_secs())
}

pub fn interval_problem() -> Option<String> {
    interval_decision(std::env::var(SYNC_INTERVAL_ENV).ok().as_deref()).1
}

pub(super) fn parse_sync_interval(raw: Option<&str>) -> Option<Duration> {
    interval_decision(raw).0
}

fn interval_decision(raw: Option<&str>) -> (Option<Duration>, Option<String>) {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return (Some(Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)), None);
    };
    let Ok(secs) = raw.parse::<u64>() else {
        return (
            Some(Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)),
            Some(format!(
                "{SYNC_INTERVAL_ENV}={raw:?} is not a whole number of seconds; the background \
                 model sync keeps the {DEFAULT_SYNC_INTERVAL_SECS}-second default instead (0 turns \
                 it off); example: {DEFAULT_SYNC_INTERVAL_SECS}"
            )),
        );
    };
    if secs == 0 {
        return (None, None);
    }
    let warning = (secs < MIN_SYNC_INTERVAL_SECS).then(|| {
        format!(
            "{SYNC_INTERVAL_ENV}={raw:?} is below the {MIN_SYNC_INTERVAL_SECS}-second floor; the \
             background model sync runs every {MIN_SYNC_INTERVAL_SECS} seconds instead; \
             example: {DEFAULT_SYNC_INTERVAL_SECS}"
        )
    });
    (
        Some(Duration::from_secs(secs.max(MIN_SYNC_INTERVAL_SECS))),
        warning,
    )
}

pub fn spawn_daily_sync(state: std::sync::Arc<AppState>) -> Option<tokio::task::JoinHandle<()>> {
    let Some(interval) = parse_sync_interval(std::env::var(SYNC_INTERVAL_ENV).ok().as_deref())
    else {
        tracing::info!(env = SYNC_INTERVAL_ENV, "background model sync disabled");
        return None;
    };
    Some(tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(SYNC_BOOT_DELAY_SECS)).await;
        loop {
            if state
                .is_leader("model_sync", Duration::from_secs(300))
                .await
            {
                match sync(&state).await {
                    Ok((models, providers, at)) => {
                        tracing::info!(models, providers, at, "models.dev synced")
                    }
                    Err(error) => tracing::warn!(%error, "models.dev sync failed"),
                }
                let summary = refresh_and_sweep(&state).await;
                tracing::info!(
                    providers = summary.providers_fetched,
                    models = summary.total_models,
                    errors = summary.errors.len(),
                    "upstream models refreshed and combo members swept"
                );
            }
            tokio::time::sleep(interval).await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        interval_decision, parse_sync_interval, DEFAULT_SYNC_INTERVAL_SECS, MIN_SYNC_INTERVAL_SECS,
    };

    #[test]
    fn a_bad_interval_says_what_runs_instead() {
        let (used, warning) = interval_decision(Some("1h"));
        assert_eq!(used.map(|d| d.as_secs()), Some(DEFAULT_SYNC_INTERVAL_SECS));
        let warning = warning.expect("a non-numeric value warns");
        assert!(
            warning.contains("RROUTER_MODEL_SYNC_INTERVAL_SECS"),
            "{warning}"
        );
        assert!(warning.contains("21600"), "{warning}");

        let (used, warning) = interval_decision(Some("100"));
        assert_eq!(used.map(|d| d.as_secs()), Some(MIN_SYNC_INTERVAL_SECS));
        assert!(warning
            .expect("a value under the floor warns")
            .contains("300"));

        assert_eq!(interval_decision(Some("0")), (None, None));
        assert_eq!(interval_decision(Some("21600")).1, None);
        assert_eq!(interval_decision(None).1, None);
    }

    #[test]
    fn sync_interval_defaults_to_six_hours_and_clamps_short_values() {
        assert_eq!(
            parse_sync_interval(None).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS)
        );
        assert_eq!(
            parse_sync_interval(Some("  ")).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS)
        );
        assert_eq!(
            parse_sync_interval(Some("21600")).map(|d| d.as_secs()),
            Some(21600)
        );
        assert_eq!(
            parse_sync_interval(Some("100")).map(|d| d.as_secs()),
            Some(MIN_SYNC_INTERVAL_SECS),
            "anything under five minutes is raised to the floor"
        );
        assert_eq!(
            parse_sync_interval(Some("0")),
            None,
            "zero disables the loop"
        );
        assert_eq!(
            parse_sync_interval(Some("soon")).map(|d| d.as_secs()),
            Some(DEFAULT_SYNC_INTERVAL_SECS),
            "an unparseable value falls back to the default"
        );
    }
}
