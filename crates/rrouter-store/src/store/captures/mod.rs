mod blocks;

use crate::backend::{sql_u64, DbTx, DbValue};
use crate::db_params;
use crate::store::{lock_captures_shared, lock_request, now, uuid_col, Store};
use blocks::{resolve_texts, upsert_blocks, Blocked};
use rrouter_core::Result;
use uuid::Uuid;

pub use blocks::CaptureSweep;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub request_headers: Option<String>,
    pub request_body: String,
    pub response_body: Option<String>,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub request_truncated: bool,
    pub response_truncated: bool,
    pub request_anatomy: Option<String>,
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn record_capture_request(
        &self,
        request_id: Uuid,
        ts: i64,
        headers: Option<&str>,
        body: &str,
        bytes: u64,
        truncated: bool,
        anatomy: Option<&str>,
    ) -> Result<()> {
        let _permit = self.capture_write_permit().await?;
        let headers_owned = headers.map(str::to_owned);
        let body_owned = body.to_string();
        let anatomy_owned = anatomy.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let headers = headers_owned.as_deref();
            let body = Blocked::encode(Some(body_owned.as_str()))?;
            let anatomy = Blocked::encode(anatomy_owned.as_deref())?;
            let mut blocks = body.blocks;
            blocks.extend(anatomy.blocks);

            let id = request_id.to_string();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            lock_captures_shared(&mut tx)?;
            lock_request(&mut tx, &id)?;
            upsert_blocks(&mut tx, &blocks)?;
            tx.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_headers, request_body, request_body_blocks, \
                  request_bytes, request_truncated, request_anatomy, request_anatomy_blocks, \
                  created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   ts = excluded.ts, request_headers = excluded.request_headers, \
                   request_body = excluded.request_body, \
                   request_body_blocks = excluded.request_body_blocks, \
                   request_bytes = excluded.request_bytes, \
                   request_truncated = excluded.request_truncated, \
                   request_anatomy = excluded.request_anatomy, \
                   request_anatomy_blocks = excluded.request_anatomy_blocks, \
                   updated_at = excluded.updated_at",
                db_params![
                    id.as_str(),
                    ts,
                    headers,
                    body.text.as_deref().unwrap_or(""),
                    DbValue::Blob(body.refs),
                    sql_u64(bytes),
                    truncated as i64,
                    anatomy.text,
                    DbValue::Blob(anatomy.refs)
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn record_capture_response(
        &self,
        request_id: Uuid,
        body: &str,
        bytes: u64,
        truncated: bool,
    ) -> Result<()> {
        let _permit = self.capture_write_permit().await?;
        let body_owned = body.to_string();
        self.write(move |s| -> Result<()> {
            let body = Blocked::encode(Some(body_owned.as_str()))?;

            let id = request_id.to_string();
            let now = now();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            lock_captures_shared(&mut tx)?;
            lock_request(&mut tx, &id)?;
            upsert_blocks(&mut tx, &body.blocks)?;
            tx.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, response_body, response_body_blocks, response_bytes, \
                  response_truncated, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   response_body = excluded.response_body, \
                   response_body_blocks = excluded.response_body_blocks, \
                   response_bytes = excluded.response_bytes, \
                   response_truncated = excluded.response_truncated, \
                   updated_at = excluded.updated_at",
                db_params![
                    id.as_str(),
                    now,
                    body.text.as_deref().unwrap_or(""),
                    DbValue::Blob(body.refs),
                    sql_u64(bytes),
                    truncated as i64
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn capture_by_request(&self, request_id: Uuid) -> Result<Option<CaptureRecord>> {
        self.write(move |s| -> Result<Option<CaptureRecord>> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            if tx.is_postgres() {
                tx.execute(
                    "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY",
                    db_params![],
                )?;
            }
            let row = tx.query_optional(
                "SELECT request_id, ts, request_headers, request_body, request_body_blocks, \
                        response_body, response_body_blocks, request_bytes, response_bytes, \
                        request_truncated, response_truncated, request_anatomy, \
                        request_anatomy_blocks \
                 FROM request_captures WHERE request_id = ?1",
                db_params![request_id.to_string()],
                |r| {
                    Ok(StoredCapture {
                        request_id: uuid_col(r.get(0)?)?,
                        ts: r.get(1)?,
                        request_headers: r.get(2)?,
                        request_body: r.get(3)?,
                        request_body_blocks: r.get(4)?,
                        response_body: r.get(5)?,
                        response_body_blocks: r.get(6)?,
                        request_bytes: r.get_u64(7)?,
                        response_bytes: r.get_u64(8)?,
                        request_truncated: r.get::<i64>(9)? != 0,
                        response_truncated: r.get::<i64>(10)? != 0,
                        request_anatomy: r.get(11)?,
                        request_anatomy_blocks: r.get(12)?,
                    })
                },
            )?;
            let out = match row {
                None => None,
                Some(stored) => Some(stored.resolve(&mut tx)?),
            };
            tx.commit()?;
            Ok(out)
        })
        .await
    }
}

struct StoredCapture {
    request_id: Uuid,
    ts: i64,
    request_headers: Option<String>,
    request_body: Option<String>,
    request_body_blocks: Option<Vec<u8>>,
    response_body: Option<String>,
    response_body_blocks: Option<Vec<u8>>,
    request_bytes: u64,
    response_bytes: u64,
    request_truncated: bool,
    response_truncated: bool,
    request_anatomy: Option<String>,
    request_anatomy_blocks: Option<Vec<u8>>,
}

impl StoredCapture {
    fn resolve(self, tx: &mut DbTx<'_>) -> Result<CaptureRecord> {
        let [body, response, anatomy] = resolve_texts(
            tx,
            [
                self.request_body_blocks.as_deref(),
                self.response_body_blocks.as_deref(),
                self.request_anatomy_blocks.as_deref(),
            ],
        )?;
        Ok(CaptureRecord {
            request_id: self.request_id,
            ts: self.ts,
            request_headers: self.request_headers,
            request_body: body.or(self.request_body).unwrap_or_default(),
            response_body: response.or(self.response_body),
            request_bytes: self.request_bytes,
            response_bytes: self.response_bytes,
            request_truncated: self.request_truncated,
            response_truncated: self.response_truncated,
            request_anatomy: anatomy.or(self.request_anatomy),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::blocks::BLOCK_BYTES;
    use crate::store::writer::{AttemptRecord, UsageRecord};
    use crate::store::Store;
    use uuid::Uuid;

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    pub(crate) fn usage(request_id: Uuid, ts: i64) -> UsageRecord {
        UsageRecord {
            id: None,
            ts,
            request_id: Some(request_id),
            trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".into()),
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 5,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: Some("stop".into()),
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        }
    }

    fn attempt(request_id: Uuid, ts: i64) -> AttemptRecord {
        AttemptRecord {
            id: None,
            request_id,
            ts,
            attempt: 1,
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            status: 200,
            error: None,
            latency_ms: 5,
            key_id: None,
        }
    }

    #[test]
    fn capture_upserts_and_reads_back() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_capture_request(
            rid,
            ts,
            Some(r#"{"authorization":"[redacted]"}"#),
            r#"{"messages":[]}"#,
            15,
            false,
            None,
        ))
        .expect("request half");
        block(store.record_capture_request(
            rid,
            ts,
            None,
            r#"{"messages":[1]}"#,
            16,
            true,
            Some(r#"{"total":{"bytes":16}}"#),
        ))
        .expect("retry");
        block(store.record_capture_response(rid, "data: {}\n\n", 10, false))
            .expect("response half");

        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, r#"{"messages":[1]}"#);
        assert_eq!(captured.response_body.as_deref(), Some("data: {}\n\n"));
        assert!(captured.request_truncated);
        assert!(!captured.response_truncated);
        assert_eq!(captured.request_bytes, 16);
        assert_eq!(captured.response_bytes, 10);
        assert_eq!(
            captured.request_anatomy.as_deref(),
            Some(r#"{"total":{"bytes":16}}"#)
        );

        let rows: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM request_captures", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn response_half_inserts_when_request_half_is_missing() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        block(store.record_capture_response(rid, "{}", 2, false)).expect("response");
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, "");
        assert_eq!(captured.response_body.as_deref(), Some("{}"));
    }

    #[test]
    fn delete_usage_removes_capture_and_attempts() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_usage(&usage(rid, ts))).expect("usage");
        block(store.record_attempt(&attempt(rid, ts))).expect("attempt");
        block(store.record_capture_request(rid, ts, None, "prompt", 6, false, None))
            .expect("capture");
        let id = block(store.usage_by_request(rid))
            .expect("read usage")
            .expect("row")
            .id
            .expect("id");

        assert!(block(store.delete_usage(id)).expect("delete"));
        assert!(block(store.usage_by_request(rid)).expect("usage").is_none());
        assert!(block(store.capture_by_request(rid))
            .expect("capture")
            .is_none());
        assert!(block(store.attempts_for(rid)).expect("attempts").is_empty());
        assert!(!block(store.delete_usage(id)).expect("missing id"));
    }

    #[test]
    fn retention_prunes_captures_with_usage() {
        let store = Store::open_in_memory().expect("store");
        let old = Uuid::new_v4();
        let kept = Uuid::new_v4();
        for (rid, ts) in [(old, 100), (kept, 10_000)] {
            block(store.record_usage(&usage(rid, ts))).expect("usage");
            block(store.record_capture_request(rid, ts, None, "body", 4, false, None))
                .expect("capture");
        }
        let usage = block(store.prune_usage(500)).expect("prune");
        assert_eq!(usage, 1);
        assert!(
            block(store.capture_by_request(old)).expect("old").is_some(),
            "captures have their own switch"
        );
        assert_eq!(
            block(store.capture_sweep(Some(500)))
                .expect("sweep")
                .captures,
            1
        );
        assert!(block(store.capture_by_request(old)).expect("old").is_none());
        assert!(block(store.capture_by_request(kept))
            .expect("kept")
            .is_some());
    }

    fn shared_prefix() -> String {
        let mut text = String::new();
        while text.len() < 63 * 1024 {
            text.push_str(
                "{\"type\":\"function\",\"function\":{\"name\":\"read_file\",\
                 \"description\":\"Read a file from disk and return its text\"}}\n",
            );
        }
        text
    }

    fn count(store: &Store, sql: &str) -> i64 {
        store
            .conn()
            .query_row(sql, [], |r| r.get(0))
            .expect("count")
    }

    fn insert_plain(store: &Store, rid: Uuid, ts: i64, body: &str) {
        store
            .conn()
            .execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_body, created_at, updated_at) VALUES (?1, ?2, ?3, ?2, ?2)",
                rusqlite::params![rid.to_string(), ts, body],
            )
            .expect("insert plain row");
    }

    #[test]
    fn repeated_bodies_share_their_blocks() {
        let store = Store::open_in_memory().expect("store");
        let prefix = shared_prefix();
        let mut plain = 0usize;
        for i in 0..200i64 {
            let body = format!("{prefix}\"call\":{i}");
            plain += body.len();
            block(store.record_capture_request(
                Uuid::new_v4(),
                1_700_000_000 + i,
                None,
                &body,
                body.len() as u64,
                false,
                None,
            ))
            .expect("capture");
        }
        let stored = count(
            &store,
            "SELECT (SELECT COALESCE(SUM(length(bytes)), 0) FROM capture_blocks) \
                    + (SELECT COALESCE(SUM(length(request_body_blocks)), 0) \
                       FROM request_captures)",
        );
        let blocks = count(&store, "SELECT COUNT(*) FROM capture_blocks");
        let refs = count(
            &store,
            "SELECT COALESCE(SUM(length(request_body_blocks)), 0) / 16 FROM request_captures",
        );
        println!(
            "repeated_bodies_share_their_blocks: plain {plain} B, stored {stored} B, \
             blocks {blocks}, block references {refs}, saving {}x",
            plain / stored.max(1) as usize
        );
        assert!(
            blocks * 4 < refs,
            "blocks {blocks} must be far fewer than {refs} references"
        );
        assert!(
            (stored as usize) * 10 <= plain,
            "stored {stored} of {plain} plain bytes"
        );
    }

    #[test]
    fn bodies_round_trip_across_a_split_character() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let body = format!("aa{}", "€".repeat(3000));
        let response = format!("bb{}", "😀".repeat(2000));
        let anatomy = format!("xx{}", "€".repeat(1500));
        assert!(body.len() > BLOCK_BYTES && !body.is_char_boundary(BLOCK_BYTES));
        block(store.record_capture_request(
            rid,
            1_700_000_000,
            Some(r#"{"authorization":"[redacted]"}"#),
            &body,
            body.len() as u64,
            false,
            Some(&anatomy),
        ))
        .expect("request half");
        block(store.record_capture_response(rid, &response, response.len() as u64, false))
            .expect("response half");
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, body);
        assert_eq!(captured.response_body.as_deref(), Some(response.as_str()));
        assert_eq!(captured.request_anatomy.as_deref(), Some(anatomy.as_str()));
        assert_eq!(
            captured.request_headers.as_deref(),
            Some(r#"{"authorization":"[redacted]"}"#)
        );
    }

    #[test]
    fn plain_rows_still_read() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let body = format!("plain{}", "€".repeat(4000));
        insert_plain(&store, rid, 1_700_000_000, &body);
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, body);
        assert_eq!(captured.response_body, None);
        assert_eq!(captured.request_anatomy, None);
    }

    #[test]
    fn conversion_resumes_after_a_stop() {
        let store = Store::open_in_memory().expect("store");
        let mut rows = Vec::new();
        for i in 0..6i64 {
            let rid = Uuid::new_v4();
            let body = format!("{}{i}", "€".repeat(3000));
            insert_plain(&store, rid, 1_700_000_000 + i, &body);
            rows.push((rid, body));
        }
        assert_eq!(block(store.convert_capture_blocks(2)).expect("first"), 2);
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM request_captures WHERE request_body_blocks IS NULL"
            ),
            4
        );
        let mut converted = 0usize;
        loop {
            let n = block(store.convert_capture_blocks(2)).expect("next");
            if n == 0 {
                break;
            }
            converted += n;
        }
        assert_eq!(converted, 4);
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM request_captures WHERE request_body <> '' \
                    OR request_anatomy <> ''"
            ),
            0
        );
        for (rid, body) in &rows {
            let captured = block(store.capture_by_request(*rid))
                .expect("read")
                .expect("row");
            assert_eq!(captured.request_body, *body);
        }
        assert_eq!(block(store.convert_capture_blocks(2)).expect("settled"), 0);
    }

    #[test]
    fn prune_keeps_blocks_a_kept_capture_uses() {
        let store = Store::open_in_memory().expect("store");
        let old = Uuid::new_v4();
        let kept = Uuid::new_v4();
        let body = shared_prefix();
        for (rid, ts) in [(old, 100), (kept, 20_000)] {
            block(store.record_capture_request(
                rid,
                ts,
                None,
                &body,
                body.len() as u64,
                false,
                None,
            ))
            .expect("capture");
        }
        assert_eq!(
            block(store.capture_sweep(Some(500)))
                .expect("sweep")
                .captures,
            1
        );
        let captured = block(store.capture_by_request(kept))
            .expect("read")
            .expect("kept");
        assert_eq!(captured.request_body, body);
    }

    #[test]
    fn a_sweep_keeps_blocks_a_kept_capture_uses() {
        let store = Store::open_in_memory().expect("store");
        let deleted = Uuid::new_v4();
        let kept = Uuid::new_v4();
        let body = shared_prefix();
        let ts = 1_700_000_000;
        for rid in [deleted, kept] {
            block(store.record_usage(&usage(rid, ts))).expect("usage");
            block(store.record_capture_request(
                rid,
                ts,
                None,
                &body,
                body.len() as u64,
                false,
                None,
            ))
            .expect("capture");
        }
        let blocks = count(&store, "SELECT COUNT(*) FROM capture_blocks");
        assert!(blocks > 0);
        let id = block(store.usage_by_request(deleted))
            .expect("usage read")
            .expect("row")
            .id
            .expect("id");
        assert!(block(store.delete_usage(id)).expect("delete"));
        assert_eq!(
            block(store.capture_sweep(None)).expect("sweep").blocks,
            0,
            "a block a kept capture still uses must survive cleanup"
        );
        let captured = block(store.capture_by_request(kept))
            .expect("read")
            .expect("kept");
        assert_eq!(captured.request_body, body);

        let id = block(store.usage_by_request(kept))
            .expect("usage read")
            .expect("row")
            .id
            .expect("id");
        assert!(block(store.delete_usage(id)).expect("delete"));
        assert_eq!(
            block(store.capture_sweep(None)).expect("sweep").blocks,
            blocks as usize,
            "with every capture gone the sweep removes every block"
        );
        assert_eq!(count(&store, "SELECT COUNT(*) FROM capture_blocks"), 0);
    }

    #[test]
    fn deleted_usage_leaves_no_blocks_after_the_sweep() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        let body = shared_prefix();
        block(store.record_usage(&usage(rid, ts))).expect("usage");
        block(store.record_capture_request(rid, ts, None, &body, body.len() as u64, false, None))
            .expect("capture");
        let blocks = count(&store, "SELECT COUNT(*) FROM capture_blocks");
        assert!(blocks > 0);
        let id = block(store.usage_by_request(rid))
            .expect("usage read")
            .expect("row")
            .id
            .expect("id");
        assert!(block(store.delete_usage(id)).expect("delete"));
        assert_eq!(
            block(store.capture_sweep(None)).expect("sweep").blocks,
            blocks as usize
        );
        assert_eq!(count(&store, "SELECT COUNT(*) FROM capture_blocks"), 0);
    }

    #[test]
    fn conversion_keeps_a_response_that_lands_first() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        let body = format!("{}{rid}", shared_prefix());
        let response = format!("data: {}\n\n", "r".repeat(9_000));
        insert_plain(&store, rid, ts, &body);
        block(store.record_capture_response(rid, &response, response.len() as u64, false))
            .expect("response lands before the conversion");
        assert_eq!(block(store.convert_capture_blocks(10)).expect("convert"), 1);
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, body);
        assert_eq!(captured.response_body.as_deref(), Some(response.as_str()));
        assert!(
            count(&store, "SELECT COUNT(*) FROM capture_blocks") > 0,
            "the converted halves are stored as blocks"
        );
    }

    #[test]
    fn conversion_waits_for_a_capture_to_age() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let body = format!("{}{rid}", shared_prefix());
        insert_plain(&store, rid, crate::store::now(), &body);
        assert_eq!(block(store.convert_capture_blocks(10)).expect("convert"), 0);
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM request_captures WHERE request_body_blocks IS NULL"
            ),
            1,
            "a capture younger than the conversion age is left alone"
        );
    }

    #[test]
    fn conversion_of_a_deleted_row_writes_nothing() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        let body = shared_prefix();
        insert_plain(&store, rid, ts, &body);
        {
            let conn = store.conn();
            conn.execute(
                "DELETE FROM request_captures WHERE request_id = ?1",
                rusqlite::params![rid.to_string()],
            )
            .expect("delete the row");
        }
        assert_eq!(block(store.convert_capture_blocks(10)).expect("convert"), 0);
        assert_eq!(
            count(&store, "SELECT COUNT(*) FROM capture_blocks"),
            0,
            "a row that is gone leaves no blocks"
        );
    }

    #[test]
    fn blocks_shrink_the_database() {
        let dir = std::env::temp_dir().join(format!("rrouter-blocks-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let blocked_path = dir.join("blocked.db");
        let plain_path = dir.join("plain.db");
        let empty_path = dir.join("empty.db");
        let prefix = shared_prefix();
        let mut bodies = Vec::new();
        for i in 0..100i64 {
            bodies.push(format!("{prefix}\"call\":{i}"));
        }
        {
            let store = Store::open(&blocked_path, None).expect("blocked store");
            for (i, body) in bodies.iter().enumerate() {
                block(store.record_capture_request(
                    Uuid::new_v4(),
                    1_700_000_000 + i as i64,
                    None,
                    body,
                    body.len() as u64,
                    false,
                    None,
                ))
                .expect("capture");
            }
        }
        {
            let store = Store::open(&plain_path, None).expect("plain store");
            for (i, body) in bodies.iter().enumerate() {
                insert_plain(&store, Uuid::new_v4(), 1_700_000_000 + i as i64, body);
            }
        }
        drop(Store::open(&empty_path, None).expect("empty store"));
        let empty = db_bytes(&empty_path);
        let blocked = db_bytes(&blocked_path);
        let plain = db_bytes(&plain_path);
        let blocked_captures = blocked.saturating_sub(empty);
        let plain_captures = plain.saturating_sub(empty);
        println!(
            "blocks_shrink_the_database: empty {empty} B; captures table + blocks + indexes \
             {blocked_captures} B against plain {plain_captures} B, saving {}x",
            plain_captures / blocked_captures.max(1)
        );
        assert!(
            blocked_captures * 5 < plain_captures,
            "captures cost {blocked_captures} B with blocks against {plain_captures} B plain"
        );
        assert!(
            blocked * 2 < plain,
            "whole file {blocked} B against {plain} B"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn db_bytes(path: &std::path::Path) -> u64 {
        ["", "-wal", "-shm"]
            .iter()
            .filter_map(|suffix| {
                std::fs::metadata(format!("{}{suffix}", path.display()))
                    .ok()
                    .map(|meta| meta.len())
            })
            .sum()
    }

    #[test]
    fn a_missing_or_corrupt_block_is_an_error() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let body = shared_prefix();
        block(store.record_capture_request(
            rid,
            1_700_000_000,
            None,
            &body,
            body.len() as u64,
            false,
            None,
        ))
        .expect("capture");
        store
            .conn()
            .execute("UPDATE capture_blocks SET bytes = X'00'", [])
            .expect("corrupt");
        let err = block(store.capture_by_request(rid)).expect_err("corrupt block");
        assert!(format!("{err}").contains("capture block"), "message: {err}");
        store
            .conn()
            .execute("DELETE FROM capture_blocks", [])
            .expect("delete blocks");
        let err = block(store.capture_by_request(rid)).expect_err("missing block");
        assert!(format!("{err}").contains("is missing"), "message: {err}");
    }
}
