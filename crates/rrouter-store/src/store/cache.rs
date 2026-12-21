use crate::db_params;
use crate::store::Store;
use rrouter_core::Result;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub key: String,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub hits: u32,
}

pub const SEMANTIC_BODY_FORMAT_CANONICAL: &str = "canonical_v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheEntry {
    pub prompt_hash: String,
    pub embedding_model: String,
    pub provider: String,
    pub model: String,
    pub scope_key: String,
    pub constraint_hash: String,
    pub body_format: String,
    pub embedding: Vec<u8>,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticCacheScope<'a> {
    pub embedding_model: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub scope_key: &'a str,
    pub constraint_hash: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheHit {
    pub body: String,
    pub body_format: String,
}

pub type SemanticCacheRow = (i64, String, String, String, i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheCandidate {
    pub id: i64,
    pub embedding: Vec<u8>,
}

impl Store {
    pub async fn cache_get(&self, key: &str, now: i64) -> Result<Option<String>> {
        let key_owned = key.to_string();
        let row: Option<(String, i64, i64)> = self
            .read(move |_s, conn| {
                let key = key_owned.as_str();
                conn.query_optional(
                    "SELECT body, expires_at, created_at FROM response_cache WHERE key = ?1",
                    db_params![key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
            })
            .await?;
        let Some((body, expires_at, created_at)) = row else {
            return Ok(None);
        };
        if expires_at <= now {
            self.writer.cache_expire(key, now);
            return Ok(None);
        }
        self.writer.cache_hit(key, created_at);
        Ok(Some(body))
    }

    pub async fn cache_put(
        &self,
        key: &str,
        body: &str,
        created_at: i64,
        expires_at: i64,
        max_entries: usize,
    ) -> Result<()> {
        let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
        let key_owned = key.to_string();
        let body_owned = body.to_string();
        self.write(move |s| -> Result<()> {
            let key = key_owned.as_str();
            let body = body_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO response_cache (key, body, created_at, expires_at, hits) \
                 VALUES (?1, ?2, ?3, ?4, 0) \
                 ON CONFLICT(key) DO UPDATE SET \
                   body = excluded.body, created_at = excluded.created_at, \
                   expires_at = excluded.expires_at, hits = 0",
                db_params![key, body, created_at, expires_at],
            )?;
            conn.execute(
                "DELETE FROM response_cache WHERE expires_at <= ?1",
                db_params![created_at],
            )?;
            conn.execute(
                "DELETE FROM response_cache WHERE key IN ( \
                   SELECT key FROM response_cache WHERE key != ?2 ORDER BY created_at ASC, key ASC \
                   LIMIT CASE WHEN (SELECT count(*) FROM response_cache) > ?1 \
                     THEN (SELECT count(*) FROM response_cache) - ?1 ELSE 0 END)",
                db_params![max_entries, key],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn cache_entries(&self) -> Result<Vec<CacheEntry>> {
        self.drain().await?;
        self.write(move |s| -> Result<Vec<CacheEntry>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT key, body, created_at, expires_at, hits FROM response_cache \
                 ORDER BY created_at ASC, key ASC",
                db_params![],
                |r| {
                    Ok(CacheEntry {
                        key: r.get(0)?,
                        body: r.get(1)?,
                        created_at: r.get(2)?,
                        expires_at: r.get(3)?,
                        hits: u32::try_from(r.get::<i64>(4)?).unwrap_or(u32::MAX),
                    })
                },
            )
        })
        .await
    }

    pub async fn semantic_cache_put(
        &self,
        entry: &SemanticCacheEntry,
        max_entries: usize,
    ) -> Result<()> {
        let entry_owned = entry.clone();
        let evict_interval = (max_entries / 16).clamp(1, 64) as u64;
        let put_seq = self.semantic_puts.fetch_add(1, Ordering::Relaxed) + 1;
        let run_eviction = put_seq.is_multiple_of(evict_interval);
        self.write(move |s| -> Result<()> {
            let entry = &entry_owned;

            let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO semantic_cache \
                 (prompt_hash, embedding_model, provider, model, scope_key, constraint_hash, \
                  body_format, embedding, body, created_at, expires_at, hits) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0) \
                 ON CONFLICT(embedding_model, provider, model, scope_key, constraint_hash, prompt_hash) \
                 DO UPDATE SET \
                   body_format = excluded.body_format, embedding = excluded.embedding, \
                   body = excluded.body, created_at = excluded.created_at, \
                   expires_at = excluded.expires_at, hits = 0",
                db_params![
                    entry.prompt_hash.as_str(),
                    entry.embedding_model.as_str(),
                    entry.provider.as_str(),
                    entry.model.as_str(),
                    entry.scope_key.as_str(),
                    entry.constraint_hash.as_str(),
                    entry.body_format.as_str(),
                    entry.embedding.as_slice(),
                    entry.body.as_str(),
                    entry.created_at,
                    entry.expires_at,
                ],
            )?;
            if run_eviction {
                conn.execute(
                    "DELETE FROM semantic_cache WHERE expires_at <= ?1",
                    db_params![entry.created_at],
                )?;
                let total: i64 = conn.query_row(
                    "SELECT count(*) FROM semantic_cache",
                    db_params![],
                    |r| r.get(0),
                )?;
                let excess = total.saturating_sub(max_entries);
                if excess > 0 {
                    conn.execute(
                        "DELETE FROM semantic_cache WHERE id IN ( \
                           SELECT id FROM semantic_cache ORDER BY created_at ASC, id ASC LIMIT ?1)",
                        db_params![excess],
                    )?;
                }
            }
            Ok(())
        })
        .await
    }

    pub async fn semantic_cache_has_live(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
    ) -> Result<bool> {
        let scope_owned = (
            scope.embedding_model.to_string(),
            scope.provider.to_string(),
            scope.model.to_string(),
            scope.scope_key.to_string(),
            scope.constraint_hash.to_string(),
        );
        self.read(move |_s, conn| -> Result<bool> {
            let found: Option<i64> = conn.query_optional(
                "SELECT 1 FROM semantic_cache \
                 WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                   AND scope_key = ?4 AND constraint_hash = ?5 AND expires_at > ?6 \
                 LIMIT 1",
                db_params![
                    scope_owned.0.as_str(),
                    scope_owned.1.as_str(),
                    scope_owned.2.as_str(),
                    scope_owned.3.as_str(),
                    scope_owned.4.as_str(),
                    now
                ],
                |r| r.get(0),
            )?;
            Ok(found.is_some())
        })
        .await
    }

    pub async fn semantic_cache_scan(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
        limit: usize,
    ) -> Result<Vec<SemanticCacheCandidate>> {
        let scope_owned = (
            scope.embedding_model.to_string(),
            scope.provider.to_string(),
            scope.model.to_string(),
            scope.scope_key.to_string(),
            scope.constraint_hash.to_string(),
        );
        self.read(move |_s, conn| -> Result<Vec<SemanticCacheCandidate>> {
            let limit = i64::try_from(limit.clamp(1, 4096)).unwrap_or(1024);
            conn.query_all(
                "SELECT id, embedding FROM semantic_cache \
                     WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                       AND scope_key = ?4 AND constraint_hash = ?5 AND expires_at > ?6 \
                     ORDER BY id DESC LIMIT ?7",
                db_params![
                    scope_owned.0.as_str(),
                    scope_owned.1.as_str(),
                    scope_owned.2.as_str(),
                    scope_owned.3.as_str(),
                    scope_owned.4.as_str(),
                    now,
                    limit
                ],
                |r| {
                    Ok(SemanticCacheCandidate {
                        id: r.get(0)?,
                        embedding: r.get(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn semantic_cache_hit(&self, id: i64) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE semantic_cache SET hits = hits + 1 WHERE id = ?1",
                db_params![id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn semantic_cache_claim_hit(
        &self,
        id: i64,
        now: i64,
    ) -> Result<Option<SemanticCacheHit>> {
        self.write(move |s| -> Result<Option<SemanticCacheHit>> {
            s.db_conn()?.query_optional(
                "UPDATE semantic_cache SET hits = hits + 1 \
                 WHERE id = ?1 AND expires_at > ?2 RETURNING body, body_format",
                db_params![id, now],
                |r| {
                    Ok(SemanticCacheHit {
                        body: r.get(0)?,
                        body_format: r.get(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn semantic_cache_entries(&self) -> Result<Vec<SemanticCacheRow>> {
        self.write(move |s| -> Result<Vec<SemanticCacheRow>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT id, embedding_model, provider, model, expires_at FROM semantic_cache \
                 ORDER BY id ASC",
                db_params![],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
        })
        .await
    }
}

pub fn cache_key(payload: &str) -> String {
    hex::encode(Sha256::digest(payload.as_bytes()))
}
