use crate::backend::{DbRow, DbValue};
use crate::db_params;
use crate::store::{now, opt_uuid_col, uuid_col, Store};
use rrouter_auth::Credentials;
use rrouter_core::{Error, Result};
use uuid::Uuid;

pub const MAX_CONNECTION_NAME: usize = 80;

#[derive(Debug, Clone)]
pub struct Connection {
    pub id: Uuid,
    pub provider: String,
    pub auth_type: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub priority: i32,
    pub weight: u32,
    pub is_active: bool,
    pub credentials: Credentials,
    pub backoff_level: u32,
    pub last_error: Option<String>,
    pub last_error_code: Option<u16>,
    pub last_error_at: Option<i64>,
    pub refusal: Option<String>,
    pub team_id: Option<Uuid>,
    pub owner_user_id: Option<Uuid>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionScope {
    Global,
    Team(Uuid),
}

impl ConnectionScope {
    pub fn for_team(team_id: Option<Uuid>) -> Self {
        match team_id {
            Some(team) => Self::Team(team),
            None => Self::Global,
        }
    }
}

impl Store {
    pub async fn create_connection(
        &self,
        provider: &str,
        auth_type: &str,
        credentials: Credentials,
        name: Option<&str>,
    ) -> Result<Connection> {
        self.create_connection_owned(provider, auth_type, credentials, name, None, None)
            .await
    }

    pub async fn create_connection_owned(
        &self,
        provider: &str,
        auth_type: &str,
        credentials: Credentials,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<Connection> {
        let provider_owned = provider.to_string();
        let auth_type_owned = auth_type.to_string();
        let name_owned = name.map(str::to_owned);
        self.write_async(move |s| async move {
            let provider = provider_owned.as_str();
            let auth_type = auth_type_owned.as_str();
            let name = name_owned.as_deref();

            if let Some(team) = team_id {
                if s.team(team).await?.is_none() {
                    return Err(Error::NotFound(format!("team {team}")));
                }
            }
            let id = Uuid::new_v4();
            let blob = s.seal(&id, &credentials)?;
            let now = now();
            let email = credentials.account_label.clone();
            {
                s.db_conn()?.execute(
                    "INSERT INTO connections \
                     (id, provider, auth_type, name, email, priority, is_active, data, backoff_level, \
                      created_at, updated_at, team_id, owner_user_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 1, ?6, 0, ?7, ?7, ?8, ?9)",
                    db_params![
                        id.to_string(),
                        provider,
                        auth_type,
                        name,
                        email,
                        blob,
                        now,
                        team_id.map(|t| t.to_string()),
                        owner_user_id.map(|u| u.to_string())
                    ],
                )?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::Store("connection vanished after insert".to_string()))
        })
        .await
    }

    pub async fn get_connection(&self, id: Uuid) -> Result<Option<Connection>> {
        self.read(move |s, conn| -> Result<Option<Connection>> {
            let blob = conn.query_optional(
                &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_connection,
            )?;
            blob.map(|raw| s.decode(raw)).transpose()
        })
        .await
    }

    pub async fn list_connections(&self, provider: Option<&str>) -> Result<Vec<Connection>> {
        self.list_connections_scoped(ConnectionScope::Global, provider)
            .await
    }

    pub async fn list_connections_scoped(
        &self,
        scope: ConnectionScope,
        provider: Option<&str>,
    ) -> Result<Vec<Connection>> {
        let provider_owned = provider.map(str::to_owned);
        self.read(move |s, conn| -> Result<Vec<Connection>> {
            let provider = provider_owned.as_deref();

            let mut where_: Vec<String> = Vec::new();
            let mut args: Vec<DbValue> = Vec::new();
            if let Some(provider) = provider {
                args.push(DbValue::Text(provider.to_string()));
                where_.push(format!("provider = ?{}", args.len()));
            }
            if let ConnectionScope::Team(team) = scope {
                args.push(DbValue::Text(team.to_string()));
                where_.push(format!("team_id = ?{}", args.len()));
            }
            let filter = if where_.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", where_.join(" AND "))
            };
            let order = if provider.is_some() {
                " ORDER BY priority ASC, created_at ASC"
            } else {
                " ORDER BY provider ASC, priority ASC, created_at ASC"
            };
            let raws = conn.query_all(
                &format!("SELECT {CONN_COLUMNS} FROM connections{filter}{order}"),
                &args,
                row_to_connection,
            )?;
            raws.into_iter().map(|raw| s.decode(raw)).collect()
        })
        .await
    }

    pub async fn merge_credentials(&self, id: Uuid, patch: Credentials) -> Result<Connection> {
        self.write_async(move |s| async move {
            {
                let mut conn = s.db_conn()?;
                let mut tx = conn.transaction()?;
                let raw = tx
                    .query_optional(
                        &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                        db_params![id.to_string()],
                        row_to_connection,
                    )?
                    .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;

                let mut merged = s.decode(raw)?.credentials;
                merge_into(&mut merged, patch);
                let blob = s.seal(&id, &merged)?;
                if let Some(label) = merged.account_label.clone() {
                    tx.execute(
                        "UPDATE connections SET email = ?2, updated_at = ?3 WHERE id = ?1",
                        db_params![id.to_string(), label, now()],
                    )?;
                }
                tx.execute(
                    "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                    db_params![id.to_string(), blob, now()],
                )?;
                tx.commit()?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))
        })
        .await
    }

    pub async fn update_connection_status(
        &self,
        id: Uuid,
        backoff_level: u32,
        last_error: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let last_error_owned = last_error.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let last_error = last_error_owned.as_deref();

            let now = now();
            let n = s.db_conn()?.execute(
                "UPDATE connections SET backoff_level = ?2, last_error = ?3, last_error_code = ?4, \
                 last_error_at = ?5, updated_at = ?5 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    backoff_level,
                    last_error,
                    code.map(i64::from),
                    now
                ],
            )?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn terminate_connection(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let refusal_owned = refusal.to_string();
        let reason_owned = reason.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let refusal = refusal_owned.as_str();
            let reason = reason_owned.as_deref();

            let now = now();
            let n = s.db_conn()?.execute(
                "UPDATE connections SET is_active = 0, refusal = ?2, backoff_level = 0, \
                 last_error = ?3, last_error_code = ?4, last_error_at = ?5, updated_at = ?5 \
                 WHERE id = ?1",
                db_params![id.to_string(), refusal, reason, code.map(i64::from), now],
            )?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn record_connection_refusal_reason(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let refusal_owned = refusal.to_string();
        let reason_owned = reason.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let refusal = refusal_owned.as_str();
            let reason = reason_owned.as_deref();

            let mut conn = s.db_conn()?;
            let reason = match reason.map(str::trim).filter(|text| !text.is_empty()) {
                Some(text) => format!("{refusal}: {text}"),
                None => refusal.to_string(),
            };
            let now = now();
            let n = conn.execute(
                "UPDATE connections SET last_error = ?2, last_error_code = ?3, last_error_at = ?4, \
                 updated_at = ?4 WHERE id = ?1 \
                 AND (last_error IS DISTINCT FROM ?2 OR last_error_code IS DISTINCT FROM ?3)",
                db_params![id.to_string(), reason.as_str(), code.map(i64::from), now],
            )?;
            if n > 0 {
                s.invalidate_credential(id);
                return Ok(());
            }
            let exists = conn
                .query_optional(
                    "SELECT 1 FROM connections WHERE id = ?1",
                    db_params![id.to_string()],
                    |_| Ok(()),
                )?
                .is_some();
            if !exists {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn set_connection_priority(&self, id: Uuid, priority: i32) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let n = s.db_conn()?.execute(
                "UPDATE connections SET priority = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), i64::from(priority), now()],
            )?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn set_connection_name(&self, id: Uuid, name: Option<&str>) -> Result<()> {
        let name_owned = name.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let name = name_owned.as_deref();

            let name = name.map(str::trim).filter(|value| !value.is_empty());
            if let Some(name) = name {
                if name.chars().count() > MAX_CONNECTION_NAME {
                    return Err(Error::BadRequest(format!(
                        "a connection name is limited to {MAX_CONNECTION_NAME} characters"
                    )));
                }
            }
            let n = s.db_conn()?.execute(
                "UPDATE connections SET name = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), name, now()],
            )?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn set_connection_free_mode(
        &self,
        id: Uuid,
        free_mode: bool,
        free_rpm: Option<u32>,
    ) -> Result<Connection> {
        self.write_async(move |s| async move {
            {
                let mut conn = s.db_conn()?;
                let mut tx = conn.transaction()?;
                let raw = tx
                    .query_optional(
                        &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                        db_params![id.to_string()],
                        row_to_connection,
                    )?
                    .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;
                let mut merged = s.decode(raw)?.credentials;
                merged.free_mode = free_mode;
                merged.free_rpm = free_rpm;
                let blob = s.seal(&id, &merged)?;
                tx.execute(
                    "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                    db_params![id.to_string(), blob, now()],
                )?;
                tx.commit()?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))
        })
        .await
    }

    pub async fn set_connection_weight(&self, id: Uuid, weight: u32) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let n = s.db_conn()?.execute(
                "UPDATE connections SET weight = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), weight.clamp(MIN_WEIGHT, MAX_WEIGHT), now()],
            )?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn record_connection_latency(&self, id: Uuid, latency_ms: u32) -> Result<()> {
        self.writer.connection_latency(id, latency_ms, now()).await
    }

    pub async fn connection_latencies(&self) -> Result<std::collections::HashMap<Uuid, f64>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, f64>> {
                let rows = conn.query_all(
                    "SELECT connection_id, ewma_latency_ms FROM connection_stats",
                    db_params![],
                    |r| Ok((r.get::<String>(0)?, r.get::<f64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, ewma) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, ewma);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn set_connection_active(&self, id: Uuid, active: bool) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let sql = if active {
                "UPDATE connections SET is_active = 1, refusal = NULL, updated_at = ?2 WHERE id = ?1"
            } else {
                "UPDATE connections SET is_active = 0, updated_at = ?2 WHERE id = ?1"
            };
            let n = s.db_conn()?.execute(sql, db_params![id.to_string(), now()])?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn delete_connection(&self, id: Uuid) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let n = tx.execute(
                "DELETE FROM connections WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            if n == 0 {
                return Ok(false);
            }
            for table in [
                "quota_ping_samples",
                "quota_pings",
                "account_quotas",
                "connection_stats",
            ] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE connection_id = ?1"),
                    db_params![id.to_string()],
                )?;
            }
            tx.commit()?;
            s.bump_config();
            s.invalidate_credential(id);
            Ok(true)
        })
        .await
    }
}

const CONN_COLUMNS: &str = "id, provider, auth_type, name, email, priority, is_active, data, \
                            backoff_level, last_error, last_error_code, last_error_at, \
                            created_at, updated_at, weight, team_id, owner_user_id, refusal";

const MIN_WEIGHT: u32 = 1;

const MAX_WEIGHT: u32 = 1000;

pub(crate) struct RawConnection {
    pub(crate) id: Uuid,
    pub(crate) provider: String,
    pub(crate) auth_type: String,
    pub(crate) name: Option<String>,
    pub(crate) email: Option<String>,
    pub(crate) priority: i32,
    pub(crate) is_active: bool,
    pub(crate) data: Vec<u8>,
    pub(crate) backoff_level: u32,
    pub(crate) last_error: Option<String>,
    pub(crate) last_error_code: Option<u16>,
    pub(crate) last_error_at: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) weight: u32,
    pub(crate) team_id: Option<Uuid>,
    pub(crate) owner_user_id: Option<Uuid>,
    pub(crate) refusal: Option<String>,
}

fn row_to_connection(r: &DbRow<'_>) -> Result<RawConnection> {
    Ok(RawConnection {
        id: uuid_col(r.get(0)?)?,
        provider: r.get(1)?,
        auth_type: r.get(2)?,
        name: r.get(3)?,
        email: r.get(4)?,
        priority: r.get(5)?,
        is_active: r.get::<i64>(6)? != 0,
        data: r.get(7)?,
        backoff_level: r.get(8)?,
        last_error: r.get(9)?,
        last_error_code: r.get(10)?,
        last_error_at: r.get(11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
        weight: (r.get::<i64>(14)?).clamp(i64::from(MIN_WEIGHT), i64::from(MAX_WEIGHT)) as u32,
        team_id: opt_uuid_col(r.get(15)?)?,
        owner_user_id: opt_uuid_col(r.get(16)?)?,
        refusal: r.get(17)?,
    })
}

fn merge_into(dst: &mut Credentials, patch: Credentials) {
    macro_rules! merge {
        ($($f:ident),* $(,)?) => {$(
            if patch.$f.is_some() {
                dst.$f = patch.$f;
            }
        )*};
    }
    merge!(
        access_token,
        refresh_token,
        api_key,
        id_token,
        expires_at,
        copilot_token,
        copilot_expires_at,
        account_label,
        base_url_override,
    );
    if let Some(proxy) = patch.proxy_url {
        dst.proxy_url = (!proxy.trim().is_empty()).then_some(proxy);
    }
    if let Some(rpm) = patch.free_rpm {
        dst.free_rpm = (rpm != 0).then_some(rpm);
    }
    if patch.free_mode {
        dst.free_mode = true;
    }
    for (k, v) in patch.extra {
        if v.is_null() {
            dst.extra.remove(&k);
        } else {
            dst.extra.insert(k, v);
        }
    }
}
