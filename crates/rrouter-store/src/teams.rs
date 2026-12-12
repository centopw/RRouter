use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::migrations;
use crate::store::{sql_u64, BudgetWindow, RowExt, Store};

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

pub(crate) fn decode_allowlist(
    raw: Option<String>,
    column: usize,
) -> rusqlite::Result<Option<Vec<String>>> {
    match raw {
        Some(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                column,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        }),
        None => Ok(None),
    }
}

fn row_to_team(r: &Row<'_>) -> rusqlite::Result<Team> {
    Ok(Team {
        id: uuid_col(r.get(0)?)?,
        name: r.get(1)?,
        created_at: r.get(2)?,
        budget_tokens: r.get_u64(3)?,
        budget_micros: r.get_u64(4)?,
        budget_window: BudgetWindow::from_stored(&r.get::<_, String>(5)?),
        allowed_models: decode_allowlist(r.get(6)?, 6)?,
    })
}

fn row_to_member(r: &Row<'_>) -> rusqlite::Result<TeamMember> {
    Ok(TeamMember {
        team_id: uuid_col(r.get(0)?)?,
        user_id: uuid_col(r.get(1)?)?,
        role: TeamRole::from_stored(&r.get::<_, String>(2)?),
        created_at: r.get(3)?,
    })
}

fn uuid_col(s: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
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
        crate::store::db(self, move |s| -> Result<Team> {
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
            s.conn()
                .execute(
                    "INSERT INTO teams (id, name, created_at, budget_tokens, budget_micros, \
                 budget_window) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        team.id.to_string(),
                        team.name,
                        team.created_at,
                        sql_u64(team.budget_tokens),
                        sql_u64(team.budget_micros),
                        team.budget_window.as_str(),
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(team)
        })
        .await
    }

    pub async fn teams(&self) -> Result<Vec<Team>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<Team>> {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {TEAM_COLUMNS} FROM teams ORDER BY name ASC"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map([], row_to_team)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn team(&self, id: Uuid) -> Result<Option<Team>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Option<Team>> {
            conn.query_row(
                &format!("SELECT {TEAM_COLUMNS} FROM teams WHERE id = ?1"),
                params![id.to_string()],
                row_to_team,
            )
            .optional()
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn team_by_name(&self, name: &str) -> Result<Option<Team>> {
        let name_owned = name.to_string();
        crate::store::db_read(self, move |_s, conn| -> Result<Option<Team>> {
            let name = name_owned.as_str();

            conn.query_row(
                &format!("SELECT {TEAM_COLUMNS} FROM teams WHERE name = ?1"),
                params![normalize_name(name)],
                row_to_team,
            )
            .optional()
            .map_err(migrations::db_err)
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
        crate::store::db(self, move |s| -> Result<Option<Team>> {
            let patch = &patch_owned;

            patch.apply(&mut team);
            s.conn()
                .execute(
                    "UPDATE teams SET name = ?2, budget_tokens = ?3, budget_micros = ?4, \
                 budget_window = ?5, allowed_models = ?6 WHERE id = ?1",
                    params![
                        id.to_string(),
                        team.name,
                        sql_u64(team.budget_tokens),
                        sql_u64(team.budget_micros),
                        team.budget_window.as_str(),
                        match &team.allowed_models {
                            Some(models) => Some(serde_json::to_string(models)?),
                            None => None,
                        },
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(Some(team))
        })
        .await
    }

    pub async fn delete_team(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let team = id.to_string();
            let n = tx
                .execute("DELETE FROM teams WHERE id = ?1", params![team])
                .map_err(migrations::db_err)?;
            if n == 0 {
                return Ok(false);
            }
            tx.execute("DELETE FROM team_members WHERE team_id = ?1", params![team])
                .map_err(migrations::db_err)?;
            tx.execute(
                "UPDATE api_keys SET team_id = NULL WHERE team_id = ?1",
                params![team],
            )
            .map_err(migrations::db_err)?;
            tx.execute(
                "UPDATE connections SET team_id = NULL WHERE team_id = ?1",
                params![team],
            )
            .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
            s.bump_config();
            s.clear_credential_cache();
            Ok(true)
        })
        .await
    }

    pub async fn team_members(&self, team_id: Uuid) -> Result<Vec<TeamMember>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<TeamMember>> {
            let mut stmt = conn
                .prepare(
                    "SELECT team_id, user_id, role, created_at FROM team_members \
                 WHERE team_id = ?1 ORDER BY created_at ASC, user_id ASC",
                )
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params![team_id.to_string()], row_to_member)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn team_member_counts(&self) -> Result<std::collections::HashMap<Uuid, usize>> {
        crate::store::db_read(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, usize>> {
                let mut stmt = conn
                    .prepare("SELECT team_id, count(*) FROM team_members GROUP BY team_id")
                    .map_err(migrations::db_err)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(migrations::db_err)?;
                let mut out = std::collections::HashMap::new();
                for row in rows {
                    let (raw, count) = row.map_err(migrations::db_err)?;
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
        crate::store::db_async(self, move |s| async move {
            if s.team(team_id).await?.is_none() {
                return Err(Error::NotFound(format!("team {team_id}")));
            }
            if s.user(user_id).await?.is_none() {
                return Err(Error::NotFound(format!("user {user_id}")));
            }
            s.conn()
                .execute(
                    "INSERT INTO team_members (team_id, user_id, role, created_at) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(team_id, user_id) DO UPDATE SET role = excluded.role",
                    params![
                        team_id.to_string(),
                        user_id.to_string(),
                        role.as_str(),
                        now()
                    ],
                )
                .map_err(migrations::db_err)?;
            s.team_member(team_id, user_id)
                .await?
                .ok_or_else(|| Error::Store("membership vanished after insert".into()))
        })
        .await
    }

    pub async fn team_member(&self, team_id: Uuid, user_id: Uuid) -> Result<Option<TeamMember>> {
        crate::store::db(self, move |s| -> Result<Option<TeamMember>> {
            s.conn()
                .query_row(
                    "SELECT team_id, user_id, role, created_at FROM team_members \
                 WHERE team_id = ?1 AND user_id = ?2",
                    params![team_id.to_string(), user_id.to_string()],
                    row_to_member,
                )
                .optional()
                .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn remove_team_member(&self, team_id: Uuid, user_id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let n = s
                .conn()
                .execute(
                    "DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                    params![team_id.to_string(), user_id.to_string()],
                )
                .map_err(migrations::db_err)?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn team_member_role(&self, team_id: Uuid, user_id: Uuid) -> Result<Option<TeamRole>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Option<TeamRole>> {
            conn.query_row(
                "SELECT role FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                params![team_id.to_string(), user_id.to_string()],
                |r| Ok(TeamRole::from_stored(&r.get::<_, String>(0)?)),
            )
            .optional()
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn teams_for_user(&self, user_id: Uuid) -> Result<Vec<Team>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<Team>> {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {TEAM_COLUMNS_T} FROM teams t JOIN team_members m ON m.team_id = t.id \
                 WHERE m.user_id = ?1 ORDER BY t.name ASC"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params![user_id.to_string()], row_to_team)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn team_spend(&self, team_id: Uuid, since: Option<i64>) -> Result<TeamSpend> {
        crate::store::db_read(self, move |_s, conn| -> Result<TeamSpend> {
            conn.query_row(
                "SELECT count(*), COALESCE(SUM(input_tokens + output_tokens), 0), \
                    COALESCE(SUM(cost_micros), 0) \
                 FROM usage WHERE team_id = ?1 \
                 AND ts >= coalesce(?2, -9223372036854775808)",
                params![team_id.to_string(), since],
                |r| {
                    Ok(TeamSpend {
                        requests: r.get_u64(0)?,
                        tokens: r.get_u64(1)?,
                        cost_micros: r.get_u64(2)?,
                    })
                },
            )
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn team_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, TeamSpend>> {
        crate::store::db_read(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, TeamSpend>> {
                let mut stmt = conn
                    .prepare(
                        "SELECT team_id, count(*), COALESCE(SUM(input_tokens + output_tokens), 0), \
                            COALESCE(SUM(cost_micros), 0) \
                     FROM usage WHERE team_id IS NOT NULL \
                     AND ts >= coalesce(?1, -9223372036854775808) GROUP BY team_id",
                    )
                    .map_err(migrations::db_err)?;
                let rows = stmt
                    .query_map(params![since], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            TeamSpend {
                                requests: r.get_u64(1)?,
                                tokens: r.get_u64(2)?,
                                cost_micros: r.get_u64(3)?,
                            },
                        ))
                    })
                    .map_err(migrations::db_err)?;
                let mut out = std::collections::HashMap::new();
                for row in rows {
                    let (raw, spend) = row.map_err(migrations::db_err)?;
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
        crate::store::db(self, move |s| -> Result<Option<Uuid>> {
            let raw: Option<Option<String>> = s
                .conn()
                .query_row(
                    "SELECT team_id FROM usage WHERE request_id = ?1 LIMIT 1",
                    params![request_id.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(migrations::db_err)?;
            Ok(raw.flatten().and_then(|id| Uuid::parse_str(&id).ok()))
        })
        .await
    }
}
