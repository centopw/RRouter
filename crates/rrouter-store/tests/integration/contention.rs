use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;

use rrouter_store::{AccountQuota, BudgetWindow, ModelRow, Store, UsageRecord};
use tokio::runtime::Runtime;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rrouter-contention-{tag}-{}-{n}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("rrouter.db")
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

fn model_row() -> ModelRow {
    ModelRow {
        provider: "contention".into(),
        model: "contention-model".into(),
        display: None,
        context: Some(8192),
        max_output: None,
        caps: serde_json::json!({}),
        cost: None,
        source: "manual".into(),
        updated_at: 1,
    }
}

fn quota() -> AccountQuota {
    AccountQuota {
        connection_id: Uuid::new_v4(),
        window: BudgetWindow::Daily,
        max_requests: 10,
        max_tokens: 1000,
        max_cost_micros: 0,
    }
}

fn usage(i: i64) -> UsageRecord {
    UsageRecord {
        ts: i,
        provider: "contention".into(),
        model: "contention-model".into(),
        status: 200,
        ..Default::default()
    }
}

#[test]
fn memstat_is_disabled_before_the_first_connection_opens() {
    let store = Store::open_in_memory().expect("store");
    assert!(
        rrouter_store::sqlite_memstatus_disabled(),
        "sqlite3_config(SQLITE_CONFIG_MEMSTATUS, 0) did not take effect"
    );

    let mut current = 0i64;
    let mut highwater = 0i64;
    let code = unsafe {
        rusqlite::ffi::sqlite3_status64(
            rusqlite::ffi::SQLITE_STATUS_MEMORY_USED,
            &mut current,
            &mut highwater,
            0,
        )
    };
    assert_eq!(code, rusqlite::ffi::SQLITE_OK);

    for i in 0..200 {
        rt().block_on(store.record_usage(&usage(i))).unwrap();
    }

    let mut after = 0i64;
    let mut after_highwater = 0i64;
    unsafe {
        rusqlite::ffi::sqlite3_status64(
            rusqlite::ffi::SQLITE_STATUS_MEMORY_USED,
            &mut after,
            &mut after_highwater,
            0,
        )
    };
    assert_eq!(current, after, "memory accounting still moves the counters");
    assert_eq!(after, 0);
}

#[test]
fn config_generation_bumps_on_config_writes_only() {
    let store = Store::open_in_memory().expect("store");
    let base = store.config_generation();

    rt().block_on(store.upsert_alias("fast", "openai/gpt-4.1"))
        .unwrap();
    let after_alias = store.config_generation();
    assert!(after_alias > base, "alias write did not bump");

    assert_eq!(
        store.clone().config_generation(),
        after_alias,
        "clones must share one counter"
    );

    rt().block_on(store.upsert_model(&model_row())).unwrap();
    let after_model = store.config_generation();
    assert!(after_model > after_alias, "model write did not bump");

    rt().block_on(store.set_disabled("contention-model", true))
        .unwrap();
    let after_disabled = store.config_generation();
    assert!(after_disabled > after_model, "disabled write did not bump");

    rt().block_on(store.set_account_quota(&quota())).unwrap();
    let after_quota = store.config_generation();
    assert!(after_quota > after_disabled, "quota write did not bump");

    rt().block_on(store.record_usage(&usage(1))).unwrap();
    rt().block_on(store.drain()).unwrap();
    assert_eq!(
        store.config_generation(),
        after_quota,
        "usage rows are not config"
    );

    rt().block_on(store.list_aliases()).unwrap();
    rt().block_on(store.model_costs("contention-model", &["contention"]))
        .unwrap();
    rt().block_on(store.disabled_models()).unwrap();
    rt().block_on(store.account_quotas()).unwrap();
    assert_eq!(
        store.config_generation(),
        after_quota,
        "reads must not bump the generation"
    );

    rt().block_on(store.delete_alias("fast")).unwrap();
    assert!(
        store.config_generation() > after_quota,
        "alias delete did not bump"
    );
}

#[test]
fn cached_reads_see_writes_that_land_after_the_statement_is_cached() {
    let dir = TempDir::new("cached-reads");
    let store = Store::open_with_readers(&dir.db(), None, 4).expect("open");
    assert_eq!(store.read_pool_size(), 4);

    rt().block_on(store.upsert_alias("fast", "openai/gpt-4.1"))
        .unwrap();
    assert_eq!(
        rt().block_on(store.alias_target("fast")).unwrap(),
        Some("openai/gpt-4.1".to_string())
    );

    rt().block_on(store.upsert_alias("fast", "anthropic/claude-sonnet-4"))
        .unwrap();
    assert_eq!(
        rt().block_on(store.alias_target("fast")).unwrap(),
        Some("anthropic/claude-sonnet-4".to_string())
    );

    let reader = store.clone();
    let handles: Vec<_> = (0..16)
        .map(|_| {
            let reader = reader.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    let target = rt().block_on(reader.alias_target("fast")).expect("read");
                    assert_eq!(target.as_deref(), Some("anthropic/claude-sonnet-4"));
                    let costs = rt()
                        .block_on(reader.model_costs("contention-model", &["contention"]))
                        .expect("costs");
                    assert!(costs.is_empty());
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("reader thread");
    }
}

#[test]
fn credential_cache_serves_repeated_loads_and_invalidates_on_merge_or_delete() {
    use rrouter_auth::{CredentialStore, Credentials};

    let store = Store::open_in_memory().expect("store");
    let conn = rt()
        .block_on(store.create_connection(
            "openai",
            "api_key",
            Credentials {
                api_key: Some("secret-v1".into()),
                ..Credentials::default()
            },
            Some("cred-cache"),
        ))
        .expect("create");

    let first = rt()
        .block_on(CredentialStore::load(&store, conn.id))
        .expect("load 1");
    assert_eq!(first.api_key.as_deref(), Some("secret-v1"));
    assert_eq!(store.credential_cache_loads(), 1);
    assert_eq!(store.credential_cache_hits(), 0);
    assert_eq!(store.credential_cache_len(), 1);

    for _ in 0..3 {
        let cached = rt()
            .block_on(CredentialStore::load(&store, conn.id))
            .expect("cached load");
        assert_eq!(cached.api_key.as_deref(), Some("secret-v1"));
    }
    assert_eq!(store.credential_cache_loads(), 1);
    assert_eq!(store.credential_cache_hits(), 3);

    rt().block_on(store.merge_credentials(
        conn.id,
        Credentials {
            api_key: Some("secret-v2".into()),
            ..Credentials::default()
        },
    ))
    .expect("merge");

    let updated = rt()
        .block_on(CredentialStore::load(&store, conn.id))
        .expect("load after merge");
    assert_eq!(updated.api_key.as_deref(), Some("secret-v2"));
    assert_eq!(store.credential_cache_loads(), 2);

    assert!(rt()
        .block_on(store.delete_connection(conn.id))
        .expect("delete"));
    assert_eq!(
        store.credential_cache_len(),
        0,
        "deleting a connection must evict its cached credentials"
    );
    let err = rt()
        .block_on(CredentialStore::load(&store, conn.id))
        .expect_err("deleted connection must not be served from cache");
    assert!(
        matches!(err, rrouter_core::Error::NotFound(_)),
        "expected NotFound, got {err:?}"
    );
}
