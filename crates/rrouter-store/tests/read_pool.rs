use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use rrouter_store::{ModelRow, Store, UsageRecord};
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
        pooled_four * 2 < serial_four,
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
