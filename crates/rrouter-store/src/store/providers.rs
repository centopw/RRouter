use crate::backend::ConnGuard;
use crate::db_params;
use crate::store::{now, Store};
use rrouter_auth::Credentials;
use rrouter_core::{Error, Result};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderProfile {
    pub provider: String,
    pub code: String,
    pub display: Option<String>,
    pub dialect: Option<String>,
    pub base_url: Option<String>,
    pub created_at: i64,
    pub currency: String,
    pub usd_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyCustomEndpoint {
    pub connection_id: Uuid,
    pub provider: String,
    pub name: String,
    pub base_url: String,
}

impl Store {
    pub async fn list_provider_profiles(&self) -> Result<Vec<ProviderProfile>> {
        self.read(move |_s, conn| -> Result<Vec<ProviderProfile>> {
            conn.query_all(
                "SELECT provider, code, display, dialect, base_url, created_at, currency, usd_rate \
                 FROM provider_profiles ORDER BY provider ASC",
                db_params![],
                |r| {
                    Ok(ProviderProfile {
                        provider: r.get(0)?,
                        code: r.get(1)?,
                        display: r.get(2)?,
                        dialect: r.get(3)?,
                        base_url: r.get(4)?,
                        created_at: r.get(5)?,
                        currency: r.get(6)?,
                        usd_rate: r.get(7)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn provider_profile(&self, provider: &str) -> Result<Option<ProviderProfile>> {
        let provider_owned = provider.to_string();
        self.read(move |_s, conn| -> Result<Option<ProviderProfile>> {
            let provider = provider_owned.as_str();

            conn.query_optional(
                "SELECT provider, code, display, dialect, base_url, created_at, currency, usd_rate \
                 FROM provider_profiles WHERE provider = ?1",
                db_params![provider],
                |r| {
                    Ok(ProviderProfile {
                        provider: r.get(0)?,
                        code: r.get(1)?,
                        display: r.get(2)?,
                        dialect: r.get(3)?,
                        base_url: r.get(4)?,
                        created_at: r.get(5)?,
                        currency: r.get(6)?,
                        usd_rate: r.get(7)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn set_provider_code(&self, provider: &str, code: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        let code_owned = code.to_string();
        self.write(move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let code = code_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET code = ?1 WHERE provider = ?2",
                db_params![code, provider],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn set_provider_currency(
        &self,
        provider: &str,
        currency: &str,
        usd_rate: f64,
    ) -> Result<bool> {
        let provider_owned = provider.to_string();
        let currency_owned = currency.to_string();
        self.write(move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let currency = currency_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET currency = ?1, usd_rate = ?2 WHERE provider = ?3",
                db_params![currency, usd_rate, provider],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn code_taken(&self, code: &str, except: Option<&str>) -> Result<bool> {
        let code_owned = code.to_string();
        let except_owned = except.map(str::to_owned);
        self.write(move |s| -> Result<bool> {
            let code = code_owned.as_str();
            let except = except_owned.as_deref();

            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM provider_profiles WHERE code = ?1 AND provider <> ?2",
                db_params![code, except.unwrap_or("")],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn create_custom_provider(&self, profile: &ProviderProfile) -> Result<()> {
        let profile_owned = profile.clone();
        self.write(move |s| -> Result<()> {
            let profile = &profile_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO provider_profiles \
                 (provider, code, display, dialect, base_url, created_at, currency, usd_rate) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                db_params![
                    profile.provider.as_str(),
                    profile.code.as_str(),
                    profile.display.as_deref(),
                    profile.dialect.as_deref(),
                    profile.base_url.as_deref(),
                    profile.created_at,
                    profile.currency.as_str(),
                    profile.usd_rate
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn seed_provider_profile(&self, provider: &str, code: &str) -> Result<()> {
        let provider_owned = provider.to_string();
        let code_owned = code.to_string();
        self.write(move |s| -> Result<()> {
            let provider = provider_owned.as_str();
            let code = code_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO provider_profiles (provider, code, created_at) \
                 VALUES (?1, ?2, ?3) ON CONFLICT(provider) DO NOTHING",
                db_params![provider, code, now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn update_custom_provider(&self, profile: &ProviderProfile) -> Result<bool> {
        let profile_owned = profile.clone();
        self.write(move |s| -> Result<bool> {
            let profile = &profile_owned;

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET code = ?1, display = ?2, dialect = ?3, base_url = ?4, \
                 currency = ?5, usd_rate = ?6 WHERE provider = ?7 AND display IS NOT NULL",
                db_params![
                    profile.code.as_str(),
                    profile.display.as_deref(),
                    profile.dialect.as_deref(),
                    profile.base_url.as_deref(),
                    profile.currency.as_str(),
                    profile.usd_rate,
                    profile.provider.as_str()
                ],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn delete_custom_provider(&self, provider: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        self.write(move |s| -> Result<bool> {
            let provider = provider_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM provider_profiles WHERE provider = ?1 AND display IS NOT NULL",
                db_params![provider],
            )?;
            if n == 0 {
                return Ok(false);
            }
            conn.execute(
                "DELETE FROM models WHERE provider = ?1",
                db_params![provider],
            )?;
            s.bump_config();
            Ok(true)
        })
        .await
    }

    pub async fn legacy_custom_endpoints(&self) -> Result<Vec<LegacyCustomEndpoint>> {
        self.write(move |s| -> Result<Vec<LegacyCustomEndpoint>> {
            let raws: Vec<(Uuid, String, String, Vec<u8>)> = {
                let mut conn = s.db_conn()?;
                let rows = conn.query_all(
                    "SELECT id, provider, name, data FROM connections \
                     WHERE provider IN ('openai', 'anthropic') AND auth_type = 'api_key' \
                       AND name IS NOT NULL AND TRIM(name) <> '' \
                     ORDER BY created_at ASC, id ASC",
                    db_params![],
                    |r| {
                        let raw: String = r.get(0)?;
                        Ok((
                            raw,
                            r.get::<String>(1)?,
                            r.get::<String>(2)?,
                            r.get::<Vec<u8>>(3)?,
                        ))
                    },
                )?;
                let mut out = Vec::new();
                for (raw, provider, name, blob) in rows {
                    let id = Uuid::parse_str(&raw)
                        .map_err(|e| Error::Store(format!("connection id {raw:?}: {e}")))?;
                    out.push((id, provider, name, blob));
                }
                out
            };
            let mut out = Vec::new();
            for (id, provider, name, blob) in raws {
                let plain = s.cipher.open(id.as_bytes(), &blob)?;
                let credentials: Credentials = serde_json::from_slice(&plain).map_err(|e| {
                    Error::Store(format!("credential blob for {id} is not valid JSON: {e}"))
                })?;
                let Some(base_url) = credentials
                    .base_url_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                else {
                    continue;
                };
                out.push(LegacyCustomEndpoint {
                    connection_id: id,
                    provider,
                    name: name.trim().to_string(),
                    base_url: base_url.trim_end_matches('/').to_string(),
                });
            }
            out.retain(|endpoint| !endpoint.name.is_empty());
            Ok(out)
        })
        .await
    }

    pub async fn repoint_custom_endpoint(
        &self,
        connection_id: Uuid,
        provider: &str,
        models_follow: bool,
    ) -> Result<bool> {
        let provider_owned = provider.to_string();
        self.write(move |s| -> Result<bool> {
            let provider = provider_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let old: Option<String> = tx.query_optional(
                "SELECT provider FROM connections WHERE id = ?1",
                db_params![connection_id.to_string()],
                |r| r.get(0),
            )?;
            let Some(old) = old else {
                return Ok(false);
            };
            tx.execute(
                "UPDATE connections SET provider = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![connection_id.to_string(), provider, now()],
            )?;
            tx.execute(
                "UPDATE free_models SET provider = ?2 WHERE connection_id = ?1",
                db_params![connection_id.to_string(), provider],
            )?;
            if models_follow && old != provider {
                tx.execute(
                    "UPDATE models SET provider = ?2 \
                     WHERE provider = ?1 AND source IN ('custom', 'upstream', 'probe')",
                    db_params![old, provider],
                )?;
            }
            tx.commit()?;
            s.bump_config();
            s.invalidate_credential(connection_id);
            Ok(true)
        })
        .await
    }

    pub async fn data_migration_applied(&self, name: &str) -> Result<bool> {
        let name_owned = name.to_string();
        self.write(move |s| -> Result<bool> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM data_migrations WHERE name = ?1",
                db_params![name],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn mark_data_migration(&self, name: &str) -> Result<()> {
        let name_owned = name.to_string();
        self.write(move |s| -> Result<()> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO data_migrations (name, applied_at) VALUES (?1, ?2) \
                 ON CONFLICT(name) DO NOTHING",
                db_params![name, now()],
            )?;
            Ok(())
        })
        .await
    }
}

pub(super) fn legacy_named(
    conn: &mut ConnGuard<'_>,
    table: &str,
    name_column: &str,
    name: &str,
) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT {name_column}, legacy_names FROM {table} WHERE lower(legacy_names) LIKE ?1"
    );
    let rows = conn.query_all(
        &sql,
        db_params![format!("%\"{}\"%", name.to_lowercase())],
        |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)),
    )?;
    Ok(rows
        .into_iter()
        .filter(|(_, raw)| {
            serde_json::from_str::<Vec<String>>(raw).is_ok_and(|names| {
                names
                    .iter()
                    .any(|old| old.eq_ignore_ascii_case(name) || old == name)
            })
        })
        .map(|(stored, _)| stored)
        .collect())
}
