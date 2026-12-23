use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::backend::ConnGuard;
use crate::db_params;
use rrouter_core::Result;

#[derive(Debug, Clone)]
pub struct StorageStats {
    pub backend: &'static str,
    pub total_bytes: Option<u64>,
    pub connections: Option<u64>,
    pub max_connections: Option<u64>,
    pub tables: Vec<TableStat>,
}

#[derive(Debug, Clone)]
pub struct TableStat {
    pub name: String,
    pub bytes: Option<u64>,
    pub rows: Option<u64>,
}

const MAX_DBSTAT_PAGES: i64 = 65_536;
const MAX_TABLES: usize = 200;

pub(crate) fn sqlite(
    conn: &mut ConnGuard<'_>,
    wal: Option<PathBuf>,
    connections: Option<u64>,
) -> Result<StorageStats> {
    let page_size = conn
        .query_row("PRAGMA page_size", db_params![], |r| r.get::<i64>(0))
        .ok();
    let page_count = conn
        .query_row("PRAGMA page_count", db_params![], |r| r.get::<i64>(0))
        .ok();
    let db_bytes = page_size
        .filter(|size| *size > 0)
        .zip(page_count.filter(|count| *count >= 0))
        .and_then(|(size, count)| size.checked_mul(count))
        .and_then(|bytes| u64::try_from(bytes).ok());
    let wal_bytes = wal
        .as_ref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());
    let total_bytes = database_total(db_bytes, wal_bytes);

    let sized: BTreeMap<String, u64> =
        if page_count.is_some_and(|pages| (0..=MAX_DBSTAT_PAGES).contains(&pages)) {
            conn.query_all(
                "SELECT name, sum(pgsize) FROM dbstat GROUP BY name",
                db_params![],
                |r| {
                    let name: String = r.get(0)?;
                    let bytes: i64 = r.get(1)?;
                    Ok((name, u64::try_from(bytes).unwrap_or(0)))
                },
            )
            .unwrap_or_default()
            .into_iter()
            .collect()
        } else {
            BTreeMap::new()
        };

    let estimates: BTreeMap<String, u64> = conn
        .query_all("SELECT tbl, stat FROM sqlite_stat1", db_params![], |r| {
            let name: String = r.get(0)?;
            let stat: String = r.get(1)?;
            let rows = stat
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            Ok((name, rows))
        })
        .unwrap_or_default()
        .into_iter()
        .collect();

    let mut tables: Vec<TableStat> = conn
        .query_all(
            "SELECT name FROM sqlite_master \
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            db_params![],
            |r| -> Result<String> { r.get(0) },
        )
        .unwrap_or_default()
        .into_iter()
        .map(|name| TableStat {
            bytes: sized.get(&name).copied(),
            rows: estimates.get(&name).copied(),
            name,
        })
        .collect();
    tables.truncate(MAX_TABLES);

    Ok(StorageStats {
        backend: "sqlite",
        total_bytes,
        connections,
        max_connections: None,
        tables,
    })
}

pub(crate) fn postgres(conn: &mut ConnGuard<'_>) -> Result<StorageStats> {
    let total_bytes = conn
        .query_row(
            "SELECT pg_database_size(current_database())",
            db_params![],
            |r| r.get::<i64>(0),
        )
        .ok()
        .and_then(|v| u64::try_from(v).ok());
    let connections = conn
        .query_row(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()",
            db_params![],
            |r| r.get::<i64>(0),
        )
        .ok()
        .and_then(|v| u64::try_from(v).ok());
    let max_connections = conn
        .query_row(
            "SELECT current_setting('max_connections')",
            db_params![],
            |r| r.get::<String>(0),
        )
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let tables = conn
        .query_all(
            "SELECT c.relname, pg_total_relation_size(c.oid), c.reltuples::bigint \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE c.relkind = 'r' \
                     AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
                     ORDER BY pg_total_relation_size(c.oid) DESC, c.relname \
                     LIMIT ?1",
            db_params![MAX_TABLES as i64],
            |r| -> Result<TableStat> {
                let name: String = r.get(0)?;
                let bytes: i64 = r.get(1)?;
                let rows: i64 = r.get(2)?;
                Ok(TableStat {
                    name,
                    bytes: u64::try_from(bytes).ok(),
                    rows: u64::try_from(rows).ok(),
                })
            },
        )
        .unwrap_or_default();
    Ok(StorageStats {
        backend: "postgres",
        total_bytes,
        connections,
        max_connections,
        tables,
    })
}

fn database_total(db_bytes: Option<u64>, wal_bytes: Option<u64>) -> Option<u64> {
    db_bytes.map(|bytes| bytes.saturating_add(wal_bytes.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::database_total;

    #[test]
    fn a_wal_size_without_the_database_size_stays_unknown() {
        assert_eq!(database_total(None, Some(0)), None);
        assert_eq!(database_total(None, Some(4096)), None);
        assert_eq!(database_total(None, None), None);
        assert_eq!(database_total(Some(8192), None), Some(8192));
        assert_eq!(database_total(Some(8192), Some(4096)), Some(12288));
    }
}
