use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rrouter_core::{Error, Result};
use rusqlite::Connection as Sql;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::backend::{DbTx, PgPool};
use crate::migrations;
use crate::store::{
    insert_attempt_tx, insert_usage_tx, upsert_connection_latency_tx, AttemptRecord, UsageRecord,
};

pub(crate) const WRITER_QUEUE: usize = 4096;
const BATCH_MAX: usize = 256;

type Ack = oneshot::Sender<Result<()>>;

enum WriterTarget {
    Sqlite(Arc<Mutex<Sql>>),
    Postgres(Arc<PgPool>),
}

enum Op {
    Usage(Box<UsageRecord>, Option<Ack>),
    Attempt(Box<AttemptRecord>, Option<Ack>),
    ConnectionLatency(Uuid, u32, i64, Option<Ack>),
    CacheHit(String, i64),
    CacheExpire(String, i64),
    Flush(Ack),
}

pub(crate) struct Writer {
    tx: mpsc::Sender<Op>,
    rejected: AtomicU64,
    _thread: Joiner,
}

struct Joiner(Option<std::thread::JoinHandle<()>>);

impl Drop for Joiner {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

fn closed() -> Error {
    Error::Store("store writer stopped".into())
}

impl Writer {
    pub(crate) fn start(conn: Arc<Mutex<Sql>>, capacity: usize) -> Arc<Self> {
        Self::start_target(WriterTarget::Sqlite(conn), capacity)
    }

    pub(crate) fn start_postgres(pool: Arc<PgPool>, capacity: usize) -> Arc<Self> {
        Self::start_target(WriterTarget::Postgres(pool), capacity)
    }

    fn start_target(target: WriterTarget, capacity: usize) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let handle = std::thread::Builder::new()
            .name("rrouter-store-writer".into())
            .spawn(move || run(&target, rx))
            .expect("spawn store writer thread");
        Arc::new(Self {
            tx,
            rejected: AtomicU64::new(0),
            _thread: Joiner(Some(handle)),
        })
    }

    async fn roundtrip(&self, op: impl FnOnce(Ack) -> Op) -> Result<()> {
        let (ack, done) = oneshot::channel();
        self.tx.send(op(ack)).await.map_err(|_| closed())?;
        done.await.map_err(|_| closed())?
    }

    pub(crate) async fn usage(&self, r: &UsageRecord) -> Result<()> {
        let r = Box::new(r.clone());
        self.roundtrip(|ack| Op::Usage(r, Some(ack))).await
    }

    pub(crate) async fn attempt(&self, a: &AttemptRecord) -> Result<()> {
        let a = Box::new(a.clone());
        self.roundtrip(|ack| Op::Attempt(a, Some(ack))).await
    }

    pub(crate) async fn connection_latency(
        &self,
        id: Uuid,
        latency_ms: u32,
        ts: i64,
    ) -> Result<()> {
        self.roundtrip(|ack| Op::ConnectionLatency(id, latency_ms, ts, Some(ack)))
            .await
    }

    pub(crate) async fn drain(&self) -> Result<()> {
        self.roundtrip(Op::Flush).await
    }

    fn offer(&self, op: Op) -> bool {
        let sent = self.tx.try_send(op).is_ok();
        if !sent {
            self.rejected.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    pub(crate) fn try_usage(&self, r: &UsageRecord) -> bool {
        self.offer(Op::Usage(Box::new(r.clone()), None))
    }

    pub(crate) fn try_attempt(&self, a: &AttemptRecord) -> bool {
        self.offer(Op::Attempt(Box::new(a.clone()), None))
    }

    pub(crate) fn try_connection_latency(&self, id: Uuid, latency_ms: u32, ts: i64) -> bool {
        self.offer(Op::ConnectionLatency(id, latency_ms, ts, None))
    }

    pub(crate) fn cache_hit(&self, key: &str, created_at: i64) {
        let _ = self.tx.try_send(Op::CacheHit(key.to_string(), created_at));
    }

    pub(crate) fn cache_expire(&self, key: &str, now: i64) {
        let _ = self.tx.try_send(Op::CacheExpire(key.to_string(), now));
    }

    pub(crate) fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

fn run(target: &WriterTarget, mut rx: mpsc::Receiver<Op>) {
    let mut batch = Vec::with_capacity(BATCH_MAX);
    while let Some(first) = rx.blocking_recv() {
        batch.push(first);
        while batch.len() < BATCH_MAX {
            match rx.try_recv() {
                Ok(op) => batch.push(op),
                Err(_) => break,
            }
        }
        apply(target, std::mem::take(&mut batch));
    }
}

fn apply(target: &WriterTarget, batch: Vec<Op>) {
    let mut acks: Vec<(Ack, Result<()>)> = Vec::new();
    let committed = match target {
        WriterTarget::Sqlite(conn) => {
            let mut guard = conn.lock().unwrap_or_else(|p| p.into_inner());
            let res = match guard.transaction() {
                Err(e) => Err(migrations::db_err(e)),
                Ok(tx) => {
                    let mut db_tx = DbTx::Sqlite(tx);
                    apply_ops(&mut db_tx, batch, &mut acks);
                    db_tx.commit()
                }
            };
            res
        }
        WriterTarget::Postgres(pool) => match pool.lease() {
            Err(e) => Err(e),
            Ok(mut client) => {
                let res = match client.transaction() {
                    Err(e) => Err(e),
                    Ok(tx) => {
                        let mut db_tx = DbTx::Postgres(tx);
                        apply_ops(&mut db_tx, batch, &mut acks);
                        db_tx.commit()
                    }
                };
                res
            }
        },
    };
    for (ack, result) in acks {
        let result = match (&committed, result) {
            (Err(e), Ok(())) => Err(Error::Store(format!("batch commit failed: {e}"))),
            (_, result) => result,
        };
        let _ = ack.send(result);
    }
}

fn apply_ops(tx: &mut DbTx<'_>, batch: Vec<Op>, acks: &mut Vec<(Ack, Result<()>)>) {
    for op in batch {
        match op {
            Op::Usage(r, ack) => settle(acks, ack, insert_usage_tx(tx, &r)),
            Op::Attempt(a, ack) => settle(acks, ack, insert_attempt_tx(tx, &a)),
            Op::ConnectionLatency(id, latency_ms, ts, ack) => settle(
                acks,
                ack,
                upsert_connection_latency_tx(tx, id, latency_ms, ts),
            ),
            Op::CacheHit(key, created_at) => best_effort(tx.execute(
                "UPDATE response_cache SET hits = hits + 1 \
                 WHERE key = ?1 AND created_at = ?2",
                crate::db_params![key, created_at],
            )),
            Op::CacheExpire(key, now) => best_effort(tx.execute(
                "DELETE FROM response_cache WHERE key = ?1 AND expires_at <= ?2",
                crate::db_params![key, now],
            )),
            Op::Flush(ack) => acks.push((ack, Ok(()))),
        }
    }
}

fn settle(acks: &mut Vec<(Ack, Result<()>)>, ack: Option<Ack>, result: Result<()>) {
    match ack {
        Some(ack) => acks.push((ack, result)),
        None => {
            if let Err(e) = result {
                tracing::warn!(error = %e, "queued store write failed");
            }
        }
    }
}

fn best_effort(result: Result<usize>) {
    if let Err(e) = result {
        tracing::warn!(error = %e, "queued cache write failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::time::Duration;

    fn usage(i: i64) -> UsageRecord {
        UsageRecord {
            ts: i,
            request_id: Some(uuid::Uuid::new_v4()),
            provider: "p".into(),
            model: "m".into(),
            status: 200,
            ..Default::default()
        }
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .conn()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drain_flushes_every_queued_row() {
        let store = Store::open_in_memory().unwrap();
        for i in 0..1000 {
            assert!(store.try_queue_usage(&usage(i)));
        }
        store.drain().await.unwrap();
        assert_eq!(count(&store, "usage"), 1000);
        assert_eq!(store.writer_rejected(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rows_survive_dropping_the_store() {
        let dir = std::env::temp_dir().join(format!("rrouter-writer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.sqlite");
        let key = Some("00".repeat(32));
        let store = Store::open(&path, key.clone()).unwrap();
        for i in 0..500 {
            assert!(store.try_queue_usage(&usage(i)));
        }
        drop(store);
        let again = Store::open(&path, key).unwrap();
        assert_eq!(count(&again, "usage"), 500);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_queue_rejects_then_backpressures_without_losing_accepted_rows() {
        let store = Store::open_in_memory_with_queue(4).unwrap();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let (release, is_released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let store = store.clone();
            move || {
                let _guard = store.conn();
                ready.send(()).unwrap();
                let _ = is_released.recv();
            }
        });
        is_ready.recv().unwrap();
        let mut accepted = 0;
        let mut rejected = 0;
        for i in 0..50 {
            if store.try_queue_usage(&usage(i)) {
                accepted += 1;
            } else {
                rejected += 1;
            }
        }
        assert!((4..50).contains(&accepted), "accepted {accepted}");
        assert_eq!(store.writer_rejected(), rejected);

        let blocked = {
            let store = store.clone();
            tokio::spawn(async move { store.record_usage(&usage(999)).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!blocked.is_finished(), "record_usage must wait for room");

        release.send(()).unwrap();
        holder.join().unwrap();
        blocked.await.unwrap().unwrap();
        store.drain().await.unwrap();
        assert_eq!(count(&store, "usage"), accepted + 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attempts_and_usage_share_one_ordered_writer() {
        let store = Store::open_in_memory().unwrap();
        let id = uuid::Uuid::new_v4();
        let attempt = AttemptRecord {
            id: None,
            request_id: id,
            ts: 1,
            attempt: 1,
            provider: "p".into(),
            model: "m".into(),
            connection_id: None,
            status: 200,
            error: None,
            latency_ms: 5,
            key_id: None,
        };
        assert!(store.try_queue_attempt(&attempt));
        store.record_attempt(&attempt).await.unwrap();
        assert_eq!(store.attempts_for(id).await.unwrap().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_progress_while_a_long_prune_runs() {
        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 150000) \
                 INSERT INTO usage (ts, request_id, provider, model, status) \
                 SELECT i, 'r', 'p', 'm', 200 FROM n",
            )
            .unwrap();
        let pruning = {
            let store = store.clone();
            tokio::spawn(async move { store.prune_usage(i64::MAX).await })
        };
        let mut reads_during = 0;
        while !pruning.is_finished() {
            store.cache_get("k", 0).await.unwrap();
            if !pruning.is_finished() {
                reads_during += 1;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(pruning.await.unwrap().unwrap(), 150000);
        assert!(
            reads_during > 3,
            "only {reads_during} reads ran during the prune"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cache_hits_land_off_the_read_path_and_survive_drain() {
        let store = Store::open_in_memory().unwrap();
        store.cache_put("k", "body", 100, 10_000, 16).await.unwrap();
        let hits = || -> i64 {
            store
                .conn()
                .query_row("SELECT hits FROM response_cache WHERE key = 'k'", [], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(
            store.cache_get("k", 500).await.unwrap().as_deref(),
            Some("body")
        );
        let queued = hits();
        assert!(
            queued <= 1,
            "one cache hit was counted {queued} times before drain"
        );
        store.drain().await.unwrap();
        assert_eq!(hits(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_locked_connection_does_not_park_every_worker() {
        let store = Store::open_in_memory().unwrap();
        let held = std::thread::spawn({
            let store = store.clone();
            move || {
                let _guard = store.conn();
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut ticks = 0u32;
        let blocked = {
            let store = store.clone();
            tokio::spawn(async move { store.cache_get("k", 0).await })
        };
        while !blocked.is_finished() {
            ticks += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        held.join().unwrap();
        assert!(
            ticks > 5,
            "the runtime kept only {ticks} ticks while the mutex was held"
        );
        assert!(blocked.await.unwrap().unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connection_latency_batches_through_writer_and_counts_rejections() {
        let unblocked = Store::open_in_memory().unwrap();
        let batched_id = Uuid::new_v4();
        let mut expected_batched: Option<f64> = None;
        for i in 0u32..300 {
            let sample = 50 + (i % 40);
            assert!(unblocked.try_queue_connection_latency(batched_id, sample));
            expected_batched = Some(match expected_batched {
                None => f64::from(sample),
                Some(prev) => prev * 0.8 + f64::from(sample) * 0.2,
            });
        }
        unblocked.drain().await.unwrap();
        assert_eq!(unblocked.writer_rejected(), 0);
        let latencies = unblocked.connection_latencies().await.unwrap();
        let actual_batched = latencies.get(&batched_id).copied().unwrap();
        assert!(
            (actual_batched - expected_batched.unwrap()).abs() < 1e-9,
            "batched ewma {actual_batched} != {}",
            expected_batched.unwrap()
        );

        let store = Store::open_in_memory_with_queue(4).unwrap();
        let conn_id = Uuid::new_v4();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let (release, is_released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let store = store.clone();
            move || {
                let _guard = store.conn();
                ready.send(()).unwrap();
                let _ = is_released.recv();
            }
        });
        is_ready.recv().unwrap();

        let mut accepted = 0u64;
        let mut rejected = 0u64;
        let mut expected: Option<f64> = None;
        for i in 0u32..50 {
            let sample = 100 + i * 5;
            if store.try_queue_connection_latency(conn_id, sample) {
                accepted += 1;
                expected = Some(match expected {
                    None => f64::from(sample),
                    Some(prev) => prev * 0.8 + f64::from(sample) * 0.2,
                });
            } else {
                rejected += 1;
            }
        }
        assert!((4..50).contains(&accepted), "accepted {accepted}");
        assert_eq!(store.writer_rejected(), rejected);

        let blocked = {
            let store = store.clone();
            tokio::spawn(async move { store.record_connection_latency(conn_id, 500).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !blocked.is_finished(),
            "record_connection_latency must wait for writer room"
        );

        release.send(()).unwrap();
        holder.join().unwrap();
        blocked.await.unwrap().unwrap();
        store.drain().await.unwrap();

        let expected_final = expected.unwrap() * 0.8 + 500.0 * 0.2;
        let actual_final = store
            .connection_latencies()
            .await
            .unwrap()
            .get(&conn_id)
            .copied()
            .unwrap();
        assert!(
            (actual_final - expected_final).abs() < 1e-9,
            "final ewma {actual_final} != {expected_final}"
        );
    }
}
