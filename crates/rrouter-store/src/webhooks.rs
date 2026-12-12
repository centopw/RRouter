use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::backend::DbRow;
use crate::db_params;
use crate::store::Store;

pub const MAX_WEBHOOKS: i64 = 32;
pub const MAX_EVENT_TYPES: usize = 32;
pub const MAX_URL_LEN: usize = 2048;
pub const MAX_SECRET_ENV_LEN: usize = 128;
pub const MAX_PAYLOAD_LEN: usize = 256 * 1024;
pub const DELIVERY_LEASE_SECS: i64 = 120;
pub const OUTBOX_RETENTION_SECS: i64 = 7 * 86_400;

pub const STATUS_PENDING: &str = "pending";
pub const STATUS_DELIVERING: &str = "delivering";
pub const STATUS_DELIVERED: &str = "delivered";
pub const STATUS_UNMATCHED: &str = "unmatched";
pub const STATUS_DEAD: &str = "dead";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookEndpoint {
    pub id: Uuid,
    pub url: String,
    pub event_types: Vec<String>,
    pub secret_env: Option<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookPatch {
    pub url: Option<String>,
    pub event_types: Option<Vec<String>>,
    pub secret_env: Option<Option<String>>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEvent {
    pub id: String,
    pub event_type: String,
    pub payload: String,
    pub created_at: i64,
    pub next_attempt_at: i64,
    pub attempts: u32,
    pub status: String,
    pub last_error: Option<String>,
    pub delivered_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutboxStatus {
    pub pending: i64,
    pub delivering: i64,
    pub delivered: i64,
    pub unmatched: i64,
    pub dead: i64,
}

fn row_to_endpoint(r: &DbRow<'_>) -> Result<WebhookEndpoint> {
    let raw_types: String = r.get(1)?;
    let event_types: Vec<String> = serde_json::from_str(&raw_types).unwrap_or_else(|_| {
        raw_types
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    });
    let raw_id: String = r.get(0)?;
    Ok(WebhookEndpoint {
        id: Uuid::parse_str(&raw_id)
            .map_err(|e| Error::Store(format!("invalid webhook id {raw_id:?}: {e}")))?,
        url: r.get(2)?,
        event_types,
        secret_env: r.get(3)?,
        enabled: r.get::<i64>(4)? != 0,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

const ENDPOINT_COLUMNS: &str = "id, event_types, url, secret_env, enabled, created_at, updated_at";

fn row_to_event(r: &DbRow<'_>) -> Result<OutboxEvent> {
    Ok(OutboxEvent {
        id: r.get(0)?,
        event_type: r.get(1)?,
        payload: r.get(2)?,
        created_at: r.get(3)?,
        next_attempt_at: r.get(4)?,
        attempts: r.get::<i64>(5)? as u32,
        status: r.get(6)?,
        last_error: r.get(7)?,
        delivered_at: r.get(8)?,
    })
}

const EVENT_COLUMNS: &str = "id, type, payload, created_at, next_attempt_at, attempts, status, \
                             last_error, delivered_at";

fn validate_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err(Error::BadRequest("webhook url is required".into()));
    }
    if url.len() > MAX_URL_LEN {
        return Err(Error::BadRequest(format!(
            "webhook url is longer than {MAX_URL_LEN} bytes"
        )));
    }
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        let host = rest
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default();
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(Error::BadRequest(
                "webhook url must use https:// (http:// is allowed only for loopback)".into(),
            ));
        }
        rest
    } else {
        return Err(Error::BadRequest(
            "webhook url must start with https://".into(),
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(Error::BadRequest("webhook url has no host".into()));
    }
    if authority.contains('@') {
        return Err(Error::BadRequest(
            "webhook url must not embed credentials".into(),
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Error::BadRequest(
            "webhook url must not contain whitespace or control characters".into(),
        ));
    }
    Ok(url.to_string())
}

fn validate_event_types(raw: Vec<String>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for entry in raw {
        let name = entry.trim();
        if name.is_empty() {
            return Err(Error::BadRequest(
                "webhook event types must not be empty".into(),
            ));
        }
        if name.len() > 64 {
            return Err(Error::BadRequest(
                "webhook event type is longer than 64 bytes".into(),
            ));
        }
        if !name.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '*')
        }) {
            return Err(Error::BadRequest(format!(
                "webhook event type {name:?} is not a known shape"
            )));
        }
        if !out.iter().any(|seen| seen == name) {
            out.push(name.to_string());
        }
    }
    if out.is_empty() {
        return Err(Error::BadRequest(
            "a webhook needs at least one event type".into(),
        ));
    }
    if out.len() > MAX_EVENT_TYPES {
        return Err(Error::BadRequest(format!(
            "a webhook may subscribe to at most {MAX_EVENT_TYPES} event types"
        )));
    }
    Ok(out)
}

fn validate_secret_env(raw: Option<&str>) -> Result<Option<String>> {
    let Some(name) = raw else { return Ok(None) };
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::BadRequest(
            "webhook secret_env must name an environment variable".into(),
        ));
    }
    if name.len() > MAX_SECRET_ENV_LEN {
        return Err(Error::BadRequest(format!(
            "webhook secret_env is longer than {MAX_SECRET_ENV_LEN} bytes"
        )));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(Error::BadRequest(format!(
            "webhook secret_env {name:?} is not an environment variable name"
        )));
    }
    Ok(Some(name.to_string()))
}

fn encode_types(types: &[String]) -> String {
    serde_json::to_string(types).expect("a list of strings always serializes")
}

impl Store {
    pub async fn create_webhook(
        &self,
        url: &str,
        event_types: Vec<String>,
        secret_env: Option<&str>,
        now: i64,
    ) -> Result<WebhookEndpoint> {
        let url_owned = url.to_string();
        let secret_env_owned = secret_env.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<WebhookEndpoint> {
            let url = url_owned.as_str();
            let secret_env = secret_env_owned.as_deref();

            let url = validate_url(url)?;
            let event_types = validate_event_types(event_types)?;
            let secret_env = validate_secret_env(secret_env)?;
            let id = Uuid::new_v4();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let count: i64 =
                tx.query_row("SELECT COUNT(*) FROM webhook_endpoints", db_params![], |r| {
                    r.get(0)
                })?;
            if count >= MAX_WEBHOOKS {
                return Err(Error::BadRequest(format!(
                    "at most {MAX_WEBHOOKS} webhook endpoints may be registered"
                )));
            }
            let clash: Option<String> = tx.query_optional(
                "SELECT id FROM webhook_endpoints WHERE url = ?1",
                db_params![url.as_str()],
                |r| r.get(0),
            )?;
            if clash.is_some() {
                return Err(Error::BadRequest(
                    "a webhook with this url is already registered".into(),
                ));
            }
            tx.execute(
                "INSERT INTO webhook_endpoints (id, url, event_types, secret_env, enabled, created_at) \
                 VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                db_params![
                    id.to_string(),
                    url.as_str(),
                    encode_types(&event_types),
                    secret_env.as_deref(),
                    now
                ],
            )?;
            tx.commit()?;
            Ok(WebhookEndpoint {
                id,
                url,
                event_types,
                secret_env,
                enabled: true,
                created_at: now,
                updated_at: None,
            })
        })
        .await
    }

    pub async fn list_webhooks(&self) -> Result<Vec<WebhookEndpoint>> {
        crate::store::db(self, move |s| -> Result<Vec<WebhookEndpoint>> {
            let mut conn = s.read_conn()?;
            conn.query_all(
                &format!(
                    "SELECT {ENDPOINT_COLUMNS} FROM webhook_endpoints ORDER BY created_at, rowid"
                ),
                db_params![],
                row_to_endpoint,
            )
        })
        .await
    }

    pub async fn webhook(&self, id: Uuid) -> Result<Option<WebhookEndpoint>> {
        crate::store::db(self, move |s| -> Result<Option<WebhookEndpoint>> {
            let mut conn = s.read_conn()?;
            conn.query_optional(
                &format!("SELECT {ENDPOINT_COLUMNS} FROM webhook_endpoints WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_endpoint,
            )
        })
        .await
    }

    pub async fn update_webhook(
        &self,
        id: Uuid,
        patch: &WebhookPatch,
        now: i64,
    ) -> Result<Option<WebhookEndpoint>> {
        let patch_owned = patch.clone();
        crate::store::db(self, move |s| -> Result<Option<WebhookEndpoint>> {
            let patch = &patch_owned;

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let current = tx.query_optional(
                &format!("SELECT {ENDPOINT_COLUMNS} FROM webhook_endpoints WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_endpoint,
            )?;
            let Some(current) = current else {
                return Ok(None);
            };
            let url = match &patch.url {
                Some(url) => validate_url(url)?,
                None => current.url.clone(),
            };
            let event_types = match &patch.event_types {
                Some(types) => validate_event_types(types.clone())?,
                None => current.event_types,
            };
            let secret_env = match &patch.secret_env {
                Some(value) => validate_secret_env(value.as_deref())?,
                None => current.secret_env,
            };
            let enabled = patch.enabled.unwrap_or(current.enabled);
            if url != current.url {
                let clash: Option<String> = tx.query_optional(
                    "SELECT id FROM webhook_endpoints WHERE url = ?1 AND id <> ?2",
                    db_params![url.as_str(), id.to_string()],
                    |r| r.get(0),
                )?;
                if clash.is_some() {
                    return Err(Error::BadRequest(
                        "a webhook with this url is already registered".into(),
                    ));
                }
            }
            tx.execute(
                "UPDATE webhook_endpoints SET url = ?2, event_types = ?3, secret_env = ?4, \
                 enabled = ?5, updated_at = ?6 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    url.as_str(),
                    encode_types(&event_types),
                    secret_env.as_deref(),
                    i64::from(enabled),
                    now
                ],
            )?;
            tx.commit()?;
            Ok(Some(WebhookEndpoint {
                id,
                url,
                event_types,
                secret_env,
                enabled,
                created_at: current.created_at,
                updated_at: Some(now),
            }))
        })
        .await
    }

    pub async fn delete_webhook(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let changed = conn.execute(
                "DELETE FROM webhook_endpoints WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn webhooks_for(&self, event_type: &str) -> Result<Vec<WebhookEndpoint>> {
        let all = self.list_webhooks().await?;
        Ok(all
            .into_iter()
            .filter(|endpoint| {
                endpoint.enabled
                    && endpoint
                        .event_types
                        .iter()
                        .any(|wanted| wanted == "*" || wanted == event_type)
            })
            .collect())
    }

    pub async fn enqueue_event(
        &self,
        id: &str,
        event_type: &str,
        payload: &str,
        now: i64,
    ) -> Result<bool> {
        let id_owned = id.to_string();
        let event_type_owned = event_type.to_string();
        let payload_owned = payload.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let id = id_owned.trim();
            if id.is_empty() || id.len() > 64 {
                return Err(Error::BadRequest("event id is required".into()));
            }
            let event_type = event_type_owned.trim();
            if event_type.is_empty() {
                return Err(Error::BadRequest("event type is required".into()));
            }
            let payload = payload_owned.as_str();
            if payload.is_empty() {
                return Err(Error::BadRequest("event payload is required".into()));
            }
            if payload.len() > MAX_PAYLOAD_LEN {
                return Err(Error::BadRequest(format!(
                    "event payload is longer than {MAX_PAYLOAD_LEN} bytes"
                )));
            }
            let mut conn = s.db_conn()?;
            let changed = conn.execute(
                "INSERT OR IGNORE INTO events_outbox \
                 (id, type, payload, created_at, next_attempt_at, attempts, status) \
                 VALUES (?1, ?2, ?3, ?4, ?4, 0, 'pending')",
                db_params![id, event_type, payload, now],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn claim_due_events(&self, now: i64, limit: usize) -> Result<Vec<OutboxEvent>> {
        crate::store::db(self, move |s| -> Result<Vec<OutboxEvent>> {
            let limit = i64::try_from(limit.clamp(1, 64)).unwrap_or(8);
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let sql = if tx.is_postgres() {
                format!(
                    "SELECT {EVENT_COLUMNS} FROM events_outbox \
                     WHERE status = 'pending' AND next_attempt_at <= ?1 \
                     ORDER BY next_attempt_at, created_at LIMIT ?2 FOR UPDATE SKIP LOCKED"
                )
            } else {
                format!(
                    "SELECT {EVENT_COLUMNS} FROM events_outbox \
                     WHERE status = 'pending' AND next_attempt_at <= ?1 \
                     ORDER BY next_attempt_at, created_at LIMIT ?2"
                )
            };
            let mut events = tx.query_all(&sql, db_params![now, limit], row_to_event)?;
            if !events.is_empty() {
                let lease = now.saturating_add(DELIVERY_LEASE_SECS);
                for event in &mut events {
                    tx.execute(
                        "UPDATE events_outbox SET status = 'delivering', \
                         attempts = attempts + 1, next_attempt_at = ?2 WHERE id = ?1",
                        db_params![event.id.as_str(), lease],
                    )?;
                    event.status = STATUS_DELIVERING.to_string();
                    event.attempts = event.attempts.saturating_add(1);
                    event.next_attempt_at = lease;
                }
            }
            tx.commit()?;
            Ok(events)
        })
        .await
    }

    pub async fn complete_event(&self, id: &str, now: i64) -> Result<bool> {
        let id_owned = id.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let changed = conn.execute(
                "UPDATE events_outbox SET status = 'delivered', delivered_at = ?2, \
                 last_error = NULL WHERE id = ?1 AND status = 'delivering'",
                db_params![id_owned.as_str(), now],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn unmatched_event(&self, id: &str, reason: &str) -> Result<bool> {
        let id_owned = id.to_string();
        let reason_owned = reason.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let changed = conn.execute(
                "UPDATE events_outbox SET status = 'unmatched', last_error = ?2 \
                 WHERE id = ?1 AND status = 'delivering'",
                db_params![id_owned.as_str(), reason_owned.as_str()],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn fail_event(
        &self,
        id: &str,
        next_attempt_at: i64,
        error: &str,
        max_attempts: u32,
    ) -> Result<Option<bool>> {
        let id_owned = id.to_string();
        let error_owned = error.to_string();
        crate::store::db(self, move |s| -> Result<Option<bool>> {
            let max_attempts = i64::from(max_attempts.max(1));
            let mut conn = s.db_conn()?;
            let dead: Option<i64> = conn.query_optional(
                "UPDATE events_outbox SET \
                   status = CASE WHEN attempts >= ?3 THEN 'dead' ELSE 'pending' END, \
                   next_attempt_at = CASE WHEN attempts >= ?3 THEN next_attempt_at ELSE ?2 END, \
                   last_error = ?4 \
                 WHERE id = ?1 AND status = 'delivering' \
                 RETURNING CASE WHEN status = 'dead' THEN 1 ELSE 0 END",
                db_params![
                    id_owned.as_str(),
                    next_attempt_at,
                    max_attempts,
                    error_owned.as_str()
                ],
                |r| r.get(0),
            )?;
            Ok(dead.map(|value| value != 0))
        })
        .await
    }

    pub async fn recover_stale_events(&self, now: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE events_outbox SET status = 'pending' \
                 WHERE status = 'delivering' AND next_attempt_at <= ?1",
                db_params![now],
            )
        })
        .await
    }

    pub async fn prune_events(&self, cutoff: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM events_outbox \
                 WHERE status IN ('delivered', 'unmatched', 'dead') AND created_at < ?1",
                db_params![cutoff],
            )
        })
        .await
    }

    pub async fn outbox_status(&self) -> Result<OutboxStatus> {
        crate::store::db(self, move |s| -> Result<OutboxStatus> {
            let mut conn = s.read_conn()?;
            conn.query_row(
                "SELECT \
                   CAST(COALESCE(SUM(CASE WHEN status = 'pending' THEN 1 ELSE 0 END), 0) AS BIGINT), \
                   CAST(COALESCE(SUM(CASE WHEN status = 'delivering' THEN 1 ELSE 0 END), 0) AS BIGINT), \
                   CAST(COALESCE(SUM(CASE WHEN status = 'delivered' THEN 1 ELSE 0 END), 0) AS BIGINT), \
                   CAST(COALESCE(SUM(CASE WHEN status = 'unmatched' THEN 1 ELSE 0 END), 0) AS BIGINT), \
                   CAST(COALESCE(SUM(CASE WHEN status = 'dead' THEN 1 ELSE 0 END), 0) AS BIGINT) \
                 FROM events_outbox",
                db_params![],
                |r| {
                    Ok(OutboxStatus {
                        pending: r.get(0)?,
                        delivering: r.get(1)?,
                        delivered: r.get(2)?,
                        unmatched: r.get(3)?,
                        dead: r.get(4)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn recent_events(&self, limit: usize) -> Result<Vec<OutboxEvent>> {
        crate::store::db(self, move |s| -> Result<Vec<OutboxEvent>> {
            let limit = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);
            let mut conn = s.read_conn()?;
            conn.query_all(
                &format!(
                    "SELECT {EVENT_COLUMNS} FROM events_outbox ORDER BY created_at DESC, rowid DESC LIMIT ?1"
                ),
                db_params![limit],
                row_to_event,
            )
        })
        .await
    }
}
