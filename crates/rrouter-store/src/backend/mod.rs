pub(crate) mod errors;
pub(crate) mod read_pool;
pub(crate) mod storage_stats;

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use postgres::types::{ToSql, Type};
use postgres::{Client as PgClient, NoTls, Row as PgRow};
use rrouter_core::{Error, Result};
use rusqlite::{Connection as Sql, Row as SqlRow};

use self::errors::{db_err, pg_err};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StoreBackendKind {
    #[default]
    Sqlite,
    Postgres,
}

impl StoreBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sqlite" => Some(Self::Sqlite),
            "postgres" | "postgresql" | "pg" => Some(Self::Postgres),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum DbValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<i64> for DbValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<i32> for DbValue {
    fn from(v: i32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<u32> for DbValue {
    fn from(v: u32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<u64> for DbValue {
    fn from(v: u64) -> Self {
        Self::Int(v as i64)
    }
}

impl From<u16> for DbValue {
    fn from(v: u16) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<usize> for DbValue {
    fn from(v: usize) -> Self {
        Self::Int(v as i64)
    }
}

impl From<f64> for DbValue {
    fn from(v: f64) -> Self {
        Self::Real(v)
    }
}

impl From<bool> for DbValue {
    fn from(v: bool) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<String> for DbValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<&str> for DbValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}

impl From<&String> for DbValue {
    fn from(v: &String) -> Self {
        Self::Text(v.clone())
    }
}

impl From<Vec<u8>> for DbValue {
    fn from(v: Vec<u8>) -> Self {
        Self::Blob(v)
    }
}

impl From<&[u8]> for DbValue {
    fn from(v: &[u8]) -> Self {
        Self::Blob(v.to_vec())
    }
}

impl<T: Into<DbValue>> From<Option<T>> for DbValue {
    fn from(v: Option<T>) -> Self {
        match v {
            Some(inner) => inner.into(),
            None => Self::Null,
        }
    }
}

impl From<DbValue> for rusqlite::types::Value {
    fn from(v: DbValue) -> Self {
        match v {
            DbValue::Null => Self::Null,
            DbValue::Int(n) => Self::Integer(n),
            DbValue::Real(f) => Self::Real(f),
            DbValue::Text(s) => Self::Text(s),
            DbValue::Blob(b) => Self::Blob(b),
        }
    }
}

impl rusqlite::ToSql for DbValue {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, ValueRef};
        Ok(match self {
            DbValue::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            DbValue::Int(n) => ToSqlOutput::Borrowed(ValueRef::Integer(*n)),
            DbValue::Real(f) => ToSqlOutput::Borrowed(ValueRef::Real(*f)),
            DbValue::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
            DbValue::Blob(b) => ToSqlOutput::Borrowed(ValueRef::Blob(b.as_slice())),
        })
    }
}

impl ToSql for DbValue {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut postgres::types::private::BytesMut,
    ) -> std::result::Result<postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>>
    {
        match self {
            DbValue::Null => Ok(postgres::types::IsNull::Yes),
            DbValue::Int(n) => match *ty {
                Type::INT4 => (*n as i32).to_sql(ty, out),
                Type::INT2 => (*n as i16).to_sql(ty, out),
                Type::BOOL => (*n != 0).to_sql(ty, out),
                Type::FLOAT8 => (*n as f64).to_sql(ty, out),
                _ => n.to_sql(ty, out),
            },
            DbValue::Real(f) => f.to_sql(ty, out),
            DbValue::Text(s) => s.to_sql(ty, out),
            DbValue::Blob(b) => b.to_sql(ty, out),
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::INT8
                | Type::INT4
                | Type::INT2
                | Type::BOOL
                | Type::FLOAT8
                | Type::FLOAT4
                | Type::TEXT
                | Type::VARCHAR
                | Type::BPCHAR
                | Type::BYTEA
                | Type::UNKNOWN
        )
    }

    postgres::types::to_sql_checked!();
}

#[macro_export]
macro_rules! db_params {
    () => {
        &[] as &[$crate::backend::DbValue]
    };
    ($($x:expr),+ $(,)?) => {
        &[$($crate::backend::DbValue::from($x)),+] as &[$crate::backend::DbValue]
    };
}

pub(crate) fn placeholders(count: usize) -> String {
    (1..=count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) enum DbRow<'a> {
    Sqlite(&'a SqlRow<'a>),
    Postgres(&'a PgRow),
}

pub(crate) trait FromDbValue: Sized {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self>;
    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self>;
}

impl DbRow<'_> {
    pub(crate) fn get<T: FromDbValue>(&self, idx: usize) -> Result<T> {
        match self {
            Self::Sqlite(row) => T::from_sqlite(row, idx),
            Self::Postgres(row) => T::from_postgres(row, idx),
        }
    }

    pub(crate) fn get_u64(&self, idx: usize) -> Result<u64> {
        self.get::<u64>(idx)
    }
}

impl FromDbValue for i64 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        if let Ok(v) = row.try_get::<_, i64>(idx) {
            return Ok(v);
        }
        if let Ok(v) = row.try_get::<_, i32>(idx) {
            return Ok(i64::from(v));
        }
        if let Ok(v) = row.try_get::<_, bool>(idx) {
            return Ok(i64::from(v));
        }
        row.try_get::<_, i64>(idx).map_err(pg_err)
    }
}

impl FromDbValue for i32 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        if let Ok(v) = row.try_get::<_, i32>(idx) {
            return Ok(v);
        }
        i64::from_postgres(row, idx).map(|v| v as i32)
    }
}

impl FromDbValue for u32 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        i64::from_postgres(row, idx).map(|v| v.max(0) as u32)
    }
}

impl FromDbValue for u64 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get::<_, i64>(idx)
            .map(|v| v.max(0) as u64)
            .map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        i64::from_postgres(row, idx).map(|v| v.max(0) as u64)
    }
}

impl FromDbValue for u16 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        i64::from_postgres(row, idx).map(|v| v.clamp(0, i64::from(u16::MAX)) as u16)
    }
}

impl FromDbValue for usize {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get::<_, i64>(idx)
            .map(|v| v.max(0) as usize)
            .map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        i64::from_postgres(row, idx).map(|v| v.max(0) as usize)
    }
}

impl FromDbValue for bool {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        if let Ok(v) = row.try_get::<_, bool>(idx) {
            return Ok(v);
        }
        i64::from_postgres(row, idx).map(|v| v != 0)
    }
}

impl FromDbValue for f64 {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        if let Ok(v) = row.try_get::<_, f64>(idx) {
            return Ok(v);
        }
        if let Ok(v) = row.try_get::<_, f32>(idx) {
            return Ok(f64::from(v));
        }
        if let Ok(v) = row.try_get::<_, i64>(idx) {
            return Ok(v as f64);
        }
        row.try_get::<_, f64>(idx).map_err(pg_err)
    }
}

impl FromDbValue for String {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        row.try_get::<_, String>(idx).map_err(pg_err)
    }
}

impl FromDbValue for Vec<u8> {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        row.get(idx).map_err(db_err)
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        row.try_get::<_, Vec<u8>>(idx).map_err(pg_err)
    }
}

impl<T: FromDbValue> FromDbValue for Option<T> {
    fn from_sqlite(row: &SqlRow<'_>, idx: usize) -> Result<Self> {
        match row.get_ref(idx).map_err(db_err)? {
            rusqlite::types::ValueRef::Null => Ok(None),
            _ => T::from_sqlite(row, idx).map(Some),
        }
    }

    fn from_postgres(row: &PgRow, idx: usize) -> Result<Self> {
        if let Ok(None) = row.try_get::<_, Option<String>>(idx) {
            return Ok(None);
        }
        if let Ok(None) = row.try_get::<_, Option<i64>>(idx) {
            return Ok(None);
        }
        if let Ok(None) = row.try_get::<_, Option<f64>>(idx) {
            return Ok(None);
        }
        if let Ok(None) = row.try_get::<_, Option<Vec<u8>>>(idx) {
            return Ok(None);
        }
        if let Ok(None) = row.try_get::<_, Option<bool>>(idx) {
            return Ok(None);
        }
        if let Ok(None) = row.try_get::<_, Option<i32>>(idx) {
            return Ok(None);
        }
        T::from_postgres(row, idx).map(Some)
    }
}

pub(crate) fn translate_sql_for_pg(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 32);
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if in_single {
            out.push(ch);
            if ch == '\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            out.push(ch);
            if ch == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if ch == '\'' {
            in_single = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' {
            in_double = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '?' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            out.push('$');
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }

    let mut translated = out;
    if translated.contains("INSERT OR IGNORE INTO") {
        translated = translated.replace("INSERT OR IGNORE INTO", "INSERT INTO");
        if !translated.contains("ON CONFLICT") {
            translated.push_str(" ON CONFLICT DO NOTHING");
        }
    }
    if translated.contains("instr(lower(") {
        translated = translated.replace("instr(lower(", "strpos(lower(");
    }
    if translated.contains("account_quotas") {
        translated = replace_word(&translated, "window", "\"window\"");
    }
    translated = replace_word(&translated, "rowid", "ctid");
    translated
}

fn replace_word(input: &str, needle: &str, replacement: &str) -> String {
    if !input.contains(needle) {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len() + 16);
    let bytes = input.as_bytes();
    let nbytes = needle.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            in_single = !in_single;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_single && i + nbytes.len() <= bytes.len() && &bytes[i..i + nbytes.len()] == nbytes {
            let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let next_ok = i + nbytes.len() == bytes.len()
                || !(bytes[i + nbytes.len()].is_ascii_alphanumeric()
                    || bytes[i + nbytes.len()] == b'_');
            if prev_ok && next_ok {
                out.push_str(replacement);
                i += nbytes.len();
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

type PgJob = Box<dyn FnOnce(&mut PgClient) + Send>;

pub(crate) fn run_outside_tokio<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::Builder::new()
            .name("rrouter-pg-sync".into())
            .spawn(f)
            .map_err(|e| Error::Store(format!("spawn postgres helper thread: {e}")))?
            .join()
            .map_err(|_| Error::Store("postgres helper thread panicked".into()))?
    } else {
        f()
    }
}

pub(crate) struct PgWorker {
    tx: Option<mpsc::Sender<PgJob>>,
    thread: Option<JoinHandle<()>>,
}

impl PgWorker {
    pub(crate) fn connect(url: &str) -> Result<Self> {
        let url_owned = url.to_string();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<()>>(1);
        let (tx, rx) = mpsc::channel::<PgJob>();
        let thread = std::thread::Builder::new()
            .name("rrouter-pg-worker".into())
            .spawn(move || {
                let mut client = match connect_pg(&url_owned) {
                    Ok(c) => {
                        let _ = init_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    job(&mut client);
                }
            })
            .map_err(|e| Error::Store(format!("spawn postgres worker: {e}")))?;
        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx: Some(tx),
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(Error::Store("postgres worker exited during connect".into()))
            }
        }
    }

    pub(crate) fn with_client<T, F>(&mut self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut PgClient) -> Result<T> + Send + 'static,
    {
        let (res_tx, res_rx) = mpsc::sync_channel::<Result<T>>(1);
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| Error::Store("postgres worker closed".into()))?;
        tx.send(Box::new(move |client| {
            let _ = res_tx.send(f(client));
        }))
        .map_err(|_| Error::Store("postgres worker channel closed".into()))?;
        res_rx
            .recv()
            .map_err(|_| Error::Store("postgres worker terminated".into()))?
    }

    pub(crate) fn is_healthy(&mut self) -> bool {
        self.with_client(|c| {
            if c.is_closed() {
                return Err(Error::Store("closed".into()));
            }
            c.simple_query("").map_err(pg_err)?;
            Ok(())
        })
        .is_ok()
    }

    pub(crate) fn transaction(&mut self) -> Result<PgTx<'_>> {
        PgTx::begin(self)
    }

    pub(crate) fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<usize> {
        let pg_sql = translate_sql_for_pg(sql);
        let owned = params.to_vec();
        self.with_client(move |c| {
            let refs: Vec<&(dyn ToSql + Sync)> =
                owned.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            c.execute(pg_sql.as_str(), refs.as_slice())
                .map(|n| n as usize)
                .map_err(pg_err)
        })
    }

    pub(crate) fn batch_execute(&mut self, sql: &str) -> Result<()> {
        let owned = sql.to_string();
        self.with_client(move |c| c.batch_execute(&owned).map_err(pg_err))
    }

    pub(crate) fn query_one(&mut self, sql: &str, params: &[DbValue]) -> Result<PgRow> {
        let pg_sql = translate_sql_for_pg(sql);
        let owned = params.to_vec();
        self.with_client(move |c| {
            let refs: Vec<&(dyn ToSql + Sync)> =
                owned.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            c.query_one(pg_sql.as_str(), refs.as_slice())
                .map_err(pg_err)
        })
    }

    pub(crate) fn query_opt(&mut self, sql: &str, params: &[DbValue]) -> Result<Option<PgRow>> {
        let pg_sql = translate_sql_for_pg(sql);
        let owned = params.to_vec();
        self.with_client(move |c| {
            let refs: Vec<&(dyn ToSql + Sync)> =
                owned.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            c.query_opt(pg_sql.as_str(), refs.as_slice())
                .map_err(pg_err)
        })
    }

    pub(crate) fn query(&mut self, sql: &str, params: &[DbValue]) -> Result<Vec<PgRow>> {
        let pg_sql = translate_sql_for_pg(sql);
        let owned = params.to_vec();
        self.with_client(move |c| {
            let refs: Vec<&(dyn ToSql + Sync)> =
                owned.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            c.query(pg_sql.as_str(), refs.as_slice()).map_err(pg_err)
        })
    }
}

impl Drop for PgWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) struct PgTx<'a> {
    worker: &'a mut PgWorker,
    committed: bool,
}

impl<'a> PgTx<'a> {
    fn begin(worker: &'a mut PgWorker) -> Result<Self> {
        worker.batch_execute("BEGIN")?;
        Ok(Self {
            worker,
            committed: false,
        })
    }

    fn commit(mut self) -> Result<()> {
        self.worker.batch_execute("COMMIT")?;
        self.committed = true;
        Ok(())
    }

    fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<usize> {
        self.worker.execute(sql, params)
    }

    fn query_row<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<T>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        let row = self.worker.query_one(sql, params)?;
        f(&DbRow::Postgres(&row))
    }

    fn query_optional<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<Option<T>>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        match self.worker.query_opt(sql, params)? {
            Some(r) => f(&DbRow::Postgres(&r)).map(Some),
            None => Ok(None),
        }
    }

    fn query_all<T, F>(&mut self, sql: &str, params: &[DbValue], mut f: F) -> Result<Vec<T>>
    where
        F: FnMut(&DbRow<'_>) -> Result<T>,
    {
        let rows = self.worker.query(sql, params)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(f(&DbRow::Postgres(r))?);
        }
        Ok(out)
    }
}

impl Drop for PgTx<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.worker.batch_execute("ROLLBACK");
        }
    }
}

pub(crate) struct PgPool {
    url: String,
    idle: Mutex<Vec<PgWorker>>,
    ready: Condvar,
    size: usize,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
}

impl PgPool {
    pub(crate) fn open(url: &str, size: usize) -> Result<Arc<Self>> {
        let size = size.clamp(1, 64);
        let mut conns = Vec::with_capacity(size);
        for _ in 0..size {
            conns.push(PgWorker::connect(url)?);
        }
        Ok(Arc::new(Self {
            url: url.to_string(),
            idle: Mutex::new(conns),
            ready: Condvar::new(),
            size,
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
        }))
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }

    pub(crate) fn peak_in_flight(&self) -> usize {
        self.peak_in_flight.load(Ordering::Relaxed)
    }

    pub(crate) fn lease(self: &Arc<Self>) -> Result<PooledPg> {
        let pool = Arc::clone(self);
        let mut conn = {
            let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some(c) = idle.pop() {
                    break c;
                }
                idle = self.ready.wait(idle).unwrap_or_else(|p| p.into_inner());
            }
        };
        if !conn.is_healthy() {
            conn = match PgWorker::connect(&self.url) {
                Ok(fresh) => fresh,
                Err(e) => {
                    let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
                    idle.push(conn);
                    drop(idle);
                    self.ready.notify_one();
                    return Err(e);
                }
            };
        }
        let in_flight = pool.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
        pool.peak_in_flight.fetch_max(in_flight, Ordering::Relaxed);
        Ok(PooledPg {
            pool,
            conn: Some(conn),
        })
    }
}

pub(crate) struct PooledPg {
    pool: Arc<PgPool>,
    conn: Option<PgWorker>,
}

impl Deref for PooledPg {
    type Target = PgWorker;

    fn deref(&self) -> &PgWorker {
        self.conn.as_ref().expect("pooled pg released")
    }
}

impl DerefMut for PooledPg {
    fn deref_mut(&mut self) -> &mut PgWorker {
        self.conn.as_mut().expect("pooled pg released")
    }
}

impl Drop for PooledPg {
    fn drop(&mut self) {
        if self.conn.is_some() {
            self.pool.in_flight.fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(conn) = self.conn.take() {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|p| p.into_inner());
            idle.push(conn);
            drop(idle);
            self.pool.ready.notify_one();
        }
    }
}

pub(crate) fn connect_pg(url: &str) -> Result<PgClient> {
    let mut cfg: postgres::Config = url
        .parse()
        .map_err(|e| Error::Store(format!("invalid postgres url: {e}")))?;
    cfg.connect_timeout(Duration::from_secs(10));
    cfg.connect(NoTls)
        .map_err(|e| Error::Store(format!("connect postgres: {e}")))
}

pub(crate) enum DbConn<'a> {
    Sqlite(&'a mut Sql),
    SqliteRead(&'a Sql),
    Postgres(&'a mut PgWorker),
}

pub(crate) enum ConnGuard<'a> {
    Sqlite(std::sync::MutexGuard<'a, Sql>),
    SqliteRead(self::read_pool::PooledReader),
    Postgres(PooledPg),
}

impl ConnGuard<'_> {
    pub(crate) fn as_conn(&mut self) -> DbConn<'_> {
        match self {
            Self::Sqlite(g) => DbConn::Sqlite(g),
            Self::SqliteRead(r) => DbConn::SqliteRead(r),
            Self::Postgres(p) => DbConn::Postgres(p),
        }
    }

    pub(crate) fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    pub(crate) fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<usize> {
        self.as_conn().execute(sql, params)
    }

    pub(crate) fn execute_batch(&mut self, sql: &str) -> Result<()> {
        self.as_conn().execute_batch(sql)
    }

    pub(crate) fn query_row<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<T>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        self.as_conn().query_row(sql, params, f)
    }

    pub(crate) fn query_optional<T, F>(
        &mut self,
        sql: &str,
        params: &[DbValue],
        f: F,
    ) -> Result<Option<T>>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        self.as_conn().query_optional(sql, params, f)
    }

    pub(crate) fn query_all<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<Vec<T>>
    where
        F: FnMut(&DbRow<'_>) -> Result<T>,
    {
        self.as_conn().query_all(sql, params, f)
    }

    pub(crate) fn transaction(&mut self) -> Result<DbTx<'_>> {
        match self {
            Self::Sqlite(g) => Ok(DbTx::Sqlite(g.transaction().map_err(db_err)?)),
            Self::SqliteRead(_) => Err(Error::Store(
                "cannot start transaction on read-only connection".into(),
            )),
            Self::Postgres(p) => Ok(DbTx::Postgres(PgTx::begin(p)?)),
        }
    }
}

impl DbConn<'_> {
    pub(crate) fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<usize> {
        match self {
            Self::Sqlite(c) => {
                let refs: Vec<&dyn rusqlite::ToSql> =
                    params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
                c.execute(sql, refs.as_slice()).map_err(db_err)
            }
            Self::SqliteRead(c) => {
                let refs: Vec<&dyn rusqlite::ToSql> =
                    params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
                c.execute(sql, refs.as_slice()).map_err(db_err)
            }
            Self::Postgres(c) => c.execute(sql, params),
        }
    }

    pub(crate) fn execute_batch(&mut self, sql: &str) -> Result<()> {
        match self {
            Self::Sqlite(c) => c.execute_batch(sql).map_err(db_err),
            Self::SqliteRead(c) => c.execute_batch(sql).map_err(db_err),
            Self::Postgres(c) => c.batch_execute(sql),
        }
    }

    pub(crate) fn query_row<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<T>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(c) => query_row_sqlite(c, sql, params, f),
            Self::SqliteRead(c) => query_row_sqlite(c, sql, params, f),
            Self::Postgres(c) => {
                let row = c.query_one(sql, params)?;
                f(&DbRow::Postgres(&row))
            }
        }
    }

    pub(crate) fn query_optional<T, F>(
        &mut self,
        sql: &str,
        params: &[DbValue],
        f: F,
    ) -> Result<Option<T>>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(c) => query_opt_sqlite(c, sql, params, f),
            Self::SqliteRead(c) => query_opt_sqlite(c, sql, params, f),
            Self::Postgres(c) => match c.query_opt(sql, params)? {
                Some(r) => f(&DbRow::Postgres(&r)).map(Some),
                None => Ok(None),
            },
        }
    }

    pub(crate) fn query_all<T, F>(
        &mut self,
        sql: &str,
        params: &[DbValue],
        mut f: F,
    ) -> Result<Vec<T>>
    where
        F: FnMut(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(c) => query_all_sqlite(c, sql, params, f),
            Self::SqliteRead(c) => query_all_sqlite(c, sql, params, f),
            Self::Postgres(c) => {
                let rows = c.query(sql, params)?;
                let mut out = Vec::with_capacity(rows.len());
                for r in &rows {
                    out.push(f(&DbRow::Postgres(r))?);
                }
                Ok(out)
            }
        }
    }
}

pub(crate) enum DbTx<'a> {
    Sqlite(rusqlite::Transaction<'a>),
    Postgres(PgTx<'a>),
}

impl DbTx<'_> {
    pub(crate) fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    pub(crate) fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<usize> {
        match self {
            Self::Sqlite(tx) => {
                let refs: Vec<&dyn rusqlite::ToSql> =
                    params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
                tx.execute(sql, refs.as_slice()).map_err(db_err)
            }
            Self::Postgres(tx) => tx.execute(sql, params),
        }
    }

    pub(crate) fn query_row<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<T>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(tx) => query_row_sqlite(tx, sql, params, f),
            Self::Postgres(tx) => tx.query_row(sql, params, f),
        }
    }

    pub(crate) fn query_optional<T, F>(
        &mut self,
        sql: &str,
        params: &[DbValue],
        f: F,
    ) -> Result<Option<T>>
    where
        F: FnOnce(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(tx) => query_opt_sqlite(tx, sql, params, f),
            Self::Postgres(tx) => tx.query_optional(sql, params, f),
        }
    }

    pub(crate) fn query_all<T, F>(&mut self, sql: &str, params: &[DbValue], f: F) -> Result<Vec<T>>
    where
        F: FnMut(&DbRow<'_>) -> Result<T>,
    {
        match self {
            Self::Sqlite(tx) => query_all_sqlite(tx, sql, params, f),
            Self::Postgres(tx) => tx.query_all(sql, params, f),
        }
    }

    pub(crate) fn commit(self) -> Result<()> {
        match self {
            Self::Sqlite(tx) => tx.commit().map_err(db_err),
            Self::Postgres(tx) => tx.commit(),
        }
    }
}

fn query_row_sqlite<T, F>(c: &Sql, sql: &str, params: &[DbValue], f: F) -> Result<T>
where
    F: FnOnce(&DbRow<'_>) -> Result<T>,
{
    let refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let mut stmt = c.prepare_cached(sql).map_err(db_err)?;
    let mut rows = stmt.query(refs.as_slice()).map_err(db_err)?;
    match rows.next().map_err(db_err)? {
        Some(row) => f(&DbRow::Sqlite(row)),
        None => Err(Error::Store("query returned no rows".into())),
    }
}

fn query_opt_sqlite<T, F>(c: &Sql, sql: &str, params: &[DbValue], f: F) -> Result<Option<T>>
where
    F: FnOnce(&DbRow<'_>) -> Result<T>,
{
    let refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let mut stmt = c.prepare_cached(sql).map_err(db_err)?;
    let mut rows = stmt.query(refs.as_slice()).map_err(db_err)?;
    match rows.next().map_err(db_err)? {
        Some(row) => f(&DbRow::Sqlite(row)).map(Some),
        None => Ok(None),
    }
}

fn query_all_sqlite<T, F>(c: &Sql, sql: &str, params: &[DbValue], mut f: F) -> Result<Vec<T>>
where
    F: FnMut(&DbRow<'_>) -> Result<T>,
{
    let refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let mut stmt = c.prepare_cached(sql).map_err(db_err)?;
    let mut rows = stmt.query(refs.as_slice()).map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        out.push(f(&DbRow::Sqlite(row))?);
    }
    Ok(out)
}

pub(crate) fn sql_u64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_placeholders_and_sqlite_idioms_for_postgres() {
        assert_eq!(
            translate_sql_for_pg("SELECT * FROM t WHERE a = ?1 AND b = '?2' AND c = ?3"),
            "SELECT * FROM t WHERE a = $1 AND b = '?2' AND c = $3"
        );
        assert_eq!(
            translate_sql_for_pg("INSERT OR IGNORE INTO foo (a, b) VALUES (?1, ?2)"),
            "INSERT INTO foo (a, b) VALUES ($1, $2) ON CONFLICT DO NOTHING"
        );
        assert_eq!(
            translate_sql_for_pg(
                "DELETE FROM usage WHERE rowid IN (SELECT rowid FROM usage LIMIT ?1)"
            ),
            "DELETE FROM usage WHERE ctid IN (SELECT ctid FROM usage LIMIT $1)"
        );
        assert_eq!(
            translate_sql_for_pg("SELECT id FROM t WHERE instr(lower(legacy_names), ?1) > 0"),
            "SELECT id FROM t WHERE strpos(lower(legacy_names), $1) > 0"
        );
    }

    #[test]
    fn parses_store_backend_kind() {
        assert_eq!(
            StoreBackendKind::parse("sqlite"),
            Some(StoreBackendKind::Sqlite)
        );
        assert_eq!(
            StoreBackendKind::parse("POSTGRES"),
            Some(StoreBackendKind::Postgres)
        );
        assert_eq!(
            StoreBackendKind::parse("postgresql"),
            Some(StoreBackendKind::Postgres)
        );
        assert_eq!(
            StoreBackendKind::parse("pg"),
            Some(StoreBackendKind::Postgres)
        );
        assert_eq!(StoreBackendKind::parse("mysql"), None);
    }
}
