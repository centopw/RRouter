use std::ffi::c_int;
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::Duration;

use rrouter_core::{Error, Result};
use rusqlite::Connection as Sql;

use crate::migrations;

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

pub(crate) const STATEMENT_CACHE: usize = 32;

pub(crate) const CONNECTION_PRAGMAS: &str = "PRAGMA journal_mode = WAL;\
     PRAGMA synchronous = NORMAL;\
     PRAGMA foreign_keys = ON;\
     PRAGMA temp_store = MEMORY;";

static MEMSTATUS: Once = Once::new();
static MEMSTATUS_RESULT: AtomicI32 = AtomicI32::new(i32::MIN);

pub(crate) fn init_memstatus() {
    MEMSTATUS.call_once(|| {
        let code = unsafe {
            rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MEMSTATUS, 0 as c_int)
        };
        MEMSTATUS_RESULT.store(code, Ordering::Release);
        if code != rusqlite::ffi::SQLITE_OK {
            tracing::warn!(
                code,
                "sqlite3_config(SQLITE_CONFIG_MEMSTATUS, 0) was refused, so every allocation \
                 keeps taking SQLite's global memory mutex"
            );
        }
    });
}

pub(crate) fn memstatus_disabled() -> bool {
    init_memstatus();
    MEMSTATUS_RESULT.load(Ordering::Acquire) == rusqlite::ffi::SQLITE_OK
}

pub(crate) struct ReadPool {
    idle: Mutex<Vec<Sql>>,
    ready: Condvar,
    size: usize,
}

impl ReadPool {
    pub(crate) fn open(path: &Path, size: usize) -> Result<Arc<Self>> {
        init_memstatus();
        let mut conns = Vec::with_capacity(size);
        for _ in 0..size {
            conns.push(open_reader(path)?);
        }
        Ok(Arc::new(Self {
            idle: Mutex::new(conns),
            ready: Condvar::new(),
            size,
        }))
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }

    #[cfg(test)]
    pub(crate) fn in_use(&self) -> usize {
        let idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
        self.size - idle.len()
    }

    pub(crate) fn lease(self: &Arc<Self>) -> PooledReader {
        let pool = Arc::clone(self);
        let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(conn) = idle.pop() {
                return PooledReader {
                    pool,
                    conn: Some(conn),
                };
            }
            idle = self.ready.wait(idle).unwrap_or_else(|p| p.into_inner());
        }
    }
}

pub(crate) struct PooledReader {
    pool: Arc<ReadPool>,
    conn: Option<Sql>,
}

impl Deref for PooledReader {
    type Target = Sql;

    fn deref(&self) -> &Sql {
        self.conn.as_ref().expect("pooled reader released")
    }
}

impl Drop for PooledReader {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|p| p.into_inner());
            idle.push(conn);
            drop(idle);
            self.pool.ready.notify_one();
        }
    }
}

fn open_reader(path: &Path) -> Result<Sql> {
    init_memstatus();
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Sql::open_with_flags(path, flags)
        .map_err(|e| Error::Store(format!("open read connection {}: {e}", path.display())))?;
    conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(migrations::db_err)?;
    let mut pragmas = String::from(CONNECTION_PRAGMAS);
    pragmas.push_str("PRAGMA query_only = ON;");
    conn.execute_batch(&pragmas).map_err(migrations::db_err)?;
    Ok(conn)
}
