#![allow(dead_code)]

pub mod chaos;
pub mod gateway;

use std::ops::Deref;
use std::path::{Path, PathBuf};

static SETTINGS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn lock_settings() -> tokio::sync::MutexGuard<'static, ()> {
    SETTINGS_LOCK.lock().await
}

pub async fn await_startup_sweeps(store: &rrouter_store::Store) {
    const SWEEPS: u64 = 3;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let recorded = store.write_query_count();
        if recorded >= SWEEPS {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "startup sweeps (evals, probes, doctor fail_orphan_runs) recorded {recorded} of \
                 {SWEEPS} writes; the writer queue never observed all three"
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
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
