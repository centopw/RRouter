use crate::backend::errors::db_err;
use crate::backend::read_pool::ReadPool;
use crate::backend::storage_stats::StorageStats;
use crate::backend::{ConnGuard, DbTx, DbValue, PgPool, StoreBackendKind};
use crate::db_params;
use crate::migrations::{postgres, sqlite};
use crate::store::api_keys::API_KEY_SECRET_HEX_LEN;
use crate::store::credentials::{Cipher, CredentialCache};
use crate::store::writer::{AttemptRecord, UsageRecord, Writer, WRITER_QUEUE};
use rrouter_auth::{CredentialStore, Credentials};
use rrouter_core::{Error, Result};
use rusqlite::{params, Connection as Sql};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(crate) use api_keys::hash_api_key;
pub use api_keys::{
    ApiKey, ApiKeyPatch, Guardrails, KeyKind, KeyModel, KeyScope, API_KEY_PREFIX, MAX_API_KEY_NAME,
};
pub use budgets::{
    window_reset, window_start, AccountQuota, AccountQuotaState, AccountUsage, BudgetScope,
    BudgetUtilisation, BudgetWindow, ExhaustedAccounts, QuotaPing, QuotaPingMode,
    MAX_QUOTA_PING_MODEL,
};
pub use cache::{
    cache_key, CacheEntry, SemanticCacheCandidate, SemanticCacheEntry, SemanticCacheHit,
    SemanticCacheScope, SEMANTIC_BODY_FORMAT_CANONICAL,
};
pub use captures::{CaptureRecord, CaptureSweep};
pub use combos::{Combo, ComboStrategy, ComboTier, MAX_COMBO_ROUTER_MODEL};
pub use connections::{Connection, ConnectionScope, MAX_CONNECTION_NAME};
pub use context::{
    ContextClientSummary, ContextClientUnused, ContextSnapshotRecord, ContextSnapshotRow,
    ContextSnapshotSummary, ContextToolGroupPricing, ContextToolGroupRecord, ContextToolGroupRow,
    ContextToolGroupSummary,
};
pub use doctor::{DoctorDismissal, DoctorFinding, DoctorRun, DoctorStart};
pub use models::{
    provider_model_list_key, FreeModeConfig, FreeModel, ModelAlias, ModelCost, ModelRow,
    ProviderModelList,
};
pub use providers::{LegacyCustomEndpoint, ProviderProfile};
pub use templates::{PromptTemplate, PromptTemplateVersion};
pub use usage::{
    CompressionEvent, CompressionSummary, StatusFilter, UsageAttributionQuery,
    UsageAttributionSummary, UsageBucket, UsageDimension, UsageModelBucket, UsageQuery,
    UsageSummary, UsageSummaryByConnection, MAX_ATTRIBUTION_ROWS,
};

mod api_keys;
mod budgets;
mod cache;
mod captures;
mod combos;
mod connections;
mod context;
pub(crate) mod credentials;
mod doctor;
mod models;
mod providers;
mod templates;
mod usage;
pub(crate) mod writer;

#[derive(Clone)]
enum StoreInner {
    Sqlite {
        conn: Arc<Mutex<Sql>>,
        readers: Option<Arc<ReadPool>>,
    },
    Postgres {
        pool: Arc<PgPool>,
    },
}

#[derive(Clone)]
pub struct Store {
    inner: StoreInner,
    cipher: Arc<Cipher>,
    writer: Arc<Writer>,
    config_generation: Arc<AtomicU64>,
    credentials: Arc<CredentialCache>,
    read_queries: Arc<AtomicU64>,
    write_queries: Arc<AtomicU64>,
    semantic_puts: Arc<AtomicU64>,
    capture_writes: Arc<tokio::sync::Semaphore>,
}

const CAPTURE_WRITE_PERMITS: usize = 2;

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("backend", &self.backend_kind())
            .finish_non_exhaustive()
    }
}

pub(crate) fn ensure_kv_table(store: &Store) -> Result<()> {
    if store.is_postgres() {
        return Ok(());
    }
    let mut conn = store.db_conn()?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS kv_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        db_params![],
    )?;
    Ok(())
}

impl Store {
    pub(crate) async fn capture_write_permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        self.capture_writes
            .acquire()
            .await
            .map_err(|_| Error::Store("capture write gate is closed".into()))
    }

    pub(crate) async fn write<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
    {
        self.write_queries.fetch_add(1, Ordering::Relaxed);
        let handle = self.clone();
        Self::finish(tokio::task::spawn_blocking(move || f(&handle)).await)
    }

    pub(crate) async fn read<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store, &mut ConnGuard<'_>) -> Result<T> + Send + 'static,
    {
        self.read_queries.fetch_add(1, Ordering::Relaxed);
        let handle = self.clone();
        Self::finish(
            tokio::task::spawn_blocking(move || {
                let mut conn = handle.read_conn()?;
                f(&handle, &mut conn)
            })
            .await,
        )
    }

    pub(crate) async fn write_async<T, F, Fut>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Store) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T>>,
    {
        let runtime = tokio::runtime::Handle::current();
        let handle = self.clone();
        Self::finish(tokio::task::spawn_blocking(move || runtime.block_on(f(handle))).await)
    }

    fn finish<T>(joined: std::result::Result<Result<T>, tokio::task::JoinError>) -> Result<T> {
        match joined {
            Ok(result) => result,
            Err(e) if e.is_panic() => Err(Error::Store("store task panicked".into())),
            Err(_) => Err(Error::Store("store task cancelled".into())),
        }
    }
    pub fn open(path: &Path, master_key: Option<String>) -> Result<Self> {
        Self::open_with_readers(path, master_key, default_read_pool_size())
    }

    pub fn open_with_readers(
        path: &Path,
        master_key: Option<String>,
        readers: usize,
    ) -> Result<Self> {
        let data_dir = data_dir_for(path)?;
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| Error::Store(format!("create data dir {}: {e}", data_dir.display())))?;
        let cipher = match master_key {
            Some(k) => Cipher::from_hex(&k)?,
            None => Cipher::load_or_create_file(&data_dir)?,
        };
        Self::open_with(path, cipher, readers)
    }

    pub fn open_postgres(
        url: &str,
        master_key: Option<String>,
        max_connections: usize,
    ) -> Result<Self> {
        let raw_key = master_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::Store(
                    "RROUTER_MASTER_KEY is required when using Postgres so every replica shares \
                     one credential encryption key"
                        .into(),
                )
            })?;
        let cipher = Cipher::from_hex(raw_key)?;
        let pool = PgPool::open(url, max_connections)?;
        {
            let mut client = pool.lease()?;
            client.with_client(postgres::migrate)?;
        }
        let writer = Writer::start_postgres(Arc::clone(&pool), WRITER_QUEUE);
        Ok(Self {
            inner: StoreInner::Postgres { pool },
            cipher: Arc::new(cipher),
            writer,
            config_generation: Arc::new(AtomicU64::new(0)),
            credentials: Arc::new(CredentialCache::default()),
            read_queries: Arc::new(AtomicU64::new(0)),
            write_queries: Arc::new(AtomicU64::new(0)),
            semantic_puts: Arc::new(AtomicU64::new(0)),
            capture_writes: Arc::new(tokio::sync::Semaphore::new(CAPTURE_WRITE_PERMITS)),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        crate::backend::read_pool::init_memstatus();
        let key =
            <aes_gcm::Aes256Gcm as aes_gcm::aead::KeyInit>::generate_key(&mut rand::rngs::OsRng);
        let cipher = Cipher::from_bytes(&key)?;
        let mut conn = Sql::open_in_memory().map_err(db_err)?;
        Self::configure(&conn)?;
        sqlite::migrate(&mut conn)?;
        Ok(Self::assemble(conn, cipher, WRITER_QUEUE, None))
    }

    fn assemble(conn: Sql, cipher: Cipher, queue: usize, readers: Option<Arc<ReadPool>>) -> Self {
        let conn = Arc::new(Mutex::new(conn));
        let writer = Writer::start(conn.clone(), queue);
        Self {
            inner: StoreInner::Sqlite { conn, readers },
            cipher: Arc::new(cipher),
            writer,
            config_generation: Arc::new(AtomicU64::new(0)),
            credentials: Arc::new(CredentialCache::default()),
            read_queries: Arc::new(AtomicU64::new(0)),
            write_queries: Arc::new(AtomicU64::new(0)),
            semantic_puts: Arc::new(AtomicU64::new(0)),
            capture_writes: Arc::new(tokio::sync::Semaphore::new(CAPTURE_WRITE_PERMITS)),
        }
    }

    #[cfg(test)]
    pub(crate) fn open_in_memory_with_queue(queue: usize) -> Result<Self> {
        crate::backend::read_pool::init_memstatus();
        let key =
            <aes_gcm::Aes256Gcm as aes_gcm::aead::KeyInit>::generate_key(&mut rand::rngs::OsRng);
        let cipher = Cipher::from_bytes(&key)?;
        let mut conn = Sql::open_in_memory().map_err(db_err)?;
        Self::configure(&conn)?;
        sqlite::migrate(&mut conn)?;
        Ok(Self::assemble(conn, cipher, queue, None))
    }

    fn open_with(path: &Path, cipher: Cipher, readers: usize) -> Result<Self> {
        crate::backend::read_pool::init_memstatus();
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Sql::open_with_flags(path, flags)
            .map_err(|e| Error::Store(format!("open database {}: {e}", path.display())))?;
        Self::configure(&conn)?;
        sqlite::migrate(&mut conn)?;
        let readers = match readers {
            0 => None,
            size => Some(ReadPool::open(path, size)?),
        };
        Ok(Self::assemble(conn, cipher, WRITER_QUEUE, readers))
    }

    pub fn is_postgres(&self) -> bool {
        matches!(self.inner, StoreInner::Postgres { .. })
    }

    pub fn backend_kind(&self) -> StoreBackendKind {
        match self.inner {
            StoreInner::Sqlite { .. } => StoreBackendKind::Sqlite,
            StoreInner::Postgres { .. } => StoreBackendKind::Postgres,
        }
    }

    pub fn read_pool_size(&self) -> usize {
        match &self.inner {
            StoreInner::Sqlite { readers, .. } => readers.as_ref().map_or(0, |pool| pool.size()),
            StoreInner::Postgres { pool } => pool.size(),
        }
    }

    pub fn config_generation(&self) -> u64 {
        self.config_generation.load(Ordering::Acquire)
    }

    pub fn read_query_count(&self) -> u64 {
        self.read_queries.load(Ordering::Relaxed)
    }

    pub fn read_peak_in_flight(&self) -> usize {
        match &self.inner {
            StoreInner::Sqlite { readers, .. } => {
                readers.as_ref().map_or(0, |pool| pool.peak_in_flight())
            }
            StoreInner::Postgres { pool } => pool.peak_in_flight(),
        }
    }

    pub fn write_query_count(&self) -> u64 {
        self.write_queries.load(Ordering::Relaxed)
    }

    pub async fn storage_stats(&self) -> Result<StorageStats> {
        if self.is_postgres() {
            self.read(move |_s, conn| crate::backend::storage_stats::postgres(conn))
                .await
        } else {
            let wal = self.sqlite_wal_path();
            let connections = Some(self.read_pool_size() as u64 + 1);
            self.read(move |_s, conn| crate::backend::storage_stats::sqlite(conn, wal, connections))
                .await
        }
    }

    fn sqlite_wal_path(&self) -> Option<std::path::PathBuf> {
        let path = self.conn().path().map(std::path::PathBuf::from)?;
        let mut name = path.file_name()?.to_os_string();
        name.push("-wal");
        Some(path.with_file_name(name))
    }

    pub fn lock_writer_for_test(&self) -> impl Drop + '_ {
        self.conn()
    }

    pub(crate) fn bump_config(&self) {
        self.config_generation.fetch_add(1, Ordering::Release);
    }

    fn configure(conn: &Sql) -> Result<()> {
        conn.set_prepared_statement_cache_capacity(crate::backend::read_pool::STATEMENT_CACHE);
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(db_err)?;
        conn.execute_batch(crate::backend::read_pool::CONNECTION_PRAGMAS)
            .map_err(db_err)
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Sql> {
        match &self.inner {
            StoreInner::Sqlite { conn, .. } => conn.lock().unwrap_or_else(|p| p.into_inner()),
            StoreInner::Postgres { .. } => {
                panic!("Store::conn() called on Postgres backend; use db_conn()")
            }
        }
    }

    pub(crate) fn db_conn(&self) -> Result<ConnGuard<'_>> {
        match &self.inner {
            StoreInner::Sqlite { conn, .. } => Ok(ConnGuard::Sqlite(
                conn.lock().unwrap_or_else(|p| p.into_inner()),
            )),
            StoreInner::Postgres { pool } => Ok(ConnGuard::Postgres(pool.lease()?)),
        }
    }

    pub(crate) fn read_conn(&self) -> Result<ConnGuard<'_>> {
        match &self.inner {
            StoreInner::Sqlite {
                readers: Some(pool),
                ..
            } => Ok(ConnGuard::SqliteRead(pool.lease())),
            StoreInner::Sqlite {
                conn,
                readers: None,
            } => Ok(ConnGuard::Sqlite(
                conn.lock().unwrap_or_else(|p| p.into_inner()),
            )),
            StoreInner::Postgres { pool } => Ok(ConnGuard::Postgres(pool.lease()?)),
        }
    }

    pub async fn get_kv_setting(&self, key: &str) -> Result<Option<String>> {
        let key_owned = key.to_string();
        self.write(move |s| {
            ensure_kv_table(s)?;
            let mut conn = s.read_conn()?;
            conn.query_optional(
                "SELECT value FROM kv_settings WHERE key = ?1",
                crate::db_params![key_owned],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn delete_kv_setting(&self, key: &str) -> Result<()> {
        let key_owned = key.to_string();
        self.write(move |s| {
            ensure_kv_table(s)?;
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM kv_settings WHERE key = ?1",
                crate::db_params![key_owned],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_kv_setting(&self, key: &str, value: &str) -> Result<()> {
        let key_owned = key.to_string();
        let value_owned = value.to_string();
        self.write(move |s| {
            ensure_kv_table(s)?;
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO kv_settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                crate::db_params![key_owned, value_owned],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn drain(&self) -> Result<()> {
        self.writer.drain().await
    }

    pub fn try_queue_usage(&self, r: &UsageRecord) -> bool {
        self.writer.try_usage(r)
    }

    pub fn try_queue_attempt(&self, a: &AttemptRecord) -> bool {
        self.writer.try_attempt(a)
    }

    pub fn try_queue_connection_latency(&self, id: Uuid, latency_ms: u32) -> bool {
        self.writer.try_connection_latency(id, latency_ms, now())
    }

    pub fn writer_rejected(&self) -> u64 {
        self.writer.rejected()
    }
}

impl CredentialStore for Store {
    fn load<'a>(
        &'a self,
        id: Uuid,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move { self.load_credentials(id).await })
    }

    fn merge<'a>(
        &'a self,
        id: Uuid,
        patch: Credentials,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move { Ok(self.merge_credentials(id, patch).await?.credentials) })
    }
}

pub fn zero_config_routing() -> serde_json::Value {
    serde_json::json!({
        "enabled": false,
        "fallback_on_quota": false,
        "per_account_rpm": null,
        "max_attempts": 8,
        "prefer": "spread",
        "disabled_models": [],
    })
}

const MAX_READERS: usize = 64;

pub fn parse_read_pool_size(raw: &str) -> std::result::Result<usize, String> {
    match raw.trim().parse::<usize>() {
        Ok(size) => Ok(size.min(MAX_READERS)),
        Err(_) => Err(format!(
            "RROUTER_STORE_READERS={raw:?} is not a whole number of read connections, 0 to \
             {MAX_READERS} (0 disables the read pool)"
        )),
    }
}

fn cpu_read_pool_size() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8)
}

pub fn default_read_pool_size() -> usize {
    match std::env::var("RROUTER_STORE_READERS") {
        Ok(raw) if !raw.trim().is_empty() => {
            parse_read_pool_size(&raw).unwrap_or_else(|_| cpu_read_pool_size())
        }
        _ => cpu_read_pool_size(),
    }
}

pub fn read_pool_size_problem() -> Option<String> {
    let raw = std::env::var("RROUTER_STORE_READERS").ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    let problem = parse_read_pool_size(&raw).err()?;
    Some(format!(
        "{problem}; rrouter opens {cpu} read connections instead, one per CPU core up to 8; \
         example: 8",
        cpu = cpu_read_pool_size()
    ))
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) const CAPTURE_LOCK: i64 = 7_276_757_465_722;
const ID_LOCK_BASE: i64 = 1 << 48;

pub(crate) fn lock_captures_shared(tx: &mut DbTx<'_>) -> Result<()> {
    lock_key(tx, "pg_advisory_xact_lock_shared")
}

pub(crate) fn lock_captures_exclusive(tx: &mut DbTx<'_>) -> Result<()> {
    lock_key(tx, "pg_advisory_xact_lock")
}

pub(crate) fn lock_request(tx: &mut DbTx<'_>, request_id: &str) -> Result<()> {
    if !tx.is_postgres() {
        return Ok(());
    }
    let digest = Sha256::digest(request_id.as_bytes());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    let key = ID_LOCK_BASE | (i64::from_be_bytes(head) & (ID_LOCK_BASE - 1));
    tx.query_all("SELECT pg_advisory_xact_lock(?1)", db_params![key], |_r| {
        Ok(())
    })?;
    Ok(())
}

fn lock_key(tx: &mut DbTx<'_>, function: &str) -> Result<()> {
    if !tx.is_postgres() {
        return Ok(());
    }
    tx.query_all(
        &format!("SELECT {function}(?1)"),
        db_params![CAPTURE_LOCK],
        |_r| Ok(()),
    )?;
    Ok(())
}

fn data_dir_for(path: &Path) -> Result<PathBuf> {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            Error::Store(format!(
                "database path {} has no parent directory to hold the key file",
                path.display()
            ))
        })
}

pub(crate) fn mint_bearer_token() -> String {
    let mut raw = [0u8; API_KEY_SECRET_HEX_LEN / 2];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
    let mut token = String::with_capacity(API_KEY_PREFIX.len() + API_KEY_SECRET_HEX_LEN);
    token.push_str(API_KEY_PREFIX);
    token.push_str(&hex::encode(raw));
    token
}

pub(super) fn since_filter(param: usize) -> String {
    format!("ts >= coalesce(?{param}, -9223372036854775808)")
}

pub(super) fn context_filter(
    alias: &str,
    since: i64,
    teams: Option<&[Uuid]>,
    key_id: Option<Uuid>,
    client: Option<&str>,
) -> (String, Vec<DbValue>) {
    let mut sql = format!("{alias}.ts >= ?1");
    let mut args = vec![DbValue::from(since)];
    let mut next = 2;
    match teams {
        None => {}
        Some([]) => sql.push_str(" AND 1 = 0"),
        Some(ids) => {
            let holes = (next..next + ids.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND {alias}.team_id IN ({holes})"));
            args.extend(ids.iter().map(|id| DbValue::from(id.to_string())));
            next += ids.len();
        }
    }
    if let Some(key) = key_id {
        sql.push_str(&format!(" AND {alias}.key_id = ?{next}"));
        args.push(DbValue::from(key.to_string()));
        next += 1;
    }
    if let Some(client) = client {
        sql.push_str(&format!(" AND {alias}.client = ?{next}"));
        args.push(DbValue::from(client));
    }
    (sql, args)
}

pub(super) fn team_filter(teams: Option<&[Uuid]>, first: usize) -> (String, Vec<DbValue>) {
    match teams {
        None => (String::new(), Vec::new()),
        Some([]) => (" AND 1 = 0".to_string(), Vec::new()),
        Some(ids) => {
            let holes = (first..first + ids.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            (
                format!(" AND team_id IN ({holes})"),
                ids.iter().map(|id| DbValue::Text(id.to_string())).collect(),
            )
        }
    }
}

pub(crate) fn uuid_col(s: String) -> Result<Uuid> {
    Uuid::parse_str(&s).map_err(|e| Error::Store(format!("invalid uuid {s:?}: {e}")))
}

pub(super) fn opt_uuid_col(raw: Option<String>) -> Result<Option<Uuid>> {
    raw.map(uuid_col).transpose()
}

const PRUNE_CHUNK: i64 = 5000;

const PRUNE_PAUSE: Duration = Duration::from_millis(2);

impl Store {
    pub async fn prune_quota_ping_samples(&self, before: i64) -> Result<usize> {
        self.write(move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM quota_ping_samples WHERE sampled_at < ?1",
                db_params![before],
            )
        })
        .await
    }

    async fn prune_chunked(
        &self,
        table: &'static str,
        pk: &'static str,
        cutoff: i64,
    ) -> Result<usize> {
        let sql = format!(
            "DELETE FROM {table} WHERE {pk} IN \
             (SELECT {pk} FROM {table} WHERE ts < ?1 LIMIT ?2)"
        );
        let mut total = 0usize;
        loop {
            let sql = sql.clone();
            let n = self
                .write(move |s| {
                    let mut conn = s.db_conn()?;
                    conn.execute(&sql, db_params![cutoff, PRUNE_CHUNK])
                })
                .await?;
            total += n;
            if n < PRUNE_CHUNK as usize {
                return Ok(total);
            }
            tokio::time::sleep(PRUNE_PAUSE).await;
        }
    }

    pub async fn prune_usage(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("usage", "id", cutoff).await
    }

    pub async fn prune_attempts(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("attempts", "id", cutoff).await
    }

    pub async fn prune_compression(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("compression_events", "id", cutoff).await
    }

    pub async fn prune_doctor(&self, cutoff: i64) -> Result<usize> {
        self.write(move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM doctor_findings WHERE run_id IN ( \
                    SELECT id FROM doctor_runs WHERE started_at < ?1 AND id NOT IN ( \
                        SELECT id FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 30 \
                    ) \
                 )",
                db_params![cutoff],
            )?;
            let deleted = tx.execute(
                "DELETE FROM doctor_runs WHERE started_at < ?1 AND id NOT IN ( \
                    SELECT id FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 30 \
                 )",
                db_params![cutoff],
            )?;
            tx.commit()?;
            Ok(deleted)
        })
        .await
    }

    pub async fn prune_context(&self, cutoff: i64) -> Result<usize> {
        loop {
            let n = self
                .write(move |s| -> Result<usize> {
                    let mut conn = s.db_conn()?;
                    conn.execute(
                        "DELETE FROM context_tool_groups WHERE request_id IN \
                     (SELECT g.request_id FROM context_tool_groups g \
                      JOIN context_snapshots s ON s.request_id = g.request_id \
                      WHERE s.ts < ?1 LIMIT ?2)",
                        db_params![cutoff, PRUNE_CHUNK],
                    )
                })
                .await?;
            if n < PRUNE_CHUNK as usize {
                break;
            }
            tokio::time::sleep(PRUNE_PAUSE).await;
        }
        self.prune_chunked("context_snapshots", "request_id", cutoff)
            .await
    }

    pub async fn prune_expired_cache(&self, now: i64) -> Result<usize> {
        self.write(move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let deleted = tx.execute(
                "DELETE FROM response_cache WHERE expires_at < ?1",
                db_params![now],
            )?;
            tx.execute(
                "DELETE FROM semantic_cache WHERE expires_at < ?1",
                db_params![now],
            )?;
            tx.commit()?;
            Ok(deleted)
        })
        .await
    }

    pub async fn backup_to(&self, path: &std::path::Path) -> Result<()> {
        let path_owned = path.to_path_buf();
        self.write(move |s| s.backup_blocking(&path_owned)).await
    }

    fn backup_blocking(&self, path: &std::path::Path) -> Result<()> {
        if self.is_postgres() {
            return Err(Error::BadRequest(
                "file backup is only supported for SQLite; use pg_dump for Postgres".into(),
            ));
        }
        if path.exists() {
            return Err(Error::BadRequest(format!(
                "{} already exists; choose a new path",
                path.display()
            )));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let source = self
            .conn()
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        match source {
            Some(source) => {
                let reader = Sql::open_with_flags(
                    &source,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(db_err)?;
                reader
                    .busy_timeout(Duration::from_millis(5000))
                    .map_err(db_err)?;
                reader
                    .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
                    .map_err(db_err)?;
            }
            None => {
                self.conn()
                    .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    pub async fn optimize(&self) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            if conn.is_postgres() {
                conn.execute_batch("ANALYZE")
            } else {
                conn.execute_batch("PRAGMA optimize")
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use crate::store::{parse_read_pool_size, Store, StoreInner};

    #[test]
    fn a_bad_reader_count_names_the_setting_and_a_good_value() {
        for raw in ["text", "", "-1"] {
            let problem = parse_read_pool_size(raw).expect_err(raw);
            assert!(problem.contains("RROUTER_STORE_READERS"), "{problem}");
            assert!(problem.contains("whole number"), "{problem}");
            assert!(problem.contains("0 to 64"), "{problem}");
            assert!(problem.contains("0 disables"), "{problem}");
        }
        assert_eq!(parse_read_pool_size("0"), Ok(0), "0 disables the read pool");
        assert_eq!(parse_read_pool_size("4"), Ok(4));
        assert_eq!(parse_read_pool_size(" 2 "), Ok(2));
        assert_eq!(parse_read_pool_size("1000"), Ok(64));
    }

    #[test]
    fn every_connection_keeps_temp_storage_in_memory() {
        let dir = std::env::temp_dir().join(format!("rrouter-pragma-{}", std::process::id()));
        let path = dir.join("rrouter.db");
        std::fs::remove_dir_all(&dir).ok();
        let store = Store::open_with_readers(&path, None, 3).expect("open");

        let writer: i64 = store
            .conn()
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .expect("writer pragma");
        assert_eq!(writer, 2, "the writer spills temp storage to disk");

        let pool = match &store.inner {
            StoreInner::Sqlite { readers, .. } => readers.as_ref().expect("read pool"),
            StoreInner::Postgres { .. } => panic!("expected sqlite store"),
        };
        let mut readers = Vec::new();
        for _ in 0..pool.size() {
            let reader = pool.lease();
            let value: i64 = reader
                .query_row("PRAGMA temp_store", [], |r| r.get(0))
                .expect("reader pragma");
            assert_eq!(value, 2, "a pooled reader spills temp storage to disk");
            readers.push(reader);
        }
        assert_eq!(pool.in_use(), 3);
        store
            .conn()
            .execute(
                "INSERT INTO disabled_models (model) VALUES ('writer-alive')",
                [],
            )
            .expect("the writer is not blocked by leased readers");
        drop(readers);
        assert_eq!(pool.in_use(), 0);

        drop(store);
        std::fs::remove_dir_all(&dir).ok();
    }
}
