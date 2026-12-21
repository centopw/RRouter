use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::backend::sql_u64;
use crate::db_params;
use crate::store::{
    uuid_col, window_reset, window_start, BudgetScope, BudgetUtilisation, BudgetWindow, Store,
};

pub const MAX_TEAM_NAME: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    TeamAdmin,
    Member,
    Viewer,
}

impl TeamRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TeamAdmin => "team_admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "team_admin" => Some(Self::TeamAdmin),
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
pub struct Team {
    pub id: Uuid,
    pub name: String,
    pub created_at: i64,
    pub budget_tokens: u64,
    pub budget_micros: u64,
    pub budget_window: BudgetWindow,
    pub allowed_models: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamMember {
    pub team_id: Uuid,
    pub user_id: Uuid,
    pub role: TeamRole,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamSpend {
    pub requests: u64,
    pub tokens: u64,
    pub cost_micros: u64,
}

#[derive(Debug, Clone, Default)]
pub struct TeamPatch {
    pub name: Option<String>,
    pub budget_tokens: Option<u64>,
    pub budget_micros: Option<u64>,
    pub budget_window: Option<BudgetWindow>,
    pub allowed_models: Option<Option<Vec<String>>>,
}

impl TeamPatch {
    pub fn apply(&self, team: &mut Team) {
        if let Some(name) = &self.name {
            team.name = normalize_name(name);
        }
        if let Some(v) = self.budget_tokens {
            team.budget_tokens = v;
        }
        if let Some(v) = self.budget_micros {
            team.budget_micros = v;
        }
        if let Some(window) = self.budget_window {
            team.budget_window = window;
        }
        if let Some(allowed) = &self.allowed_models {
            team.allowed_models = allowed.clone();
        }
    }
}

pub fn normalize_name(raw: &str) -> String {
    raw.trim().to_string()
}

fn check_name(name: &str) -> Result<String> {
    let name = normalize_name(name);
    if name.is_empty() {
        return Err(Error::BadRequest("a team name is required".into()));
    }
    if name.chars().count() > MAX_TEAM_NAME {
        return Err(Error::BadRequest(format!(
            "a team name is limited to {MAX_TEAM_NAME} characters"
        )));
    }
    Ok(name)
}

const TEAM_COLUMNS: &str =
    "id, name, created_at, budget_tokens, budget_micros, budget_window, allowed_models";

const TEAM_COLUMNS_T: &str = "t.id, t.name, t.created_at, t.budget_tokens, t.budget_micros, \
     t.budget_window, t.allowed_models";

pub(crate) fn decode_allowlist_db(raw: Option<String>) -> Result<Option<Vec<String>>> {
    match raw {
        Some(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| Error::Store(format!("decode allowlist: {e}"))),
        None => Ok(None),
    }
}

fn row_to_team_db(r: &crate::backend::DbRow<'_>) -> Result<Team> {
    let id_raw: String = r.get(0)?;
    let window_raw: String = r.get(5)?;
    Ok(Team {
        id: Uuid::parse_str(&id_raw)
            .map_err(|e| Error::Store(format!("invalid team id {id_raw:?}: {e}")))?,
        name: r.get(1)?,
        created_at: r.get(2)?,
        budget_tokens: r.get(3)?,
        budget_micros: r.get(4)?,
        budget_window: BudgetWindow::from_stored(&window_raw),
        allowed_models: decode_allowlist_db(r.get(6)?)?,
    })
}

fn row_to_member_db(r: &crate::backend::DbRow<'_>) -> Result<TeamMember> {
    let team_raw: String = r.get(0)?;
    let user_raw: String = r.get(1)?;
    let role_raw: String = r.get(2)?;
    Ok(TeamMember {
        team_id: Uuid::parse_str(&team_raw)
            .map_err(|e| Error::Store(format!("invalid team id {team_raw:?}: {e}")))?,
        user_id: Uuid::parse_str(&user_raw)
            .map_err(|e| Error::Store(format!("invalid user id {user_raw:?}: {e}")))?,
        role: TeamRole::from_stored(&role_raw),
        created_at: r.get(3)?,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Store {
    pub async fn create_team(
        &self,
        name: &str,
        budget_tokens: u64,
        budget_micros: u64,
        budget_window: BudgetWindow,
    ) -> Result<Team> {
        let name = check_name(name)?;
        if self.team_by_name(&name).await?.is_some() {
            return Err(Error::BadRequest("that team name is already taken".into()));
        }
        let name_owned = name.to_string();
        self.write(move |s| -> Result<Team> {
            let name = name_owned.as_str();

            let team = Team {
                id: Uuid::new_v4(),
                name: name.to_string(),
                created_at: now(),
                budget_tokens,
                budget_micros,
                budget_window,
                allowed_models: None,
            };
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO teams (id, name, created_at, budget_tokens, budget_micros, \
                 budget_window) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                crate::db_params![
                    team.id.to_string(),
                    team.name.as_str(),
                    team.created_at,
                    sql_u64(team.budget_tokens),
                    sql_u64(team.budget_micros),
                    team.budget_window.as_str(),
                ],
            )?;
            Ok(team)
        })
        .await
    }

    pub async fn teams(&self) -> Result<Vec<Team>> {
        self.read(move |_s, conn| -> Result<Vec<Team>> {
            conn.query_all(
                &format!("SELECT {TEAM_COLUMNS} FROM teams ORDER BY name ASC"),
                crate::db_params![],
                row_to_team_db,
            )
        })
        .await
    }

    pub async fn team(&self, id: Uuid) -> Result<Option<Team>> {
        self.read(move |_s, conn| -> Result<Option<Team>> {
            conn.query_optional(
                &format!("SELECT {TEAM_COLUMNS} FROM teams WHERE id = ?1"),
                crate::db_params![id.to_string()],
                row_to_team_db,
            )
        })
        .await
    }

    pub async fn team_by_name(&self, name: &str) -> Result<Option<Team>> {
        let name_owned = name.to_string();
        self.read(move |_s, conn| -> Result<Option<Team>> {
            conn.query_optional(
                &format!("SELECT {TEAM_COLUMNS} FROM teams WHERE name = ?1"),
                crate::db_params![normalize_name(&name_owned)],
                row_to_team_db,
            )
        })
        .await
    }

    pub async fn update_team(&self, id: Uuid, patch: &TeamPatch) -> Result<Option<Team>> {
        let Some(mut team) = self.team(id).await? else {
            return Ok(None);
        };
        if let Some(name) = &patch.name {
            let name = check_name(name)?;
            if let Some(existing) = self.team_by_name(&name).await? {
                if existing.id != id {
                    return Err(Error::BadRequest("that team name is already taken".into()));
                }
            }
        }
        let patch_owned = patch.clone();
        self.write(move |s| -> Result<Option<Team>> {
            let patch = &patch_owned;

            patch.apply(&mut team);
            let allowed = match &team.allowed_models {
                Some(models) => Some(serde_json::to_string(models)?),
                None => None,
            };
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE teams SET name = ?2, budget_tokens = ?3, budget_micros = ?4, \
                 budget_window = ?5, allowed_models = ?6 WHERE id = ?1",
                crate::db_params![
                    id.to_string(),
                    team.name.as_str(),
                    sql_u64(team.budget_tokens),
                    sql_u64(team.budget_micros),
                    team.budget_window.as_str(),
                    allowed,
                ],
            )?;
            Ok(Some(team))
        })
        .await
    }

    pub async fn delete_team(&self, id: Uuid) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let team = id.to_string();
            let n = tx.execute(
                "DELETE FROM teams WHERE id = ?1",
                crate::db_params![team.as_str()],
            )?;
            if n == 0 {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM team_members WHERE team_id = ?1",
                crate::db_params![team.as_str()],
            )?;
            tx.execute(
                "UPDATE api_keys SET team_id = NULL WHERE team_id = ?1",
                crate::db_params![team.as_str()],
            )?;
            tx.execute(
                "UPDATE connections SET team_id = NULL WHERE team_id = ?1",
                crate::db_params![team.as_str()],
            )?;
            tx.commit()?;
            s.bump_config();
            s.clear_credential_cache();
            Ok(true)
        })
        .await
    }

    pub async fn team_members(&self, team_id: Uuid) -> Result<Vec<TeamMember>> {
        self.read(move |_s, conn| -> Result<Vec<TeamMember>> {
            conn.query_all(
                "SELECT team_id, user_id, role, created_at FROM team_members \
                 WHERE team_id = ?1 ORDER BY created_at ASC, user_id ASC",
                crate::db_params![team_id.to_string()],
                row_to_member_db,
            )
        })
        .await
    }

    pub async fn team_member_counts(&self) -> Result<std::collections::HashMap<Uuid, usize>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, usize>> {
                let rows = conn.query_all(
                    "SELECT team_id, count(*) FROM team_members GROUP BY team_id",
                    crate::db_params![],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, count) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, usize::try_from(count).unwrap_or(0));
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn add_team_member(
        &self,
        team_id: Uuid,
        user_id: Uuid,
        role: TeamRole,
    ) -> Result<TeamMember> {
        self.write_async(move |s| async move {
            if s.team(team_id).await?.is_none() {
                return Err(Error::NotFound(format!("team {team_id}")));
            }
            if s.user(user_id).await?.is_none() {
                return Err(Error::NotFound(format!("user {user_id}")));
            }
            {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "INSERT INTO team_members (team_id, user_id, role, created_at) \
                     VALUES (?1, ?2, ?3, ?4) \
                     ON CONFLICT(team_id, user_id) DO UPDATE SET role = excluded.role",
                    crate::db_params![
                        team_id.to_string(),
                        user_id.to_string(),
                        role.as_str(),
                        now()
                    ],
                )?;
            }
            s.team_member(team_id, user_id)
                .await?
                .ok_or_else(|| Error::Store("membership vanished after insert".into()))
        })
        .await
    }

    pub async fn team_member(&self, team_id: Uuid, user_id: Uuid) -> Result<Option<TeamMember>> {
        self.write(move |s| -> Result<Option<TeamMember>> {
            let mut conn = s.read_conn()?;
            conn.query_optional(
                "SELECT team_id, user_id, role, created_at FROM team_members \
                 WHERE team_id = ?1 AND user_id = ?2",
                crate::db_params![team_id.to_string(), user_id.to_string()],
                row_to_member_db,
            )
        })
        .await
    }

    pub async fn remove_team_member(&self, team_id: Uuid, user_id: Uuid) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                crate::db_params![team_id.to_string(), user_id.to_string()],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn team_member_role(&self, team_id: Uuid, user_id: Uuid) -> Result<Option<TeamRole>> {
        self.read(move |_s, conn| -> Result<Option<TeamRole>> {
            conn.query_optional(
                "SELECT role FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                crate::db_params![team_id.to_string(), user_id.to_string()],
                |r| Ok(TeamRole::from_stored(&r.get::<String>(0)?)),
            )
        })
        .await
    }

    pub async fn teams_for_user(&self, user_id: Uuid) -> Result<Vec<Team>> {
        self.read(move |_s, conn| -> Result<Vec<Team>> {
            conn.query_all(
                &format!(
                    "SELECT {TEAM_COLUMNS_T} FROM teams t JOIN team_members m ON m.team_id = t.id \
                     WHERE m.user_id = ?1 ORDER BY t.name ASC"
                ),
                crate::db_params![user_id.to_string()],
                row_to_team_db,
            )
        })
        .await
    }

    pub async fn team_spend(&self, team_id: Uuid, since: Option<i64>) -> Result<TeamSpend> {
        self.read(move |_s, conn| -> Result<TeamSpend> {
            conn.query_row(
                "SELECT count(*), \
                    CAST(COALESCE(SUM(input_tokens + output_tokens), 0) AS BIGINT), \
                    CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) \
                 FROM usage WHERE team_id = ?1 \
                 AND ts >= coalesce(?2, -9223372036854775808)",
                crate::db_params![team_id.to_string(), since],
                |r| {
                    Ok(TeamSpend {
                        requests: r.get(0)?,
                        tokens: r.get(1)?,
                        cost_micros: r.get(2)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn team_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, TeamSpend>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, TeamSpend>> {
                let rows = conn.query_all(
                    "SELECT team_id, count(*), \
                        CAST(COALESCE(SUM(input_tokens + output_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) \
                     FROM usage WHERE team_id IS NOT NULL \
                     AND ts >= coalesce(?1, -9223372036854775808) GROUP BY team_id",
                    crate::db_params![since],
                    |r| {
                        Ok((
                            r.get::<String>(0)?,
                            TeamSpend {
                                requests: r.get(1)?,
                                tokens: r.get(2)?,
                                cost_micros: r.get(3)?,
                            },
                        ))
                    },
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, spend) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, spend);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn usage_team(&self, request_id: Uuid) -> Result<Option<Uuid>> {
        self.write(move |s| -> Result<Option<Uuid>> {
            let mut conn = s.read_conn()?;
            let raw: Option<Option<String>> = conn.query_optional(
                "SELECT team_id FROM usage WHERE request_id = ?1 LIMIT 1",
                crate::db_params![request_id.to_string()],
                |r| r.get(0),
            )?;
            Ok(raw.flatten().and_then(|id| Uuid::parse_str(&id).ok()))
        })
        .await
    }
}

impl Store {
    pub async fn key_team_row(&self, key_id: Uuid) -> Result<Option<Team>> {
        self.read(move |_s, conn| -> Result<Option<Team>> {
            conn.query_optional(
                "SELECT t.id, t.name, t.created_at, t.budget_tokens, t.budget_micros, \
                        t.budget_window, t.allowed_models \
                 FROM teams t JOIN api_keys k ON k.team_id = t.id WHERE k.id = ?1",
                db_params![key_id.to_string()],
                |r| {
                    Ok(Team {
                        id: uuid_col(r.get(0)?)?,
                        name: r.get(1)?,
                        created_at: r.get(2)?,
                        budget_tokens: r.get(3)?,
                        budget_micros: r.get(4)?,
                        budget_window: BudgetWindow::from_stored(&r.get::<String>(5)?),
                        allowed_models: crate::teams::decode_allowlist_db(r.get(6)?)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn budget_utilisation(&self) -> Result<Vec<BudgetUtilisation>> {
        let teams = self.teams().await?;
        let keys = self.list_api_keys().await?;
        let now = now();

        let mut windows: Vec<(BudgetWindow, Option<i64>)> = Vec::new();
        let mut note = |window: BudgetWindow| {
            let since = window_start(window, now);
            if !windows.iter().any(|(w, s)| *w == window && *s == since) {
                windows.push((window, since));
            }
        };
        for team in &teams {
            if team.budget_tokens > 0 || team.budget_micros > 0 {
                note(team.budget_window);
            }
        }
        for key in &keys {
            if key.is_live(now) && (key.budget_tokens > 0 || key.budget_micros > 0) {
                note(key.budget_window);
            }
        }

        let mut key_tokens: std::collections::HashMap<(Option<i64>, Uuid), u64> =
            std::collections::HashMap::new();
        let mut key_costs: std::collections::HashMap<(Option<i64>, Uuid), u64> =
            std::collections::HashMap::new();
        let mut team_spend: std::collections::HashMap<
            (Option<i64>, Uuid),
            crate::teams::TeamSpend,
        > = std::collections::HashMap::new();
        for (_, since) in &windows {
            for (id, tokens) in self.api_key_spend_all(*since).await? {
                key_tokens.insert((*since, id), tokens);
            }
            for (id, cost) in self.api_key_cost_spend_all(*since).await? {
                key_costs.insert((*since, id), cost);
            }
            for (id, spend) in self.team_spend_all(*since).await? {
                team_spend.insert((*since, id), spend);
            }
        }

        let mut out = Vec::new();
        for team in teams {
            if team.budget_tokens == 0 && team.budget_micros == 0 {
                continue;
            }
            let start = window_start(team.budget_window, now);
            let spend = team_spend
                .get(&(start, team.id))
                .copied()
                .unwrap_or_default();
            out.push(BudgetUtilisation {
                scope: BudgetScope::Team,
                id: team.id,
                team_id: None,
                name: team.name,
                window: team.budget_window,
                window_start: start,
                resets_at: start.and_then(|s| window_reset(team.budget_window, s)),
                tokens_used: spend.tokens,
                tokens_limit: team.budget_tokens,
                cost_micros_used: spend.cost_micros,
                cost_micros_limit: team.budget_micros,
            });
        }
        for key in keys {
            if !key.is_live(now) || (key.budget_tokens == 0 && key.budget_micros == 0) {
                continue;
            }
            let start = window_start(key.budget_window, now);
            out.push(BudgetUtilisation {
                scope: BudgetScope::Key,
                id: key.id,
                team_id: key.team_id,
                name: key.name.clone().unwrap_or_else(|| key.id.to_string()),
                window: key.budget_window,
                window_start: start,
                resets_at: start.and_then(|s| window_reset(key.budget_window, s)),
                tokens_used: key_tokens.get(&(start, key.id)).copied().unwrap_or(0),
                tokens_limit: key.budget_tokens,
                cost_micros_used: key_costs.get(&(start, key.id)).copied().unwrap_or(0),
                cost_micros_limit: key.budget_micros,
            });
        }
        out.sort_by(|a, b| {
            b.ratio()
                .partial_cmp(&a.ratio())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }
}
