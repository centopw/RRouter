use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use rrouter_store::{
    BudgetWindow, ModelRow, SemanticCacheEntry, SemanticCacheScope, Store, UsageAttributionQuery,
    UsageQuery, UsageRecord, UserRole, SEMANTIC_BODY_FORMAT_CANONICAL,
};
use tokio::runtime::Runtime;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rrouter-pool-{tag}-{}-{n}", std::process::id()));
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

const SEED_CONNECTION: &str = "8c9f0f2e-4a1b-4c3d-9e8f-1a2b3c4d5e6f";

static RT: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
});
static HEAVY_TEST_LOCK: Mutex<()> = Mutex::new(());

fn rt() -> &'static Runtime {
    &RT
}

fn seed_usage(path: &Path, key_id: Uuid, rows: u64) {
    let conn = rusqlite::Connection::open(path).expect("open for seed");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn.execute_batch("BEGIN IMMEDIATE")
        .expect("begin seed transaction");
    {
        let mut stmt = conn
            .prepare(
                "INSERT INTO usage (ts, provider, model, connection_id, key_id, input_tokens, \
                 output_tokens, status) VALUES (1, 'seed', 'seed', ?1, ?2, 1, 1, 200)",
            )
            .expect("prepare seed");
        for _ in 0..rows {
            stmt.execute([SEED_CONNECTION.to_string(), key_id.to_string()])
                .expect("seed row");
        }
    }
    conn.execute_batch("COMMIT").expect("commit seed");
}

fn model_row() -> ModelRow {
    ModelRow {
        provider: "pool-test".into(),
        model: "pool-model".into(),
        display: None,
        context: Some(8192),
        max_output: None,
        caps: serde_json::json!({}),
        cost: None,
        source: "manual".into(),
        updated_at: 1,
    }
}

#[test]
fn pool_size_is_configurable_and_zero_disables_it() {
    let dir = TempDir::new("size");
    let store = Store::open_with_readers(&dir.db(), None, 3).expect("open");
    assert_eq!(store.read_pool_size(), 3);
    drop(store);

    let single = Store::open_with_readers(&dir.db(), None, 0).expect("open");
    assert_eq!(single.read_pool_size(), 0);
}

#[test]
fn in_memory_store_falls_back_to_the_single_connection() {
    let store = Store::open_in_memory().expect("open");
    assert_eq!(store.read_pool_size(), 0);
    let (plaintext, key) = rt()
        .block_on(store.create_api_key(Some("mem")))
        .expect("key");
    let found = rt()
        .block_on(store.verify_api_key(&plaintext))
        .expect("verify")
        .expect("present");
    assert_eq!(found.id, key.id);
    assert!(rt()
        .block_on(store.verify_api_key("sk-rr-nope"))
        .expect("verify")
        .is_none());
}

#[test]
fn reads_observe_committed_writes() {
    let dir = TempDir::new("visibility");
    let store = Store::open_with_readers(&dir.db(), None, 4).expect("open");
    let (plaintext, key) = rt()
        .block_on(store.create_api_key(Some("visible")))
        .expect("key");
    let verified = rt()
        .block_on(store.verify_api_key(&plaintext))
        .expect("verify")
        .expect("key present on a pooled reader");
    assert_eq!(verified.id, key.id);

    rt().block_on(store.upsert_model(&model_row()))
        .expect("model");
    let models = rt().block_on(store.list_models()).expect("models");
    assert!(models.iter().any(|row| row.model == "pool-model"));

    rt().block_on(store.upsert_alias("fast", "pool-test/pool-model"))
        .expect("alias");
    assert_eq!(
        rt().block_on(store.alias_target("fast"))
            .expect("alias read"),
        Some("pool-test/pool-model".to_string())
    );

    rt().block_on(store.record_usage(&UsageRecord {
        ts: 1,
        provider: "pool-test".into(),
        model: "pool-model".into(),
        key_id: Some(key.id),
        input_tokens: 7,
        output_tokens: 5,
        status: 200,
        ..UsageRecord::default()
    }))
    .expect("usage");
    rt().block_on(store.drain()).expect("drain");
    assert_eq!(
        rt().block_on(store.api_key_spend(key.id, None))
            .expect("spend"),
        12
    );
}

fn elapsed_for(store: &Store, key_id: Uuid, tasks: usize) -> Duration {
    let start = Instant::now();
    rt().block_on(async {
        let mut handles = Vec::with_capacity(tasks);
        for _ in 0..tasks {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                store.api_key_spend(key_id, None).await.expect("spend")
            }));
        }
        for handle in handles {
            handle.await.expect("join");
        }
    });
    start.elapsed()
}

fn best_elapsed(store: &Store, key_id: Uuid, tasks: usize, rounds: usize) -> Duration {
    (0..rounds)
        .map(|_| elapsed_for(store, key_id, tasks))
        .min()
        .expect("at least one round")
}

#[test]
fn concurrent_reads_overlap_across_the_pool() {
    let _guard = HEAVY_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let pooled_dir = TempDir::new("pooled");
    let serial_dir = TempDir::new("serial");
    let pooled = Store::open_with_readers(&pooled_dir.db(), None, 4).expect("open pooled");
    let serial = Store::open_with_readers(&serial_dir.db(), None, 1).expect("open serial");
    let (_, pooled_key) = rt()
        .block_on(pooled.create_api_key(Some("pool")))
        .expect("key");
    let (_, serial_key) = rt()
        .block_on(serial.create_api_key(Some("serial")))
        .expect("key");
    seed_usage(&pooled_dir.db(), pooled_key.id, 120_000);
    seed_usage(&serial_dir.db(), serial_key.id, 120_000);

    rt().block_on(pooled.api_key_spend(pooled_key.id, None))
        .expect("warm pooled");
    rt().block_on(serial.api_key_spend(serial_key.id, None))
        .expect("warm serial");

    let pooled_four = best_elapsed(&pooled, pooled_key.id, 4, 3);
    let serial_four = best_elapsed(&serial, serial_key.id, 4, 3);

    assert!(
        pooled_four * 4 < serial_four * 3,
        "four reads did not overlap on a four-connection pool: {pooled_four:?} vs \
         one-connection {serial_four:?}"
    );
}

#[test]
fn reads_complete_while_a_writer_holds_its_transaction() {
    let dir = TempDir::new("held");
    let store = Store::open_with_readers(&dir.db(), None, 4).expect("open");
    let (plaintext, _) = rt()
        .block_on(store.create_api_key(Some("held")))
        .expect("key");

    let held = rusqlite::Connection::open(dir.db()).expect("open writer");
    held.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    held.execute_batch(
        "BEGIN IMMEDIATE; INSERT INTO disabled_models (model) VALUES ('held-write');",
    )
    .expect("hold write lock");

    let start = Instant::now();
    rt().block_on(async {
        for _ in 0..25 {
            store.verify_api_key(&plaintext).await.expect("verify");
            store.list_models().await.expect("models");
        }
    });
    let elapsed = start.elapsed();
    held.execute_batch("ROLLBACK").expect("release");
    assert!(
        elapsed < Duration::from_secs(2),
        "reads waited on the held write transaction: {elapsed:?}"
    );
    assert!(rt().block_on(store.list_models()).is_ok());
}

#[test]
fn grouped_usage_reads_over_a_large_range_keep_temp_storage_in_memory() {
    let _guard = HEAVY_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = TempDir::new("groupby");
    let store = Store::open_with_readers(&dir.db(), None, 2).expect("open");
    let (_, key) = rt()
        .block_on(store.create_api_key(Some("group")))
        .expect("key");
    seed_usage(&dir.db(), key.id, 200_000);

    let summaries = rt().block_on(store.usage_summary(None)).expect("summary");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].requests, 200_000);
    assert_eq!(summaries[0].input_tokens, 200_000);

    let by_connection = rt()
        .block_on(store.account_usage_by_connection(None))
        .expect("usage");
    let connection = Uuid::parse_str(SEED_CONNECTION).expect("uuid");
    assert_eq!(
        by_connection
            .get(&connection)
            .expect("grouped row")
            .requests,
        200_000
    );
}

#[test]
fn hot_cache_session_and_usage_reads_complete_while_writer_holds_lock() {
    let dir = TempDir::new("held-hot");
    let store = Store::open_with_readers(&dir.db(), None, 4).expect("open");
    let (_, key) = rt()
        .block_on(store.create_api_key(Some("held-hot")))
        .expect("key");
    let team = rt()
        .block_on(store.create_team("eng", 0, 0, BudgetWindow::Monthly))
        .expect("team");
    let user = rt()
        .block_on(store.create_user(
            "Alice",
            "alice@example.com",
            "password-hash",
            UserRole::Admin,
            true,
        ))
        .expect("user");
    rt().block_on(store.create_session("tok-hash", user.id, 10_000, false, None, None))
        .expect("session");
    rt().block_on(store.cache_put("cache-k", "{\"ok\":true}", 100, 10_000, 64))
        .expect("cache_put");
    rt().block_on(store.semantic_cache_put(
        &SemanticCacheEntry {
            prompt_hash: "p1".into(),
            embedding_model: "emb".into(),
            provider: "seed".into(),
            model: "seed".into(),
            scope_key: "scope-1".into(),
            constraint_hash: "c1".into(),
            body_format: SEMANTIC_BODY_FORMAT_CANONICAL.into(),
            embedding: vec![0, 0, 128, 63],
            body: "{\"ok\":true}".into(),
            created_at: 100,
            expires_at: 10_000,
        },
        64,
    ))
    .expect("semantic_cache_put");
    seed_usage(&dir.db(), key.id, 1_000);

    let held = rusqlite::Connection::open(dir.db()).expect("open writer");
    held.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    held.execute_batch(
        "BEGIN IMMEDIATE; INSERT INTO disabled_models (model) VALUES ('held-hot-write');",
    )
    .expect("hold write lock");

    let blocked_writer = {
        let store = store.clone();
        rt().spawn(async move { store.upsert_alias("blocked-alias", "seed/seed").await })
    };
    std::thread::sleep(Duration::from_millis(100));

    let teams = [team.id];
    let query = UsageQuery {
        limit: 25,
        ..UsageQuery::default()
    };
    let attr = UsageAttributionQuery::default();
    let scope = SemanticCacheScope {
        embedding_model: "emb",
        provider: "seed",
        model: "seed",
        scope_key: "scope-1",
        constraint_hash: "c1",
    };

    let start = Instant::now();
    rt().block_on(async {
        assert_eq!(
            store.cache_get("cache-k", 200).await.expect("cache_get"),
            Some("{\"ok\":true}".to_string())
        );
        assert!(store
            .semantic_cache_has_live(&scope, 200)
            .await
            .expect("semantic_cache_has_live"));
        assert_eq!(
            store
                .semantic_cache_scan(&scope, 200, 10)
                .await
                .expect("semantic_cache_scan")
                .len(),
            1
        );
        assert_eq!(
            store
                .session_user("tok-hash", 200)
                .await
                .expect("session_user")
                .expect("user")
                .id,
            user.id
        );
        assert_eq!(
            store
                .recent_usage(&query)
                .await
                .expect("recent_usage")
                .len(),
            25
        );
        assert_eq!(
            store
                .usage_summary(None)
                .await
                .expect("usage_summary")
                .len(),
            1
        );
        assert!(store.usage_attribution(&attr, None).await.is_ok());
        assert_eq!(
            store.usage_series(0, 60).await.expect("usage_series").len(),
            1
        );
        assert_eq!(
            store
                .usage_series_by_model(0, 60)
                .await
                .expect("usage_series_by_model")
                .len(),
            1
        );
        assert!(store
            .recent_usage_in_teams(&query, Some(&teams))
            .await
            .is_ok());
        assert!(store
            .usage_summary_in_teams(None, Some(&teams))
            .await
            .is_ok());
        assert!(store
            .unrouted_reasons_in_teams(None, Some(&teams))
            .await
            .is_ok());
        assert_eq!(
            store
                .usage_summary_by_connection(None, None)
                .await
                .expect("usage_summary_by_connection")
                .len(),
            1
        );
        assert!(store
            .usage_series_in_teams(0, 60, Some(&teams), None)
            .await
            .is_ok());
        assert!(store
            .usage_series_by_model_in_teams(0, 60, Some(&teams), None)
            .await
            .is_ok());
    });
    let elapsed = start.elapsed();

    held.execute_batch("ROLLBACK").expect("release");
    rt().block_on(blocked_writer)
        .expect("join writer")
        .expect("writer succeeded after rollback");

    assert!(
        elapsed < Duration::from_secs(2),
        "hot reads waited on the held write mutex: {elapsed:?}"
    );
}

fn analytics_elapsed_for(store: &Store, tasks: usize) -> Duration {
    let start = Instant::now();
    rt().block_on(async {
        let mut handles = Vec::with_capacity(tasks);
        for _ in 0..tasks {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                let query = UsageQuery {
                    limit: 50,
                    ..UsageQuery::default()
                };
                store.usage_summary(None).await.expect("summary");
                store
                    .recent_usage_in_teams(&query, None)
                    .await
                    .expect("recent_in_teams");
            }));
        }
        for handle in handles {
            handle.await.expect("join");
        }
    });
    start.elapsed()
}

fn best_analytics_elapsed(store: &Store, tasks: usize, rounds: usize) -> Duration {
    (0..rounds)
        .map(|_| analytics_elapsed_for(store, tasks))
        .min()
        .expect("at least one round")
}

#[test]
fn usage_analytics_reads_overlap_across_the_pool() {
    let _guard = HEAVY_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let pooled_dir = TempDir::new("analytics-pooled");
    let serial_dir = TempDir::new("analytics-serial");
    let pooled = Store::open_with_readers(&pooled_dir.db(), None, 4).expect("open pooled");
    let serial = Store::open_with_readers(&serial_dir.db(), None, 1).expect("open serial");
    let (_, pooled_key) = rt()
        .block_on(pooled.create_api_key(Some("pool")))
        .expect("key");
    let (_, serial_key) = rt()
        .block_on(serial.create_api_key(Some("serial")))
        .expect("key");
    seed_usage(&pooled_dir.db(), pooled_key.id, 120_000);
    seed_usage(&serial_dir.db(), serial_key.id, 120_000);

    rt().block_on(pooled.usage_summary(None))
        .expect("warm pooled");
    rt().block_on(serial.usage_summary(None))
        .expect("warm serial");

    let pooled_four = best_analytics_elapsed(&pooled, 4, 3);
    let serial_four = best_analytics_elapsed(&serial, 4, 3);

    assert!(
        pooled_four * 4 < serial_four * 3,
        "four usage analytics reads did not overlap on a four-connection pool: {pooled_four:?} vs \
         one-connection {serial_four:?}"
    );
}

#[test]
fn concurrent_usage_analytics_do_not_stall_writer_queue() {
    let _guard = HEAVY_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = TempDir::new("writer-throughput");
    let store = Store::open_with_readers(&dir.db(), None, 4).expect("open");
    let (_, key) = rt()
        .block_on(store.create_api_key(Some("throughput")))
        .expect("key");
    let user = rt()
        .block_on(store.create_user(
            "Bob",
            "bob@example.com",
            "password-hash",
            UserRole::Member,
            false,
        ))
        .expect("user");
    rt().block_on(store.create_session("bench-tok", user.id, 10_000, false, None, None))
        .expect("session");
    rt().block_on(store.cache_put("bench-k", "{\"ok\":true}", 100, 10_000, 64))
        .expect("cache_put");
    seed_usage(&dir.db(), key.id, 200_000);

    rt().block_on(store.usage_summary(None)).expect("warm");

    let start = Instant::now();
    rt().block_on(async {
        let mut handles = Vec::new();
        for _ in 0..4 {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                let summary = store.usage_summary(None).await.expect("summary");
                assert!(!summary.is_empty());
                let series = store.usage_series(0, 60).await.expect("series");
                assert!(!series.is_empty());
            }));
        }
        {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                for _ in 0..50 {
                    assert!(store
                        .cache_get("bench-k", 200)
                        .await
                        .expect("cache_get")
                        .is_some());
                    assert!(store
                        .session_user("bench-tok", 200)
                        .await
                        .expect("session_user")
                        .is_some());
                }
            }));
        }
        for i in 0..1_000_i64 {
            let queued = store.try_queue_usage(&UsageRecord {
                ts: 100 + i,
                provider: "seed".into(),
                model: "seed".into(),
                key_id: Some(key.id),
                input_tokens: 1,
                output_tokens: 1,
                status: 200,
                ..UsageRecord::default()
            });
            assert!(queued, "try_queue_usage dropped row {i}");
        }
        for handle in handles {
            handle.await.expect("join");
        }
        store.drain().await.expect("drain");
    });
    let elapsed = start.elapsed();
    let rejected = store.writer_rejected();
    eprintln!("read_pool_harness elapsed={elapsed:?} writer_rejected={rejected}");
    assert_eq!(rejected, 0);
}

#[test]
fn in_memory_store_runs_cache_session_and_usage_reads() {
    let store = Store::open_in_memory().expect("open");
    assert_eq!(store.read_pool_size(), 0);
    let user = rt()
        .block_on(store.create_user(
            "Mem",
            "mem@example.com",
            "password-hash",
            UserRole::Admin,
            true,
        ))
        .expect("user");
    rt().block_on(store.create_session("mem-tok", user.id, 10_000, false, None, None))
        .expect("session");
    rt().block_on(store.cache_put("mem-k", "val", 100, 10_000, 16))
        .expect("cache_put");
    rt().block_on(store.semantic_cache_put(
        &SemanticCacheEntry {
            prompt_hash: "ph".into(),
            embedding_model: "emb".into(),
            provider: "p".into(),
            model: "m".into(),
            scope_key: "scope-mem".into(),
            constraint_hash: "c-mem".into(),
            body_format: SEMANTIC_BODY_FORMAT_CANONICAL.into(),
            embedding: vec![0, 0, 128, 63],
            body: "val".into(),
            created_at: 100,
            expires_at: 10_000,
        },
        16,
    ))
    .expect("semantic_cache_put");
    rt().block_on(store.record_usage(&UsageRecord {
        ts: 200,
        provider: "p".into(),
        model: "m".into(),
        input_tokens: 10,
        output_tokens: 5,
        status: 200,
        ..UsageRecord::default()
    }))
    .expect("usage");
    rt().block_on(store.drain()).expect("drain");

    let scope = SemanticCacheScope {
        embedding_model: "emb",
        provider: "p",
        model: "m",
        scope_key: "scope-mem",
        constraint_hash: "c-mem",
    };
    rt().block_on(async {
        assert_eq!(
            store.cache_get("mem-k", 200).await.expect("cache_get"),
            Some("val".to_string())
        );
        assert!(store
            .semantic_cache_has_live(&scope, 200)
            .await
            .expect("has_live"));
        assert_eq!(
            store
                .semantic_cache_scan(&scope, 200, 10)
                .await
                .expect("scan")
                .len(),
            1
        );
        assert_eq!(
            store
                .session_user("mem-tok", 200)
                .await
                .expect("session_user")
                .expect("user")
                .id,
            user.id
        );
        assert_eq!(store.usage_summary(None).await.expect("summary").len(), 1);
    });
}
