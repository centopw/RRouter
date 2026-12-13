use rrouter_core::{Error, Result};

use crate::backend::DbRow;
use crate::db_params;
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub id: i64,
    pub ts: i64,
    pub kind: String,
    pub actor: Option<String>,
    pub ip: Option<String>,
    pub detail: Option<String>,
}

fn row_to_event(r: &DbRow<'_>) -> Result<AuditEvent> {
    Ok(AuditEvent {
        id: r.get(0)?,
        ts: r.get(1)?,
        kind: r.get(2)?,
        actor: r.get(3)?,
        ip: r.get(4)?,
        detail: r.get(5)?,
    })
}

impl Store {
    pub async fn record_audit(
        &self,
        kind: &str,
        actor: Option<&str>,
        ip: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        let kind_owned = kind.to_string();
        let actor_owned = actor.map(str::to_owned);
        let ip_owned = ip.map(str::to_owned);
        let detail_owned = detail.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let kind = kind_owned.trim();
            if kind.is_empty() {
                return Err(Error::BadRequest("audit kind is required".into()));
            }
            let now = s.audit_now();
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO audit_events (ts, kind, actor, ip, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
                db_params![
                    now,
                    kind,
                    actor_owned.as_deref(),
                    ip_owned.as_deref(),
                    detail_owned.as_deref()
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn audit_events(
        &self,
        kind: Option<&str>,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<AuditEvent>> {
        let kind_owned = kind.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<Vec<AuditEvent>> {
            let limit = i64::try_from(limit.clamp(1, 500)).unwrap_or(200);
            let mut conn = s.read_conn()?;
            match before {
                Some(before) => conn.query_all(
                    "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
                     WHERE (CAST(?1 AS TEXT) IS NULL OR kind = ?1) AND id < ?3 ORDER BY id DESC LIMIT ?2",
                    db_params![kind_owned.as_deref(), limit, before],
                    row_to_event,
                ),
                None => conn.query_all(
                    "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
                     WHERE (CAST(?1 AS TEXT) IS NULL OR kind = ?1) ORDER BY id DESC LIMIT ?2",
                    db_params![kind_owned.as_deref(), limit],
                    row_to_event,
                ),
            }
        })
        .await
    }

    pub async fn prune_audit(&self, cutoff: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute("DELETE FROM audit_events WHERE ts < ?1", db_params![cutoff])
        })
        .await
    }

    pub async fn audit_event(&self, id: i64) -> Result<Option<AuditEvent>> {
        crate::store::db(self, move |s| -> Result<Option<AuditEvent>> {
            let mut conn = s.read_conn()?;
            conn.query_optional(
                "SELECT id, ts, kind, actor, ip, detail FROM audit_events WHERE id = ?1",
                db_params![id],
                row_to_event,
            )
        })
        .await
    }

    fn audit_now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}
