mod api_keys;
mod cache;
mod catalog;
mod combos;
mod connections;
mod guardrails;
mod migrations;
mod quotas;
mod sessions;
mod teams;
mod templates;
mod usage;
mod usage_queries;

use rrouter_store::{Credentials, Store, UsageQuery};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;
use tokio::runtime::Runtime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rrouter-store-{tag}-{}-{n}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn db(&self) -> PathBuf {
        self.0.join("rrouter.db")
    }

    fn store(&self) -> Store {
        Store::open(&self.db(), None).expect("open store")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

static RT: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
});

fn rt() -> &'static Runtime {
    &RT
}

fn creds(token: &str) -> Credentials {
    Credentials {
        access_token: Some(token.to_string()),
        ..Credentials::default()
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn query(limit: usize) -> UsageQuery {
    UsageQuery {
        limit,
        ..Default::default()
    }
}
