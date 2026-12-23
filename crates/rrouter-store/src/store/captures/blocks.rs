use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

use rrouter_core::{Error, Result};

use crate::backend::{placeholders, ConnGuard, DbTx, DbValue};
use crate::db_params;

use crate::store::{lock_captures_exclusive, lock_captures_shared, lock_request, now, Store};

pub(super) const BLOCK_BYTES: usize = 4096;

const KEY_BYTES: usize = 16;
const MAX_REFS_BYTES: usize = 64 * 1024;
const INSERT_ROWS: usize = 100;
const READ_KEYS: usize = 400;
const SCAN_PAGE: usize = 8000;
const SQL_BATCH: usize = 2000;
const REF_PAGE: i64 = 1000;
const PRUNE_CHUNK: i64 = 5000;
const CONVERT_AGE_SECS: i64 = 3600;
const CONVERT_SCAN_MISSES: usize = 8;

type CaptureLists = (String, Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureSweep {
    pub captures: usize,
    pub blocks: usize,
}

pub(super) struct Blocked {
    pub(super) text: Option<String>,
    pub(super) refs: Vec<u8>,
    pub(super) blocks: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Blocked {
    pub(super) fn encode(text: Option<&str>) -> Result<Self> {
        let Some(text) = text else {
            return Ok(Self {
                text: None,
                refs: Vec::new(),
                blocks: Vec::new(),
            });
        };
        let blocks = text.len().div_ceil(BLOCK_BYTES);
        if text.len() < BLOCK_BYTES || blocks * KEY_BYTES > MAX_REFS_BYTES {
            return Ok(Self {
                text: Some(text.to_string()),
                refs: Vec::new(),
                blocks: Vec::new(),
            });
        }
        let mut refs = Vec::with_capacity((text.len() / BLOCK_BYTES + 1) * KEY_BYTES);
        let mut blocks = Vec::with_capacity(text.len() / BLOCK_BYTES + 1);
        for chunk in text.as_bytes().chunks(BLOCK_BYTES) {
            let key = key_of(chunk);
            refs.extend_from_slice(&key);
            blocks.push((key, compress(chunk)?));
        }
        Ok(Self {
            text: Some(String::new()),
            refs,
            blocks,
        })
    }
}

pub(super) fn upsert_blocks(tx: &mut DbTx<'_>, blocks: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {
    if blocks.is_empty() {
        return Ok(());
    }
    let mut unique: Vec<&(Vec<u8>, Vec<u8>)> = Vec::with_capacity(blocks.len());
    let mut known: HashSet<&[u8]> = HashSet::with_capacity(blocks.len());
    for block in blocks {
        if known.insert(block.0.as_slice()) {
            unique.push(block);
        }
    }
    unique.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for chunk in unique.chunks(INSERT_ROWS) {
        let values: Vec<String> = (0..chunk.len())
            .map(|i| format!("(?{}, ?{})", i * 2 + 1, i * 2 + 2))
            .collect();
        let sql = format!(
            "INSERT INTO capture_blocks (hash, bytes) VALUES {} ON CONFLICT(hash) DO NOTHING",
            values.join(", ")
        );
        let mut params = Vec::with_capacity(chunk.len() * 2);
        for (key, bytes) in chunk {
            params.push(DbValue::Blob(key.to_vec()));
            params.push(DbValue::Blob(bytes.to_vec()));
        }
        tx.execute(&sql, &params)?;
    }
    Ok(())
}

pub(super) fn resolve_texts(
    tx: &mut DbTx<'_>,
    refs: [Option<&[u8]>; 3],
) -> Result<[Option<String>; 3]> {
    let active: Vec<usize> = refs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.is_some_and(|r| !r.is_empty()))
        .map(|(idx, _)| idx)
        .collect();
    if active.is_empty() {
        return Ok([None, None, None]);
    }
    let lists: Vec<Vec<&[u8]>> = active
        .iter()
        .map(|idx| ref_keys(refs[*idx].unwrap_or_default()))
        .collect::<Result<_>>()?;
    let mut wanted: Vec<&[u8]> = Vec::new();
    let mut seen: HashSet<&[u8]> = HashSet::new();
    for list in &lists {
        for key in list {
            if seen.insert(key) {
                wanted.push(key);
            }
        }
    }

    let mut found: HashMap<Vec<u8>, Vec<u8>> = HashMap::with_capacity(wanted.len());
    for chunk in wanted.chunks(READ_KEYS) {
        let values: Vec<String> = (0..chunk.len()).map(|i| format!("?{}", i + 1)).collect();
        let sql = format!(
            "SELECT hash, bytes FROM capture_blocks WHERE hash IN ({})",
            values.join(", ")
        );
        let params: Vec<DbValue> = chunk
            .iter()
            .map(|key| DbValue::Blob(key.to_vec()))
            .collect();
        let rows: Vec<(Vec<u8>, Vec<u8>)> =
            tx.query_all(&sql, &params, |r| Ok((r.get(0)?, r.get(1)?)))?;
        for (key, bytes) in rows {
            found.insert(key, bytes);
        }
    }

    let mut out: [Option<String>; 3] = [None, None, None];
    for (slot, list) in active.iter().zip(lists) {
        let mut bytes = Vec::new();
        for key in list {
            let stored = found.get(key).ok_or_else(|| {
                Error::Store(format!("capture block {} is missing", hex::encode(key)))
            })?;
            let start = bytes.len();
            decompress_into(key, stored, &mut bytes)?;
            if key_of(&bytes[start..]) != key {
                return Err(Error::Store(format!(
                    "capture block {} does not match its hash",
                    hex::encode(key)
                )));
            }
        }
        out[*slot] =
            Some(String::from_utf8(bytes).map_err(|e| {
                Error::Store(format!("capture block text is not valid utf-8: {e}"))
            })?);
    }
    Ok(out)
}

impl Store {
    pub async fn capture_sweep(&self, cutoff: Option<i64>) -> Result<CaptureSweep> {
        self.write(move |s| -> Result<CaptureSweep> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            lock_captures_exclusive(&mut tx)?;
            let captures = match cutoff {
                Some(cutoff) => prune_capture_rows(&mut tx, cutoff)?,
                None => 0,
            };
            let referenced = read_references(&mut tx)?;
            let blocks = delete_unreachable(&mut tx, &referenced)?;
            tx.commit()?;
            Ok(CaptureSweep { captures, blocks })
        })
        .await
    }

    pub async fn convert_capture_blocks(&self, limit: usize) -> Result<usize> {
        let want = limit.max(1);
        self.write(move |s| -> Result<usize> {
            let safe = now().saturating_sub(CONVERT_AGE_SECS);
            let mut conn = s.db_conn()?;
            let mut done = 0usize;
            let mut missed = 0usize;
            let mut after = String::new();
            while done < want && missed < CONVERT_SCAN_MISSES {
                let fetch = want - done;
                let rows: Vec<String> = conn.query_all(
                    "SELECT request_id FROM request_captures \
                     WHERE request_id > ?3 AND ts < ?1 \
                       AND (request_body_blocks IS NULL OR response_body_blocks IS NULL \
                        OR request_anatomy_blocks IS NULL) \
                     ORDER BY request_id LIMIT ?2",
                    db_params![safe, fetch as i64, after.as_str()],
                    |r| r.get(0),
                )?;
                let full = rows.len() >= fetch;
                if let Some(last) = rows.last() {
                    after = last.clone();
                }
                for id in rows {
                    match convert_row(&mut conn, &id) {
                        Ok(true) => done += 1,
                        Ok(false) => {}
                        Err(e) => {
                            tracing::warn!(
                                request_id = %id,
                                error = %e,
                                "capture block conversion could not convert a row"
                            );
                            match mark_processed(&mut conn, &id) {
                                Ok(true) => done += 1,
                                Ok(false) => {}
                                Err(e) => {
                                    tracing::warn!(
                                        request_id = %id,
                                        error = %e,
                                        "capture block conversion could not mark a row"
                                    );
                                    missed += 1;
                                }
                            }
                        }
                    }
                }
                if !full {
                    break;
                }
            }
            Ok(done)
        })
        .await
    }
}

fn prune_capture_rows(tx: &mut DbTx<'_>, cutoff: i64) -> Result<usize> {
    let mut total = 0usize;
    loop {
        let deleted = tx.execute(
            "DELETE FROM request_captures WHERE request_id IN \
             (SELECT request_id FROM request_captures WHERE ts < ?1 LIMIT ?2)",
            db_params![cutoff, PRUNE_CHUNK],
        )?;
        total += deleted;
        if deleted < PRUNE_CHUNK as usize {
            return Ok(total);
        }
    }
}

fn read_references(tx: &mut DbTx<'_>) -> Result<HashSet<[u8; KEY_BYTES]>> {
    let mut referenced: HashSet<[u8; KEY_BYTES]> = HashSet::new();
    let mut after = String::new();
    loop {
        let page: Vec<CaptureLists> = tx.query_all(
            "SELECT request_id, request_body_blocks, response_body_blocks, \
                    request_anatomy_blocks \
             FROM request_captures WHERE request_id > ?1 \
             ORDER BY request_id LIMIT ?2",
            db_params![after.as_str(), REF_PAGE],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if page.is_empty() {
            break;
        }
        let full = page.len() as i64 >= REF_PAGE;
        for (id, body, response, anatomy) in page {
            after = id;
            for list in [body, response, anatomy].into_iter().flatten() {
                for key in list.chunks(KEY_BYTES) {
                    if let Some(hash) = reference_hash(key) {
                        referenced.insert(hash);
                    }
                }
            }
        }
        if !full {
            break;
        }
    }
    Ok(referenced)
}

fn delete_unreachable(tx: &mut DbTx<'_>, referenced: &HashSet<[u8; KEY_BYTES]>) -> Result<usize> {
    let mut after: Vec<u8> = Vec::new();
    let mut removed = 0usize;
    loop {
        let page: Vec<Vec<u8>> = tx.query_all(
            "SELECT hash FROM capture_blocks WHERE hash > ?1 \
             ORDER BY hash LIMIT ?2",
            db_params![DbValue::Blob(after.clone()), SCAN_PAGE as i64],
            |r| r.get(0),
        )?;
        if page.is_empty() {
            break;
        }
        let full = page.len() >= SCAN_PAGE;
        after = page.last().cloned().unwrap_or_default();
        let doomed: Vec<Vec<u8>> = page
            .into_iter()
            .filter(|key| match reference_hash(key) {
                Some(hash) => !referenced.contains(&hash),
                None => true,
            })
            .collect();
        for chunk in doomed.chunks(SQL_BATCH) {
            let marks = placeholders(chunk.len());
            let params: Vec<DbValue> = chunk.iter().map(|key| DbValue::Blob(key.clone())).collect();
            removed += tx.execute(
                &format!("DELETE FROM capture_blocks WHERE hash IN ({marks})"),
                &params,
            )?;
        }
        if !full {
            break;
        }
    }
    Ok(removed)
}

fn mark_processed(conn: &mut ConnGuard<'_>, id: &str) -> Result<bool> {
    let mut tx = conn.transaction()?;
    lock_captures_shared(&mut tx)?;
    lock_request(&mut tx, id)?;
    let empty = DbValue::Blob(Vec::new());
    let marked = tx.execute(
        "UPDATE request_captures SET \
           request_body_blocks = COALESCE(request_body_blocks, ?2), \
           response_body_blocks = COALESCE(response_body_blocks, ?2), \
           request_anatomy_blocks = COALESCE(request_anatomy_blocks, ?2) \
         WHERE request_id = ?1",
        db_params![id, empty],
    )?;
    tx.commit()?;
    Ok(marked > 0)
}

fn convert_row(conn: &mut ConnGuard<'_>, id: &str) -> Result<bool> {
    let mut tx = conn.transaction()?;
    lock_captures_shared(&mut tx)?;
    lock_request(&mut tx, id)?;
    let stored = tx.query_optional(
        "SELECT request_body, response_body, request_anatomy, updated_at \
         FROM request_captures WHERE request_id = ?1",
        db_params![id],
        |r| {
            Ok((
                r.get::<Option<String>>(0)?,
                r.get::<Option<String>>(1)?,
                r.get::<Option<String>>(2)?,
                r.get::<i64>(3)?,
            ))
        },
    )?;
    let Some((body, response, anatomy, updated_at)) = stored else {
        return Ok(false);
    };
    let body = Blocked::encode(body.as_deref())?;
    let response = Blocked::encode(response.as_deref())?;
    let anatomy = Blocked::encode(anatomy.as_deref())?;
    let mut blocks = body.blocks;
    blocks.extend(response.blocks);
    blocks.extend(anatomy.blocks);
    upsert_blocks(&mut tx, &blocks)?;
    let written = tx.execute(
        "UPDATE request_captures SET \
           request_body = CASE WHEN request_body_blocks IS NULL \
             THEN ?2 ELSE request_body END, \
           request_body_blocks = CASE WHEN request_body_blocks IS NULL \
             THEN ?3 ELSE request_body_blocks END, \
           response_body = CASE WHEN response_body_blocks IS NULL \
             THEN ?4 ELSE response_body END, \
           response_body_blocks = CASE WHEN response_body_blocks IS NULL \
             THEN ?5 ELSE response_body_blocks END, \
           request_anatomy = CASE WHEN request_anatomy_blocks IS NULL \
             THEN ?6 ELSE request_anatomy END, \
           request_anatomy_blocks = CASE WHEN request_anatomy_blocks IS NULL \
             THEN ?7 ELSE request_anatomy_blocks END \
         WHERE request_id = ?1 AND updated_at = ?8",
        db_params![
            id,
            body.text.as_deref().unwrap_or(""),
            DbValue::Blob(body.refs),
            response.text,
            DbValue::Blob(response.refs),
            anatomy.text,
            DbValue::Blob(anatomy.refs),
            updated_at
        ],
    )?;
    if written == 0 {
        return Ok(false);
    }
    tx.commit()?;
    Ok(true)
}

fn reference_hash(key: &[u8]) -> Option<[u8; KEY_BYTES]> {
    if key.len() != KEY_BYTES {
        return None;
    }
    let mut hash = [0u8; KEY_BYTES];
    hash.copy_from_slice(key);
    Some(hash)
}

fn ref_keys(refs: &[u8]) -> Result<Vec<&[u8]>> {
    if !refs.len().is_multiple_of(KEY_BYTES) || refs.len() > MAX_REFS_BYTES {
        return Err(Error::Store("capture block list is corrupt".into()));
    }
    Ok(refs.chunks(KEY_BYTES).collect())
}

fn key_of(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes)[..KEY_BYTES].to_vec()
}

fn compress(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(bytes)
        .map_err(|e| Error::Store(format!("compress capture block: {e}")))?;
    encoder
        .finish()
        .map_err(|e| Error::Store(format!("compress capture block: {e}")))
}

fn decompress_into(key: &[u8], bytes: &[u8], out: &mut Vec<u8>) -> Result<()> {
    ZlibDecoder::new(bytes).read_to_end(out).map_err(|e| {
        Error::Store(format!(
            "capture block {} is corrupt: {e}",
            hex::encode(key)
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Store;
    use uuid::Uuid;

    const TS: i64 = 1_700_000_900;

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn body() -> String {
        format!(
            "{}{}",
            Uuid::new_v4(),
            "{\"role\":\"system\"}\n".repeat(2000)
        )
    }

    #[test]
    fn a_poison_row_is_skipped_and_the_batch_continues() {
        let store = Store::open_in_memory().expect("store");
        let mut ids: Vec<Uuid> = (0..4).map(|_| Uuid::new_v4()).collect();
        ids.sort();
        let poison = ids[0];
        let response = "r".repeat(30_000);
        block(store.record_capture_response(poison, &response, response.len() as u64, false))
            .expect("response");
        let inline = format!("{}{}", Uuid::new_v4(), "q".repeat(12_000));
        let mut plain = Vec::new();
        {
            let conn = store.conn();
            conn.execute(
                "UPDATE request_captures SET request_body = ?2, ts = ?3 WHERE request_id = ?1",
                rusqlite::params![poison.to_string(), inline, TS],
            )
            .expect("inline request");
            for rid in &ids[1..] {
                let body = format!("{}{}", Uuid::new_v4(), "p".repeat(9_000));
                conn.execute(
                    "INSERT INTO request_captures \
                     (request_id, ts, request_body, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?2, ?2)",
                    rusqlite::params![rid.to_string(), TS, body],
                )
                .expect("plain row");
                plain.push((*rid, body));
            }
            conn.execute_batch(&format!(
                "CREATE TRIGGER poison_capture BEFORE UPDATE OF request_body ON request_captures \
                 WHEN NEW.request_id = '{poison}' BEGIN SELECT RAISE(ABORT, 'poisoned row'); END;"
            ))
            .expect("trigger");
        }

        let baseline: i64 = {
            let conn = store.conn();
            conn.query_row("SELECT COUNT(*) FROM capture_blocks", [], |r| r.get(0))
                .expect("blocks")
        };
        assert!(baseline > 0, "the response half is stored as blocks");
        assert_eq!(
            block(store.convert_capture_blocks(1)).expect("first batch"),
            1,
            "the row that cannot be converted still fills its slot in the batch"
        );

        let captured = block(store.capture_by_request(poison))
            .expect("read")
            .expect("row");
        assert_eq!(
            captured.request_body, inline,
            "the unconverted request half is still readable from its text"
        );
        assert_eq!(
            captured.response_body.as_deref(),
            Some(response.as_str()),
            "the blocked response half is not overwritten"
        );
        {
            let conn = store.conn();
            let (text, refs): (String, Option<Vec<u8>>) = conn
                .query_row(
                    "SELECT request_body, request_body_blocks FROM request_captures \
                     WHERE request_id = ?1",
                    rusqlite::params![poison.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("poison row");
            assert_eq!(text, inline, "no empty text is written over the body");
            assert!(
                refs.is_some_and(|refs| refs.is_empty()),
                "the row is marked with an empty list, not a NULL left behind"
            );
            let stored: i64 = conn
                .query_row("SELECT COUNT(*) FROM capture_blocks", [], |r| r.get(0))
                .expect("blocks");
            assert_eq!(
                stored, baseline,
                "the blocks of the aborted transaction are rolled back"
            );
        }

        assert_eq!(
            block(store.convert_capture_blocks(10)).expect("other rows"),
            3
        );
        for (rid, body) in &plain {
            let captured = block(store.capture_by_request(*rid))
                .expect("read")
                .expect("row");
            assert_eq!(captured.request_body, *body);
        }
        assert_eq!(
            block(store.convert_capture_blocks(25)).expect("settled"),
            0,
            "a marked row is not selected again"
        );
    }

    #[test]
    fn a_failed_page_does_not_overshoot_the_batch() {
        let store = Store::open_in_memory().expect("store");
        let mut ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        ids.sort();
        let poison = ids[0];
        let poison_body = format!("{}{}", Uuid::new_v4(), "x".repeat(9_000));
        let mut plain = Vec::new();
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_body, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?2, ?2)",
                rusqlite::params![poison.to_string(), TS, poison_body],
            )
            .expect("poison row");
            for rid in &ids[1..] {
                let body = format!("{}{}", Uuid::new_v4(), "p".repeat(9_000));
                conn.execute(
                    "INSERT INTO request_captures \
                     (request_id, ts, request_body, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?2, ?2)",
                    rusqlite::params![rid.to_string(), TS, body],
                )
                .expect("plain row");
                plain.push((*rid, body));
            }
            conn.execute_batch(&format!(
                "CREATE TRIGGER poison_body BEFORE UPDATE OF request_body ON request_captures \
                   WHEN NEW.request_id = '{poison}' BEGIN SELECT RAISE(ABORT, 'poison'); END; \
                 CREATE TRIGGER poison_list BEFORE UPDATE OF request_body_blocks \
                   ON request_captures WHEN NEW.request_id = '{poison}' \
                   BEGIN SELECT RAISE(ABORT, 'poison'); END;"
            ))
            .expect("triggers");
        }

        assert_eq!(
            block(store.convert_capture_blocks(2)).expect("first batch"),
            2,
            "a page that loses a row to an error must not convert past the batch size"
        );
        assert_eq!(
            block(store.convert_capture_blocks(2)).expect("second batch"),
            2
        );
        assert_eq!(
            block(store.convert_capture_blocks(2)).expect("settled"),
            0,
            "the failed row is capped, not scanned over and over"
        );
        for (rid, body) in &plain {
            let captured = block(store.capture_by_request(*rid))
                .expect("read")
                .expect("row");
            assert_eq!(captured.request_body, *body);
        }
        let captured = block(store.capture_by_request(poison))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, poison_body);
    }

    #[test]
    fn a_row_lost_between_the_select_and_the_update_stores_no_blocks() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let body = body();
        {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO request_captures (request_id, ts, request_body, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?2, ?2)",
                rusqlite::params![rid.to_string(), TS, body],
            )
            .expect("plain row");
            conn.execute_batch(&format!(
                "CREATE TRIGGER steal BEFORE UPDATE ON request_captures \
                   WHEN NEW.request_id = '{rid}' \
                   BEGIN DELETE FROM request_captures WHERE request_id = OLD.request_id; \
                         SELECT RAISE(IGNORE); END;"
            ))
            .expect("trigger");
        }

        assert_eq!(
            block(store.convert_capture_blocks(5)).expect("convert"),
            0,
            "a row the update no longer matched is not counted as converted"
        );
        let blocks: i64 = {
            let conn = store.conn();
            conn.query_row("SELECT COUNT(*) FROM capture_blocks", [], |r| r.get(0))
                .expect("blocks")
        };
        assert_eq!(
            blocks, 0,
            "the blocks of a row that lost its update are rolled back"
        );
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, body, "the text is still readable");
        let refs: Option<Vec<u8>> = {
            let conn = store.conn();
            conn.query_row(
                "SELECT request_body_blocks FROM request_captures WHERE request_id = ?1",
                rusqlite::params![rid.to_string()],
                |r| r.get(0),
            )
            .expect("refs")
        };
        assert!(refs.is_none(), "the row stays for the next pass");
    }
}
