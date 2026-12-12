use std::time::{SystemTime, UNIX_EPOCH};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::RngCore;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::backend::DbRow;
use crate::db_params;
use crate::store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRole {
    Admin,
    Member,
    Viewer,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "admin" => Some(Self::Admin),
            "member" => Some(Self::Member),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Viewer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Uuid,
    pub name: String,
    pub email: String,
    pub role: UserRole,
    pub is_owner: bool,
    pub disabled: bool,
    pub created_at: i64,
    pub last_sign_in_at: Option<i64>,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == UserRole::Admin
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub token_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

pub const MAX_SESSION_IP: usize = 64;
pub const MAX_SESSION_USER_AGENT: usize = 512;

fn session_metadata(raw: Option<&str>, limit: usize) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(limit).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub id: Uuid,
    pub email: String,
    pub role: UserRole,
    pub created_by: Uuid,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
}

pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| Error::Store(format!("password hash: {e}")))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn hash_secret(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_token() -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn random_setup_code() -> String {
    let mut bytes = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!("{}-{}", &hex[..4], &hex[4..])
}

pub fn random_recovery_codes() -> Vec<String> {
    (0..10)
        .map(|_| {
            let mut bytes = [0u8; 5];
            rand::rngs::OsRng.fill_bytes(&mut bytes);
            let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
            format!("{}-{}", &hex[..5], &hex[5..])
        })
        .collect()
}

fn row_to_user(r: &DbRow<'_>) -> Result<User> {
    Ok(User {
        id: Uuid::parse_str(&r.get::<String>(0)?).unwrap_or_default(),
        name: r.get(1)?,
        email: r.get(2)?,
        role: UserRole::from_stored(&r.get::<String>(3)?),
        is_owner: r.get::<i64>(4)? != 0,
        disabled: r.get::<i64>(5)? != 0,
        created_at: r.get(6)?,
        last_sign_in_at: r.get(7)?,
    })
}

fn row_to_invite(r: &DbRow<'_>) -> Result<Invite> {
    Ok(Invite {
        id: Uuid::parse_str(&r.get::<String>(0)?).unwrap_or_default(),
        email: r.get(1)?,
        role: UserRole::from_stored(&r.get::<String>(2)?),
        created_by: Uuid::parse_str(&r.get::<String>(3)?).unwrap_or_default(),
        created_at: r.get(4)?,
        expires_at: r.get(5)?,
        used_at: r.get(6)?,
    })
}

const USER_COLUMNS: &str = "id, name, email, role, is_owner, disabled, created_at, last_sign_in_at";

impl Store {
    pub async fn users_exist(&self) -> Result<bool> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<bool> {
            let count: i64 =
                conn.query_row("SELECT count(*) FROM users", db_params![], |r| r.get(0))?;
            Ok(count > 0)
        })
        .await
    }

    pub async fn users(&self) -> Result<Vec<User>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<User>> {
            conn.query_all(
                &format!("SELECT {USER_COLUMNS} FROM users ORDER BY is_owner DESC, created_at"),
                db_params![],
                row_to_user,
            )
        })
        .await
    }

    pub async fn user(&self, id: Uuid) -> Result<Option<User>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<User>> {
            conn.query_optional(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_user,
            )
        })
        .await
    }

    pub async fn user_by_email(&self, email: &str) -> Result<Option<User>> {
        let email_owned = email.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<User>> {
            let email = email_owned.as_str();
            conn.query_optional(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE email = ?1"),
                db_params![normalize_email(email)],
                row_to_user,
            )
        })
        .await
    }

    pub async fn create_user(
        &self,
        name: &str,
        email: &str,
        password_hash: &str,
        role: UserRole,
        is_owner: bool,
    ) -> Result<User> {
        let name_owned = name.to_string();
        let email_owned = email.to_string();
        let password_hash_owned = password_hash.to_string();
        crate::store::db_async(self, move |s| async move {
            let name = name_owned.as_str();
            let email = email_owned.as_str();
            let password_hash = password_hash_owned.as_str();

            let email = normalize_email(email);
            if s.user_by_email(&email).await?.is_some() {
                return Err(Error::BadRequest(
                    "that email already has an account".into(),
                ));
            }
            let id = Uuid::new_v4();
            s.db_conn()?.execute(
                "INSERT INTO users (id, name, email, password_hash, role, is_owner, \
                 disabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                db_params![
                    id.to_string(),
                    name.trim(),
                    email,
                    password_hash,
                    role.as_str(),
                    if is_owner { 1i64 } else { 0i64 },
                    now(),
                ],
            )?;
            s.user(id)
                .await?
                .ok_or_else(|| Error::Store("user vanished after insert".into()))
        })
        .await
    }

    pub async fn create_first_user(
        &self,
        name: &str,
        email: &str,
        password_hash: &str,
    ) -> Result<Option<User>> {
        let name_owned = name.to_string();
        let email_owned = email.to_string();
        let password_hash_owned = password_hash.to_string();
        crate::store::db_async(self, move |s| async move {
            let name = name_owned.as_str();
            let email = email_owned.as_str();
            let password_hash = password_hash_owned.as_str();

            let email = normalize_email(email);
            let id = Uuid::new_v4();
            let inserted = s.db_conn()?.execute(
                "INSERT INTO users (id, name, email, password_hash, role, is_owner, disabled, \
                 created_at) SELECT ?1, ?2, ?3, ?4, 'admin', 1, 0, ?5 \
                 WHERE NOT EXISTS (SELECT 1 FROM users)",
                db_params![id.to_string(), name.trim(), email, password_hash, now()],
            )?;
            if inserted == 0 {
                return Ok(None);
            }
            s.user(id).await
        })
        .await
    }

    pub async fn update_user(
        &self,
        id: Uuid,
        role: Option<UserRole>,
        disabled: Option<bool>,
    ) -> Result<Option<User>> {
        crate::store::db_async(self, move |s| async move {
            let Some(existing) = s.user(id).await? else {
                return Ok(None);
            };
            if existing.is_owner
                && (role.is_some_and(|r| r != UserRole::Admin) || disabled == Some(true))
            {
                return Err(Error::Forbidden {
                    code: "owner_protected",
                    message: "the owner account cannot be demoted or disabled".into(),
                });
            }
            s.db_conn()?.execute(
                "UPDATE users SET role = coalesce(?2, role), \
                 disabled = coalesce(?3, disabled) WHERE id = ?1",
                db_params![
                    id.to_string(),
                    role.map(UserRole::as_str),
                    disabled.map(|d| if d { 1i64 } else { 0i64 }),
                ],
            )?;
            s.user(id).await
        })
        .await
    }

    pub async fn delete_user(&self, id: Uuid) -> Result<bool> {
        let Some(existing) = self.user(id).await? else {
            return Ok(false);
        };
        crate::store::db(self, move |s| -> Result<bool> {
            if existing.is_owner {
                return Err(Error::Forbidden {
                    code: "owner_protected",
                    message: "the owner account cannot be deleted".into(),
                });
            }
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            for statement in [
                "DELETE FROM user_sessions WHERE user_id = ?1",
                "DELETE FROM user_recovery_codes WHERE user_id = ?1",
                "DELETE FROM invites WHERE created_by = ?1",
                "DELETE FROM users WHERE id = ?1",
            ] {
                tx.execute(statement, db_params![id.to_string()])?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    pub async fn set_user_password(&self, id: Uuid, password_hash: &str) -> Result<()> {
        let password_hash_owned = password_hash.to_string();
        crate::store::db_async(self, move |s| async move {
            let password_hash = password_hash_owned.as_str();

            let changed = s.db_conn()?.execute(
                "UPDATE users SET password_hash = ?2 WHERE id = ?1",
                db_params![id.to_string(), password_hash],
            )?;
            if changed == 0 {
                return Err(Error::NotFound(format!("user {id}")));
            }
            s.delete_user_sessions(id).await
        })
        .await
    }

    pub async fn password_hash(&self, id: Uuid) -> Result<Option<String>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<String>> {
            conn.query_optional(
                "SELECT password_hash FROM users WHERE id = ?1",
                db_params![id.to_string()],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn rename_user(&self, id: Uuid, name: &str) -> Result<Option<User>> {
        let name_owned = name.to_string();
        crate::store::db_async(self, move |s| async move {
            let name = name_owned.as_str();

            let name = name.trim();
            if name.is_empty() || name.chars().count() > 100 {
                return Err(Error::BadRequest("name must be 1–100 characters".into()));
            }
            s.db_conn()?.execute(
                "UPDATE users SET name = ?2 WHERE id = ?1",
                db_params![id.to_string(), name],
            )?;
            s.user(id).await
        })
        .await
    }

    pub async fn delete_sessions_except(&self, user_id: Uuid, keep: &str) -> Result<usize> {
        let keep_owned = keep.to_string();
        crate::store::db(self, move |s| -> Result<usize> {
            let keep = keep_owned.as_str();

            s.db_conn()?.execute(
                "DELETE FROM user_sessions WHERE user_id = ?1 AND token_hash <> ?2",
                db_params![user_id.to_string(), keep],
            )
        })
        .await
    }

    pub async fn mark_signed_in(&self, id: Uuid) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            s.db_conn()?.execute(
                "UPDATE users SET last_sign_in_at = ?2 WHERE id = ?1",
                db_params![id.to_string(), now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn add_recovery_codes(&self, user_id: Uuid, hashes: &[String]) -> Result<()> {
        let hashes_owned = hashes.to_vec();
        crate::store::db(self, move |s| -> Result<()> {
            let hashes = hashes_owned.as_slice();

            let mut conn = s.db_conn()?;
            for hash in hashes {
                conn.execute(
                    "INSERT INTO user_recovery_codes (user_id, code_hash) VALUES (?1, ?2)",
                    db_params![user_id.to_string(), hash.as_str()],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub async fn consume_recovery_code(&self, code_hash: &str, at: i64) -> Result<Option<Uuid>> {
        let code_hash_owned = code_hash.to_string();
        crate::store::db(self, move |s| -> Result<Option<Uuid>> {
            let code_hash = code_hash_owned.as_str();

            let owner: Option<String> = s.db_conn()?.query_optional(
                "UPDATE user_recovery_codes SET used_at = ?2 \
                 WHERE code_hash = ?1 AND used_at IS NULL RETURNING user_id",
                db_params![code_hash, at],
                |r| r.get(0),
            )?;
            Ok(owner.and_then(|raw| Uuid::parse_str(&raw).ok()))
        })
        .await
    }

    pub async fn create_session(
        &self,
        token_hash: &str,
        user_id: Uuid,
        expires_at: i64,
        remember: bool,
        ip: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<()> {
        let token_hash_owned = token_hash.to_string();
        let ip_owned = ip.map(str::to_owned);
        let user_agent_owned = user_agent.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let token_hash = token_hash_owned.as_str();
            let ip = ip_owned.as_deref();
            let user_agent = user_agent_owned.as_deref();

            let ip = session_metadata(ip, MAX_SESSION_IP);
            let user_agent = session_metadata(user_agent, MAX_SESSION_USER_AGENT);
            s.db_conn()?.execute(
                "INSERT INTO user_sessions \
                 (token_hash, user_id, created_at, expires_at, remember, ip, user_agent) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                db_params![
                    token_hash,
                    user_id.to_string(),
                    now(),
                    expires_at,
                    remember as i64,
                    ip,
                    user_agent
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn prune_ephemeral_sessions(&self) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            s.db_conn()?
                .execute("DELETE FROM user_sessions WHERE remember = 0", db_params![])
        })
        .await
    }

    pub async fn rotate_session(&self, old_hash: &str, new_hash: &str) -> Result<bool> {
        let old_hash_owned = old_hash.to_string();
        let new_hash_owned = new_hash.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let old_hash = old_hash_owned.as_str();
            let new_hash = new_hash_owned.as_str();

            let changed = s.db_conn()?.execute(
                "UPDATE user_sessions SET token_hash = ?2 WHERE token_hash = ?1",
                db_params![old_hash, new_hash],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn session_remember(&self, token_hash: &str) -> Result<Option<bool>> {
        let token_hash_owned = token_hash.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<bool>> {
            let token_hash = token_hash_owned.as_str();

            conn.query_optional(
                "SELECT remember FROM user_sessions WHERE token_hash = ?1",
                db_params![token_hash],
                |r| Ok(r.get::<i64>(0)? != 0),
            )
        })
        .await
    }

    pub async fn session_user(&self, token_hash: &str, at: i64) -> Result<Option<User>> {
        let token_hash_owned = token_hash.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<User>> {
            let token_hash = token_hash_owned.as_str();

            conn.query_optional(
                "SELECT u.id, u.name, u.email, u.role, u.is_owner, u.disabled, \
                 u.created_at, u.last_sign_in_at FROM user_sessions s \
                 JOIN users u ON u.id = s.user_id \
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled = 0",
                db_params![token_hash, at],
                row_to_user,
            )
        })
        .await
    }

    pub async fn sessions_for_user(&self, user_id: Uuid) -> Result<Vec<SessionInfo>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<SessionInfo>> {
            let now = now();
            conn.query_all(
                "SELECT token_hash, created_at, expires_at, ip, user_agent FROM user_sessions \
                 WHERE user_id = ?1 AND expires_at > ?2 ORDER BY created_at DESC",
                db_params![user_id.to_string(), now],
                |r| {
                    Ok(SessionInfo {
                        token_hash: r.get(0)?,
                        created_at: r.get(1)?,
                        expires_at: r.get(2)?,
                        ip: r.get(3)?,
                        user_agent: r.get(4)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn delete_user_session(&self, user_id: Uuid, token_hash: &str) -> Result<bool> {
        let token_hash_owned = token_hash.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let token_hash = token_hash_owned.as_str();

            let changed = s.db_conn()?.execute(
                "DELETE FROM user_sessions WHERE user_id = ?1 AND token_hash = ?2",
                db_params![user_id.to_string(), token_hash],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn delete_session(&self, token_hash: &str) -> Result<()> {
        let token_hash_owned = token_hash.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let token_hash = token_hash_owned.as_str();

            s.db_conn()?.execute(
                "DELETE FROM user_sessions WHERE token_hash = ?1",
                db_params![token_hash],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn delete_user_sessions(&self, user_id: Uuid) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            s.db_conn()?.execute(
                "DELETE FROM user_sessions WHERE user_id = ?1",
                db_params![user_id.to_string()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn prune_sessions(&self, at: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            s.db_conn()?.execute(
                "DELETE FROM user_sessions WHERE expires_at <= ?1",
                db_params![at],
            )
        })
        .await
    }

    pub async fn create_invite(
        &self,
        email: &str,
        role: UserRole,
        token_hash: &str,
        created_by: Uuid,
        expires_at: i64,
    ) -> Result<Invite> {
        let email_owned = email.to_string();
        let token_hash_owned = token_hash.to_string();
        crate::store::db_async(self, move |s| async move {
            let email = email_owned.as_str();
            let token_hash = token_hash_owned.as_str();

            let id = Uuid::new_v4();
            s.db_conn()?.execute(
                "INSERT INTO invites (id, email, role, token_hash, created_by, created_at, \
                 expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                db_params![
                    id.to_string(),
                    normalize_email(email),
                    role.as_str(),
                    token_hash,
                    created_by.to_string(),
                    now(),
                    expires_at,
                ],
            )?;
            s.invite(id)
                .await?
                .ok_or_else(|| Error::Store("invite vanished after insert".into()))
        })
        .await
    }

    pub async fn invite(&self, id: Uuid) -> Result<Option<Invite>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<Invite>> {
            conn.query_optional(
                "SELECT id, email, role, created_by, created_at, expires_at, used_at \
                 FROM invites WHERE id = ?1",
                db_params![id.to_string()],
                row_to_invite,
            )
        })
        .await
    }

    pub async fn invite_by_token(&self, token_hash: &str, at: i64) -> Result<Option<Invite>> {
        let token_hash_owned = token_hash.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<Invite>> {
            let token_hash = token_hash_owned.as_str();

            conn.query_optional(
                "SELECT id, email, role, created_by, created_at, expires_at, used_at \
                 FROM invites WHERE token_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
                db_params![token_hash, at],
                row_to_invite,
            )
        })
        .await
    }

    pub async fn consume_invite(&self, id: Uuid, at: i64) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let changed = s.db_conn()?.execute(
                "UPDATE invites SET used_at = ?2 WHERE id = ?1 AND used_at IS NULL",
                db_params![id.to_string(), at],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn delete_invite(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let changed = s.db_conn()?.execute(
                "DELETE FROM invites WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn pending_invites(&self) -> Result<Vec<Invite>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<Invite>> {
            conn.query_all(
                "SELECT id, email, role, created_by, created_at, expires_at, used_at \
                 FROM invites ORDER BY created_at DESC",
                db_params![],
                row_to_invite,
            )
        })
        .await
    }
}
