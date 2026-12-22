#![allow(dead_code)]

pub mod chaos;
pub mod gateway;

use std::future::Future;
use std::ops::Deref;
use std::path::{Path, PathBuf};

static SETTINGS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn lock_settings() -> tokio::sync::MutexGuard<'static, ()> {
    SETTINGS_LOCK.lock().await
}

const SPINS: usize = 5_000_000;

pub async fn settle<T, F, Fut>(what: &str, mut poll: F, mut done: impl FnMut(&T) -> bool) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = T>,
{
    let mut value = poll().await;
    for _ in 0..SPINS {
        if done(&value) {
            return value;
        }
        tokio::task::yield_now().await;
        value = poll().await;
    }
    panic!("{what} never settled");
}

pub async fn eventually<F, Fut>(what: &str, mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..SPINS {
        if ready().await {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("{what} never happened");
}

const BENCH_FAILURES: usize = 5;

const COOLDOWN_MARGIN: std::time::Duration = std::time::Duration::from_secs(1);

pub async fn past_breaker_cooldown(
    breaker: &rrouter_router::Breaker,
    connection: uuid::Uuid,
    model: &str,
) -> std::time::Instant {
    for _ in 0..BENCH_FAILURES {
        breaker.record_failure_for(connection, model, 500, None);
    }
    let wait = breaker
        .check_candidate(connection, model)
        .expect("the failures bench the candidate before the clock moves");
    tokio::time::pause();
    tokio::time::advance(wait + COOLDOWN_MARGIN).await;
    tokio::time::resume();
    assert!(
        breaker.check_candidate(connection, model).is_none(),
        "the cooldown elapsed, so the candidate is claimable again"
    );
    tokio::time::Instant::now().into_std()
}

pub async fn await_startup_sweeps(store: &rrouter_store::Store) {
    const SWEEPS: u64 = 3;
    for _ in 0..SPINS {
        let recorded = store.write_query_count();
        if recorded >= SWEEPS {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!(
        "startup sweeps (evals, probes, doctor fail_orphan_runs) never recorded all {SWEEPS} \
         writes; the writer queue never observed them"
    );
}

pub struct Gate {
    open: std::sync::atomic::AtomicBool,
    changed: tokio::sync::Notify,
}

impl Gate {
    pub fn new() -> Self {
        Self {
            open: std::sync::atomic::AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
        }
    }

    pub async fn pass(&self) {
        use std::sync::atomic::Ordering;
        if self.open.load(Ordering::SeqCst) {
            return;
        }
        loop {
            let changed = self.changed.notified();
            if self.open.load(Ordering::SeqCst) {
                return;
            }
            changed.await;
        }
    }

    pub fn open(&self) {
        self.open.store(true, std::sync::atomic::Ordering::SeqCst);
        self.changed.notify_waiters();
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

pub fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rrouter-{tag}-{}", uuid::Uuid::new_v4()))
}

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        Self::adopt(temp_path(tag))
    }

    pub fn adopt(path: PathBuf) -> Self {
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn purge(&self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        self.purge();
    }
}

#[cfg(test)]
mod tests {
    use super::TempDir;

    #[test]
    fn the_directory_exists_while_guarded_and_is_removed_on_drop() {
        let dir = TempDir::new("guard");
        let path = dir.path().to_path_buf();
        assert!(path.is_dir(), "{} must exist", path.display());
        std::fs::write(dir.join("rrouter.db"), b"x").expect("write");
        drop(dir);
        assert!(!path.exists(), "{} must be gone", path.display());
    }

    #[test]
    fn removing_twice_is_safe() {
        let dir = TempDir::new("guard");
        dir.purge();
        assert!(!dir.path().exists());
        dir.purge();
        drop(dir);
    }

    #[test]
    fn a_directory_that_vanished_before_drop_is_tolerated() {
        let dir = TempDir::new("guard");
        let path = dir.path().to_path_buf();
        std::fs::remove_dir_all(&path).expect("remove");
        drop(dir);
        assert!(!path.exists());
    }
}
