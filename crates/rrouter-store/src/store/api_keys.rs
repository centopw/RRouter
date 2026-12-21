use crate::backend::{sql_u64, DbRow};
use crate::db_params;
use crate::store::budgets::BudgetWindow;
use crate::store::{mint_bearer_token, now, opt_uuid_col, uuid_col, Store};
use rrouter_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const API_KEY_PREFIX: &str = "sk-rr-";

pub(crate) const API_KEY_SECRET_HEX_LEN: usize = 32;

pub const MAX_API_KEY_NAME: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyScope {
    #[default]
    Inference,
    Admin,
}

impl KeyScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "inference" => Some(Self::Inference),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyKind {
    #[default]
    User,
    Playground,
    Doctor,
}

impl KeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Playground => "playground",
            Self::Doctor => "doctor",
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            "doctor" => Self::Doctor,
            _ => Self::Playground,
        }
    }

    pub fn is_system(self) -> bool {
        self != Self::User
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKey {
    pub id: Uuid,
    pub key_hash: String,
    pub name: Option<String>,
    pub is_active: bool,
    pub scope: KeyScope,
    pub created_at: i64,
    pub rpm: u32,
    pub tpm: u32,
    pub budget_tokens: u64,
    pub budget_micros: u64,
    pub allowed_models: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub budget_window: BudgetWindow,
    pub guardrails: Option<Guardrails>,
    pub team_id: Option<Uuid>,
    pub owner_user_id: Option<Uuid>,
    pub kind: KeyKind,
    pub last_used_at: i64,
    pub default_group: Option<String>,
}

impl ApiKey {
    pub fn is_live(&self, now: i64) -> bool {
        self.is_active && self.expires_at.is_none_or(|expires_at| now < expires_at)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guardrails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_prompt_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub scan_output: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub redact_pii: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Guardrails {
    pub const MAX_BLOCKED_TERMS: usize = 200;
    pub const MAX_TERM_CHARS: usize = 200;

    pub fn is_empty(&self) -> bool {
        self.max_prompt_chars.is_none()
            && self.blocked.is_empty()
            && !self.scan_output
            && !self.redact_pii
    }

    pub fn validate(&self) -> Result<()> {
        if self.blocked.len() > Self::MAX_BLOCKED_TERMS {
            return Err(Error::BadRequest(format!(
                "guardrails.blocked allows at most {} terms, got {}",
                Self::MAX_BLOCKED_TERMS,
                self.blocked.len()
            )));
        }
        for term in &self.blocked {
            if term.is_empty() {
                return Err(Error::BadRequest(
                    "guardrails.blocked terms must not be empty".into(),
                ));
            }
            if term.chars().count() > Self::MAX_TERM_CHARS {
                return Err(Error::BadRequest(format!(
                    "guardrails.blocked terms are limited to {} characters",
                    Self::MAX_TERM_CHARS
                )));
            }
        }
        Ok(())
    }

    pub fn scans_output(&self) -> bool {
        self.scan_output && !self.blocked.is_empty()
    }

    pub fn hit(&self, text: &str) -> Option<&str> {
        if self.blocked.is_empty() {
            return None;
        }
        let haystack = text.to_lowercase();
        self.blocked
            .iter()
            .find(|term| haystack.contains(&term.to_lowercase()))
            .map(String::as_str)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyPatch {
    pub is_active: Option<bool>,
    pub name: Option<Option<String>>,
    pub scope: Option<KeyScope>,
    pub rpm: Option<u32>,
    pub tpm: Option<u32>,
    pub budget_tokens: Option<u64>,
    pub budget_micros: Option<u64>,
    pub allowed_models: Option<Option<Vec<String>>>,
    pub expires_at: Option<Option<i64>>,
    pub budget_window: Option<BudgetWindow>,
    pub guardrails: Option<Option<Guardrails>>,
    pub owner_user_id: Option<Option<Uuid>>,
    pub default_group: Option<Option<String>>,
}

impl ApiKeyPatch {
    pub fn apply(&self, key: &mut ApiKey) {
        if let Some(v) = self.is_active {
            key.is_active = v;
        }
        if let Some(name) = &self.name {
            key.name = name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string);
        }
        if let Some(v) = self.scope {
            key.scope = v;
        }
        if let Some(v) = self.rpm {
            key.rpm = v;
        }
        if let Some(v) = self.tpm {
            key.tpm = v;
        }
        if let Some(v) = self.budget_tokens {
            key.budget_tokens = v;
        }
        if let Some(v) = self.budget_micros {
            key.budget_micros = v;
        }
        if let Some(v) = &self.allowed_models {
            key.allowed_models = v.clone();
        }
        if let Some(v) = self.expires_at {
            key.expires_at = v;
        }
        if let Some(v) = self.budget_window {
            key.budget_window = v;
        }
        if let Some(v) = &self.guardrails {
            key.guardrails = v.clone().filter(|g| !g.is_empty());
        }
        if let Some(v) = self.owner_user_id {
            key.owner_user_id = v;
        }
        if let Some(v) = &self.default_group {
            key.default_group = v
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyModel {
    pub from: String,
    pub to: String,
}

impl Store {
    const KEY_COLUMNS: &'static str =
        "id, key_hash, name, is_active, created_at, rpm, tpm, budget_tokens, allowed_models, \
         expires_at, budget_micros, budget_window, guardrails, scope, team_id, owner_user_id, kind, \
         last_used_at, default_group";

    pub async fn ensure_system_api_key(
        &self,
        kind: KeyKind,
        name: &str,
    ) -> Result<(String, ApiKey, bool)> {
        let name_owned = name.to_string();
        self.write(move |s| -> Result<(String, ApiKey, bool)> {
            let name = name_owned.as_str();

            if !kind.is_system() {
                return Err(Error::BadRequest(
                    "only a system key kind can be ensured".into(),
                ));
            }
            let mut conn = s.db_conn()?;
            let existing: Option<(ApiKey, Option<Vec<u8>>)> = conn.query_optional(
                &format!(
                    "SELECT {}, sealed_secret FROM api_keys WHERE kind = ?1",
                    Self::KEY_COLUMNS
                ),
                db_params![kind.as_str()],
                |r| Ok((row_to_api_key(r)?, r.get(19)?)),
            )?;
            if let Some((mut key, sealed)) = existing {
                let sealed = sealed.ok_or_else(|| {
                    Error::Store(format!("system key {} has no sealed secret", key.id))
                })?;
                let plain = s.cipher.open(key.id.as_bytes(), &sealed)?;
                let plaintext = String::from_utf8(plain)
                    .map_err(|e| Error::Store(format!("system key {} secret: {e}", key.id)))?;
                if hash_api_key(&plaintext) != key.key_hash {
                    return Err(Error::Store(format!(
                        "system key {} secret does not match its hash",
                        key.id
                    )));
                }
                if !key.is_active {
                    conn.execute(
                        "UPDATE api_keys SET is_active = 1 WHERE id = ?1",
                        db_params![key.id.to_string()],
                    )?;
                    key.is_active = true;
                }
                return Ok((plaintext, key, false));
            }
            let plaintext = mint_bearer_token();
            let key_hash = hash_api_key(&plaintext);
            let id = Uuid::new_v4();
            let sealed = s.cipher.seal(id.as_bytes(), plaintext.as_bytes())?;
            let created_at = now();
            conn.execute(
                "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, kind, sealed_secret) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
                db_params![
                    id.to_string(),
                    key_hash.as_str(),
                    name,
                    created_at,
                    kind.as_str(),
                    sealed
                ],
            )?;
            let key = conn.query_row(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )?;
            Ok((plaintext, key, true))
        })
        .await
    }

    pub async fn verify_api_key(&self, presented: &str) -> Result<Option<ApiKey>> {
        let presented_owned = presented.to_string();
        self.read(move |_s, conn| -> Result<Option<ApiKey>> {
            let presented = presented_owned.as_str();

            let presented = presented.trim();
            if presented.is_empty() {
                return Ok(None);
            }
            let hash = hash_api_key(presented);
            conn.query_optional(
                &format!(
                    "SELECT {} FROM api_keys WHERE key_hash = ?1",
                    Self::KEY_COLUMNS
                ),
                db_params![hash],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        self.read(move |_s, conn| -> Result<Vec<ApiKey>> {
            conn.query_all(
                &format!(
                    "SELECT {} FROM api_keys ORDER BY created_at ASC",
                    Self::KEY_COLUMNS
                ),
                db_params![],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn list_api_keys_in_team(&self, team_id: Uuid) -> Result<Vec<ApiKey>> {
        self.read(move |_s, conn| -> Result<Vec<ApiKey>> {
            conn.query_all(
                &format!(
                    "SELECT {} FROM api_keys WHERE team_id = ?1 ORDER BY created_at ASC",
                    Self::KEY_COLUMNS
                ),
                db_params![team_id.to_string()],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn touch_api_key_last_used(&self, id: Uuid, now: i64) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let n = s.db_conn()?.execute(
                "UPDATE api_keys SET last_used_at = ?2 \
                 WHERE id = ?1 AND (last_used_at = 0 OR last_used_at <= ?2 - 60)",
                db_params![id.to_string(), now],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn key_team(&self, id: Uuid) -> Result<Option<Uuid>> {
        self.read(move |_s, conn| -> Result<Option<Uuid>> {
            let raw: Option<Option<String>> = conn.query_optional(
                "SELECT team_id FROM api_keys WHERE id = ?1",
                db_params![id.to_string()],
                |r| r.get(0),
            )?;
            Ok(raw.flatten().and_then(|raw| Uuid::parse_str(&raw).ok()))
        })
        .await
    }

    pub async fn key_teams(&self) -> Result<std::collections::HashMap<Uuid, Option<Uuid>>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, Option<Uuid>>> {
                let rows =
                    conn.query_all("SELECT id, team_id FROM api_keys", db_params![], |r| {
                        Ok((r.get::<String>(0)?, r.get::<Option<String>>(1)?))
                    })?;
                let mut out = std::collections::HashMap::new();
                for (id, team) in rows {
                    if let Ok(id) = Uuid::parse_str(&id) {
                        out.insert(id, team.and_then(|raw| Uuid::parse_str(&raw).ok()));
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn get_api_key(&self, id: Uuid) -> Result<Option<ApiKey>> {
        self.read(move |_s, conn| -> Result<Option<ApiKey>> {
            conn.query_optional(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn update_api_key(&self, id: Uuid, patch: &ApiKeyPatch) -> Result<Option<ApiKey>> {
        let patch_owned = patch.clone();
        self.write(move |s| -> Result<Option<ApiKey>> {
            let patch = &patch_owned;

            let mut conn = s.db_conn()?;
            let mut key: ApiKey = match conn.query_optional(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )? {
                Some(k) => k,
                None => return Ok(None),
            };
            if let Some(Some(policy)) = &patch.guardrails {
                policy.validate()?;
            }
            if let Some(Some(name)) = &patch.name {
                if name.trim().chars().count() > MAX_API_KEY_NAME {
                    return Err(Error::BadRequest(format!(
                        "a key name is limited to {MAX_API_KEY_NAME} characters"
                    )));
                }
            }
            patch.apply(&mut key);
            if key.kind.is_system() && key.scope == KeyScope::Admin {
                return Err(Error::BadRequest(format!(
                    "a {} key cannot have admin scope",
                    key.kind.as_str()
                )));
            }
            let allowed = match &key.allowed_models {
                Some(models) => Some(serde_json::to_string(models)?),
                None => None,
            };
            let guardrails = match &key.guardrails {
                Some(policy) => Some(serde_json::to_string(policy)?),
                None => None,
            };
            conn.execute(
                "UPDATE api_keys SET is_active = ?2, rpm = ?3, tpm = ?4, budget_tokens = ?5, \
                 allowed_models = ?6, expires_at = ?7, budget_micros = ?8, budget_window = ?9, \
                 guardrails = ?10, scope = ?11, name = ?12, owner_user_id = ?13, \
                 default_group = ?14 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    key.is_active as i64,
                    key.rpm,
                    key.tpm,
                    sql_u64(key.budget_tokens),
                    allowed,
                    key.expires_at,
                    sql_u64(key.budget_micros),
                    key.budget_window.as_str(),
                    guardrails,
                    key.scope.as_str(),
                    key.name.as_deref(),
                    key.owner_user_id.map(|user| user.to_string()),
                    key.default_group.as_deref(),
                ],
            )?;
            Ok(Some(key))
        })
        .await
    }

    pub async fn delete_api_key(&self, id: Uuid) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM api_keys WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            if n > 0 {
                conn.execute(
                    "DELETE FROM key_models WHERE key_id = ?1",
                    db_params![id.to_string()],
                )?;
            }
            Ok(n > 0)
        })
        .await
    }

    pub async fn key_models(&self, key_id: Uuid) -> Result<Vec<KeyModel>> {
        self.read(move |_s, conn| -> Result<Vec<KeyModel>> {
            conn.query_all(
                "SELECT from_ref, to_ref FROM key_models WHERE key_id = ?1 ORDER BY from_ref ASC",
                db_params![key_id.to_string()],
                |r| {
                    Ok(KeyModel {
                        from: r.get(0)?,
                        to: r.get(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn key_model_target(&self, key_id: Uuid, from: &str) -> Result<Option<String>> {
        let from_owned = from.to_string();
        self.read(move |_s, conn| -> Result<Option<String>> {
            let from = from_owned.as_str();

            conn.query_optional(
                "SELECT to_ref FROM key_models WHERE key_id = ?1 AND from_ref = ?2",
                db_params![key_id.to_string(), from],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn key_models_all(&self) -> Result<std::collections::HashMap<Uuid, Vec<KeyModel>>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, Vec<KeyModel>>> {
                let rows = conn.query_all(
                    "SELECT key_id, from_ref, to_ref FROM key_models ORDER BY key_id ASC, from_ref ASC",
                    db_params![],
                    |r| {
                        Ok((
                            r.get::<String>(0)?,
                            KeyModel {
                                from: r.get(1)?,
                                to: r.get(2)?,
                            },
                        ))
                    },
                )?;
                let mut out: std::collections::HashMap<Uuid, Vec<KeyModel>> =
                    std::collections::HashMap::new();
                for (raw, model) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.entry(id).or_default().push(model);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn replace_key_models(&self, key_id: Uuid, models: &[KeyModel]) -> Result<bool> {
        let models_owned = models.to_vec();
        self.write(move |s| -> Result<bool> {
            let models = models_owned.as_slice();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let exists = tx
                .query_optional(
                    "SELECT 1 FROM api_keys WHERE id = ?1",
                    db_params![key_id.to_string()],
                    |_| Ok(()),
                )?
                .is_some();
            if !exists {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM key_models WHERE key_id = ?1",
                db_params![key_id.to_string()],
            )?;
            for m in models {
                tx.execute(
                    "INSERT INTO key_models (key_id, from_ref, to_ref) VALUES (?1, ?2, ?3)",
                    db_params![key_id.to_string(), m.from.as_str(), m.to.as_str()],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    pub async fn api_key_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        self.read(move |_s, conn| -> Result<u64> {
            let total: i64 = conn.query_row(
                "SELECT CAST(COALESCE(sum(input_tokens + output_tokens + cache_read_tokens + \
                 cache_write_tokens), 0) AS BIGINT) FROM usage WHERE key_id = ?1 AND ts >= ?2",
                db_params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )?;
            Ok(total.max(0) as u64)
        })
        .await
    }

    pub async fn api_key_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT key_id, CAST(COALESCE(sum(input_tokens + output_tokens + cache_read_tokens + \
                     cache_write_tokens), 0) AS BIGINT) FROM usage WHERE key_id IS NOT NULL AND ts >= ?1 \
                     GROUP BY key_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, total) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, total.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn api_key_cost_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        self.read(move |_s, conn| -> Result<u64> {
            let total: i64 = conn.query_row(
                "SELECT CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                 WHERE key_id = ?1 AND ts >= ?2",
                db_params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )?;
            Ok(total.max(0) as u64)
        })
        .await
    }

    pub async fn api_key_cost_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT key_id, CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                     WHERE key_id IS NOT NULL AND ts >= ?1 GROUP BY key_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, total) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, total.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn count_api_keys(&self) -> Result<usize> {
        self.write(move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT count(*) FROM api_keys WHERE kind = 'user'",
                db_params![],
                |r| r.get(0),
            )?;
            Ok(usize::try_from(n).unwrap_or(usize::MAX))
        })
        .await
    }
}

fn row_to_api_key(r: &DbRow<'_>) -> Result<ApiKey> {
    let raw_models: Option<String> = r.get(8)?;
    let allowed_models = match raw_models {
        Some(text) => Some(
            serde_json::from_str(&text)
                .map_err(|e| Error::Store(format!("api_key allowed_models JSON: {e}")))?,
        ),
        None => None,
    };
    let raw_guardrails: Option<String> = r.get(12)?;
    let guardrails = match raw_guardrails {
        Some(text) => Some(
            serde_json::from_str(&text)
                .map_err(|e| Error::Store(format!("api_key guardrails JSON: {e}")))?,
        ),
        None => None,
    };
    Ok(ApiKey {
        id: uuid_col(r.get(0)?)?,
        key_hash: r.get(1)?,
        name: r.get(2)?,
        is_active: r.get::<i64>(3)? != 0,
        created_at: r.get(4)?,
        rpm: r.get(5)?,
        tpm: r.get(6)?,
        budget_tokens: r.get_u64(7)?,
        allowed_models,
        expires_at: r.get(9)?,
        budget_micros: r.get_u64(10)?,
        budget_window: BudgetWindow::from_stored(&r.get::<String>(11)?),
        guardrails,
        scope: KeyScope::from_stored(&r.get::<String>(13)?),
        team_id: opt_uuid_col(r.get(14)?)?,
        owner_user_id: opt_uuid_col(r.get(15)?)?,
        kind: KeyKind::from_stored(&r.get::<String>(16)?),
        last_used_at: r.get(17)?,
        default_group: r.get(18)?,
    })
}

pub(crate) fn hash_api_key(plaintext: &str) -> String {
    hex::encode(Sha256::digest(plaintext.as_bytes()))
}

#[cfg(test)]
mod tests {
    use crate::store::{ApiKeyPatch, KeyKind, KeyScope, Store};

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    #[test]
    fn playground_key_is_stable_sealed_and_recreated() {
        let dir = std::env::temp_dir().join(format!("rrouter-syskey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db = dir.join("rrouter.db");

        let store = Store::open(&db, None).expect("open");
        let (first, key, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        assert!(created);
        assert_eq!(key.kind, KeyKind::Playground);
        assert_eq!(key.scope, KeyScope::Inference);
        let (again, same, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("again");
        assert!(!created);
        assert_eq!((again.as_str(), same.id), (first.as_str(), key.id));
        block(store.create_api_key(Some("user"))).expect("user key");
        assert_eq!(block(store.count_api_keys()).expect("count"), 1);
        assert_eq!(block(store.list_api_keys()).expect("list").len(), 2);
        drop(store);

        let bytes = std::fs::read(&db).expect("db bytes");
        assert!(
            !bytes.windows(first.len()).any(|w| w == first.as_bytes()),
            "plaintext must not be stored in the clear"
        );

        let store = Store::open(&db, None).expect("reopen");
        let (after, reopened, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("reopen");
        assert!(!created);
        assert_eq!((after.as_str(), reopened.id), (first.as_str(), key.id));
        assert_eq!(
            block(store.verify_api_key(&after))
                .expect("verify")
                .map(|k| k.kind),
            Some(KeyKind::Playground)
        );

        assert!(block(store.delete_api_key(key.id)).expect("delete"));
        let (fresh, recreated, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground"))
                .expect("recreate");
        assert!(created);
        assert_ne!(fresh, first);
        assert_ne!(recreated.id, key.id);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_foreign_master_key_cannot_unseal_the_playground_key() {
        let dir = std::env::temp_dir().join(format!("rrouter-syskey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db = dir.join("rrouter.db");
        let a = "11".repeat(32);
        let b = "22".repeat(32);
        let store = Store::open(&db, Some(a)).expect("open");
        block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        drop(store);
        let store = Store::open(&db, Some(b)).expect("reopen");
        assert!(block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn playground_key_cannot_become_admin() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        let limited = block(store.update_api_key(
            key.id,
            &ApiKeyPatch {
                rpm: Some(10),
                allowed_models: Some(Some(vec!["openai/*".into()])),
                ..Default::default()
            },
        ))
        .expect("patch")
        .expect("row");
        assert_eq!(limited.rpm, 10);
        assert_eq!(limited.kind, KeyKind::Playground);
        let admin = ApiKeyPatch {
            scope: Some(KeyScope::Admin),
            ..Default::default()
        };
        assert!(block(store.update_api_key(key.id, &admin)).is_err());
        assert!(block(store.ensure_system_api_key(KeyKind::User, "x")).is_err());
    }
}
