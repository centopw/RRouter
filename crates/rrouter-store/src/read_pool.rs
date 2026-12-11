use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rrouter_core::{Error, Result};
use rusqlite::Connection as Sql;

use crate::migrations;

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

pub(crate) const CONNECTION_PRAGMAS: &str = "PRAGMA journal_mode = WAL;\
     PRAGMA synchronous = NORMAL;\
     PRAGMA foreign_keys = ON;\
     PRAGMA temp_store = MEMORY;";

pub(crate) struct ReadPool {
    idle: Mutex<Vec<Sql>>,
    ready: Condvar,
    size: usize,
}

impl ReadPool {
    pub(crate) fn open(path: &Path, size: usize) -> Result<Arc<Self>> {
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
        let mut idle = self.idle.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(conn) = idle.pop() {
                return PooledReader {
                    pool: Arc::clone(self),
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
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Sql::open_with_flags(path, flags)
        .map_err(|e| Error::Store(format!("open read connection {}: {e}", path.display())))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(migrations::db_err)?;
    let mut pragmas = String::from(CONNECTION_PRAGMAS);
    pragmas.push_str("PRAGMA query_only = ON;");
    conn.execute_batch(&pragmas).map_err(migrations::db_err)?;
    Ok(conn)
}
