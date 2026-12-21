use crate::backend::{DbRow, DbTx};
use crate::db_params;
use crate::store::providers::legacy_named;
use crate::store::{now, uuid_col, Store};
use rrouter_core::{Error, Result};
use uuid::Uuid;

pub const MAX_COMBO_ROUTER_MODEL: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    pub id: Uuid,
    pub name: String,
    pub stored_name: String,
    pub models: Vec<String>,
    pub strategy: ComboStrategy,
    pub router_model: Option<String>,
    pub tier: Option<ComboTier>,
    pub cursor: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComboStrategy {
    Fallback,
    RoundRobin,
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComboTier {
    Subscription,
    Paid,
    Free,
}

impl ComboTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::Paid => "paid",
            Self::Free => "free",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "subscription" => Some(Self::Subscription),
            "paid" => Some(Self::Paid),
            "free" => Some(Self::Free),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Option<Self> {
        Self::parse(raw)
    }
}

impl ComboStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fallback => "fallback",
            Self::RoundRobin => "round_robin",
            Self::Smart => "smart",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "fallback" => Some(Self::Fallback),
            "round_robin" => Some(Self::RoundRobin),
            "smart" => Some(Self::Smart),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Fallback)
    }
}

impl Store {
    pub async fn upsert_combo(&self, name: &str, models: &[String]) -> Result<Combo> {
        self.upsert_combo_with(name, models, ComboStrategy::Fallback, None)
            .await
    }

    pub async fn upsert_combo_with(
        &self,
        name: &str,
        models: &[String],
        strategy: ComboStrategy,
        router_model: Option<&str>,
    ) -> Result<Combo> {
        let name = self.canonical_combo_name(name).await?;
        let name_owned = name.to_string();
        let models_owned = models.to_vec();
        let router_model_owned = router_model.map(str::to_owned);
        self.write(move |s| -> Result<Combo> {
            let name = name_owned.as_str();
            let models = models_owned.as_slice();
            let router_model = router_model_owned.as_deref();
            let mut unique = Vec::with_capacity(models.len());
            for model in models {
                if !unique.contains(model) {
                    unique.push(model.clone());
                }
            }
            let json = serde_json::to_string(&unique)?;
            let router_model = match strategy {
                ComboStrategy::Smart => {
                    let raw = router_model.ok_or_else(|| {
                        Error::BadRequest("smart combos require router_model".into())
                    })?;
                    let router = raw.trim();
                    if router.is_empty() {
                        return Err(Error::BadRequest(
                            "smart combos require router_model".into(),
                        ));
                    }
                    if router.chars().count() > MAX_COMBO_ROUTER_MODEL {
                        return Err(Error::BadRequest(format!(
                            "router_model is limited to {MAX_COMBO_ROUTER_MODEL} characters"
                        )));
                    }
                    if router == name {
                        return Err(Error::BadRequest(
                            "router_model must not be the combo name".into(),
                        ));
                    }
                    Some(router.to_string())
                }
                ComboStrategy::Fallback | ComboStrategy::RoundRobin => None,
            };

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let existing: Option<(Uuid, i64, Option<String>)> = tx.query_optional(
                "SELECT id, created_at, tier FROM combos WHERE name = ?1",
                db_params![name],
                |r| Ok((uuid_col(r.get(0)?)?, r.get(1)?, r.get(2)?)),
            )?;
            if let Some(router) = &router_model {
                if combo_reference(&mut tx, router, name)? {
                    return Err(Error::BadRequest(
                        "router_model resolves to a combo; a smart combo cannot recurse".into(),
                    ));
                }
            }
            let (id, created_at, tier) = existing.unwrap_or_else(|| (Uuid::new_v4(), now(), None));
            tx.execute(
                "INSERT INTO combos (id, name, models, strategy, router_model, cursor, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6) \
                 ON CONFLICT(name) DO UPDATE SET models = excluded.models, \
                 strategy = excluded.strategy, router_model = excluded.router_model, cursor = 0",
                db_params![
                    id.to_string(),
                    name,
                    json,
                    strategy.as_str(),
                    router_model.as_deref(),
                    created_at
                ],
            )?;
            tx.commit()?;
            s.bump_config();
            Ok(Combo {
                id,
                name: name.to_string(),
                stored_name: name.to_string(),
                models: unique,
                strategy,
                router_model,
                tier: tier.as_deref().and_then(ComboTier::from_stored),
                cursor: 0,
                created_at,
            })
        })
        .await
    }

    pub async fn set_combo_tier(
        &self,
        name: &str,
        tier: Option<ComboTier>,
    ) -> Result<Option<Combo>> {
        let Some(combo) = self.get_combo(name).await? else {
            return Ok(None);
        };
        let stored = combo.stored_name.clone();
        let text = tier.map(|tier| tier.as_str().to_string());
        let changed = self
            .write(move |s| -> Result<bool> {
                let mut conn = s.db_conn()?;
                let n = conn.execute(
                    "UPDATE combos SET tier = ?2 WHERE name = ?1",
                    db_params![stored, text],
                )?;
                Ok(n > 0)
            })
            .await?;
        if !changed {
            return Ok(None);
        }
        self.get_combo(name).await
    }

    pub async fn next_combo_start(&self, name: &str) -> Result<Option<usize>> {
        let stored = match self.combo_stored_name(name).await? {
            Some(stored) => stored,
            None => return Ok(None),
        };
        let name_owned = name.to_string();
        self.write(move |s| -> Result<Option<usize>> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let row: Option<(i64, String)> = tx.query_optional(
                "SELECT cursor, models FROM combos WHERE name = ?1",
                db_params![stored.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let Some((cursor, models)) = row else {
                return Ok(None);
            };
            let count = serde_json::from_str::<Vec<String>>(&models)
                .map_err(|e| Error::Store(format!("combo {name} models: {e}")))?
                .len();
            if count == 0 {
                return Ok(Some(0));
            }
            let start = cursor.rem_euclid(count as i64) as usize;
            tx.execute(
                "UPDATE combos SET cursor = ?2 WHERE name = ?1",
                db_params![stored.as_str(), ((start + 1) % count) as i64],
            )?;
            tx.commit()?;
            Ok(Some(start))
        })
        .await
    }

    async fn combo_stored_name(&self, name: &str) -> Result<Option<String>> {
        Ok(self.get_combo(name).await?.map(|combo| combo.stored_name))
    }

    pub async fn get_combo(&self, name: &str) -> Result<Option<Combo>> {
        let name_owned = name.to_string();
        self.read(move |_s, conn| -> Result<Option<Combo>> {
            let name = name_owned.as_str();

            let want = crate::canonical_ref(name);
            if want.is_empty() {
                return Ok(None);
            }
            let rows = conn.query_all(
                "SELECT id, name, models, strategy, router_model, cursor, created_at, tier FROM combos ORDER BY name ASC",
                db_params![],
                row_to_combo,
            )?;
            let mut exact = None;
            for row in &rows {
                if crate::canonical_ref(&row.name) != want {
                    continue;
                }
                if row.name == name || row.name == want {
                    exact = Some(row.name.clone());
                    break;
                }
                exact.get_or_insert_with(|| row.name.clone());
            }
            if let Some(exact_name) = exact {
                if let Some(row) = rows.into_iter().find(|r| r.name == exact_name) {
                    return decode_combo(row).map(Some);
                }
                return Ok(None);
            }
            let legacy = legacy_named(conn, "combos", "name", name)?;
            match rows.into_iter().find(|row| legacy.contains(&row.name)) {
                Some(row) => decode_combo(row).map(Some),
                None => Ok(None),
            }
        })
        .await
    }

    pub async fn list_combos(&self) -> Result<Vec<Combo>> {
        self.write(move |s| -> Result<Vec<Combo>> {
            let rows = {
                let mut conn = s.db_conn()?;
                conn.query_all(
                    "SELECT id, name, models, strategy, router_model, cursor, created_at, tier FROM combos ORDER BY name ASC",
                    db_params![],
                    row_to_combo,
                )?
            };
            rows.into_iter().map(decode_combo).collect()
        })
        .await
    }

    pub async fn prune_combo_members(
        &self,
        removals: &std::collections::HashMap<Uuid, Vec<String>>,
    ) -> Result<(Vec<Uuid>, Vec<Uuid>)> {
        let removals_owned = removals.clone();
        self.write(move |s| -> Result<(Vec<Uuid>, Vec<Uuid>)> {
            let removals = &removals_owned;

            if removals.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let mut changed = Vec::new();
            let mut left_empty = Vec::new();
            for (id, dropping) in removals {
                let row: Option<String> = tx.query_optional(
                    "SELECT models FROM combos WHERE id = ?1",
                    db_params![id.to_string()],
                    |r| r.get(0),
                )?;
                let Some(raw) = row else {
                    continue;
                };
                let current: Vec<String> = serde_json::from_str(&raw)
                    .map_err(|e| Error::Store(format!("combo {id} models: {e}")))?;
                let kept: Vec<String> = current
                    .iter()
                    .filter(|model| !dropping.contains(model))
                    .cloned()
                    .collect();
                if kept.len() == current.len() {
                    continue;
                }
                if kept.is_empty() {
                    tracing::warn!(combo = %id, "combo left with no servable members; kept as is");
                    left_empty.push(*id);
                    continue;
                }
                let json = serde_json::to_string(&kept)?;
                tx.execute(
                    "UPDATE combos SET models = ?2 WHERE id = ?1",
                    db_params![id.to_string(), json],
                )?;
                changed.push(*id);
            }
            tx.commit()?;
            s.bump_config();
            Ok((changed, left_empty))
        })
        .await
    }

    pub async fn delete_combo(&self, name: &str) -> Result<bool> {
        let name_owned = name.to_string();
        self.write_async(move |s| async move {
            let name = name_owned.as_str();

            let Some(stored) = s.combo_stored_name(name).await? else {
                let mut conn = s.db_conn()?;
                let legacy = legacy_named(&mut conn, "combos", "name", name)?;
                let mut deleted = 0;
                for old in legacy {
                    deleted +=
                        conn.execute("DELETE FROM combos WHERE name = ?1", db_params![old])?;
                }
                if deleted > 0 {
                    s.bump_config();
                }
                return Ok(deleted > 0);
            };
            let mut conn = s.db_conn()?;
            let n = conn.execute("DELETE FROM combos WHERE name = ?1", db_params![stored])?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    async fn canonical_combo_name(&self, name: &str) -> Result<String> {
        let name_owned = name.to_string();
        self.write_async(move |s| async move {
            let name = name_owned.as_str();

            let canonical = crate::canonical_ref(name);
            if canonical.is_empty() {
                return Err(Error::BadRequest(format!(
                    "combo name {name:?} is empty once normalised"
                )));
            }
            if let Some(stored) = s.combo_stored_name(name).await? {
                if stored != canonical {
                    let mut conn = s.db_conn()?;
                    conn.execute(
                        "UPDATE combos SET name = ?2 WHERE name = ?1",
                        db_params![stored, canonical.as_str()],
                    )?;
                }
                return Ok(canonical);
            }
            Ok(canonical)
        })
        .await
    }
}

struct RawCombo {
    id: Uuid,
    name: String,
    models: String,
    strategy: String,
    router_model: Option<String>,
    cursor: i64,
    created_at: i64,
    tier: Option<String>,
}

pub(crate) fn validate_anchor(raw: &str) -> Result<String> {
    let anchor = raw.trim();
    let (hour, minute) = anchor
        .split_once(':')
        .ok_or_else(|| Error::BadRequest("anchor must be HH:MM".into()))?;
    let valid = hour.len() == 2
        && minute.len() == 2
        && hour.bytes().all(|b| b.is_ascii_digit())
        && minute.bytes().all(|b| b.is_ascii_digit())
        && hour.parse::<u8>().is_ok_and(|h| h < 24)
        && minute.parse::<u8>().is_ok_and(|m| m < 60);
    if !valid {
        return Err(Error::BadRequest("anchor must be HH:MM".into()));
    }
    Ok(format!("{hour}:{minute}"))
}

fn row_to_combo(r: &DbRow<'_>) -> Result<RawCombo> {
    Ok(RawCombo {
        id: uuid_col(r.get(0)?)?,
        name: r.get(1)?,
        models: r.get(2)?,
        strategy: r.get(3)?,
        router_model: r.get(4)?,
        cursor: r.get(5)?,
        created_at: r.get(6)?,
        tier: r.get(7)?,
    })
}

fn decode_combo(raw: RawCombo) -> Result<Combo> {
    let models: Vec<String> = serde_json::from_str(&raw.models)
        .map_err(|e| Error::Store(format!("combo {} has invalid models JSON: {e}", raw.name)))?;
    let canonical = crate::canonical_ref(&raw.name);
    let name = if canonical.is_empty() {
        raw.name.clone()
    } else {
        canonical
    };
    Ok(Combo {
        id: raw.id,
        name,
        stored_name: raw.name,
        models,
        strategy: ComboStrategy::from_stored(&raw.strategy),
        router_model: raw.router_model,
        tier: raw.tier.as_deref().and_then(ComboTier::from_stored),
        cursor: raw.cursor,
        created_at: raw.created_at,
    })
}

fn combo_reference(tx: &mut DbTx<'_>, reference: &str, self_name: &str) -> Result<bool> {
    let mut current = reference.trim().to_string();
    if let Some(target) = tx.query_optional(
        "SELECT target FROM model_aliases WHERE alias = ?1",
        db_params![current.as_str()],
        |r| r.get::<String>(0),
    )? {
        current = target;
    }
    if current.strip_prefix("combo:").is_some() {
        return Ok(true);
    }
    if current == self_name {
        return Ok(true);
    }
    let hit = tx.query_optional(
        "SELECT 1 FROM combos WHERE name = ?1",
        db_params![current.as_str()],
        |r| r.get::<i64>(0),
    )?;
    Ok(hit.is_some())
}
