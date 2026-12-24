use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::{BudgetWindow, Team, TeamPatch, TeamRole};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::routes::{admin_error, body_json, ok_json, refuse_create_fields, refuse_patch_fields};
use crate::state::AppState;

fn team_json(team: &Team, members: usize, spend: rrouter_store::TeamSpend) -> Value {
    json!({
        "id": team.id.to_string(),
        "name": team.name,
        "created_at": team.created_at,
        "budget_tokens": team.budget_tokens,
        "budget_micros": team.budget_micros,
        "budget_window": team.budget_window.as_str(),
        "allowed_models": team.allowed_models,
        "members": members,
        "spend": {
            "requests": spend.requests,
            "tokens": spend.tokens,
            "cost_micros": spend.cost_micros,
        },
    })
}

async fn view(state: &AppState, team: &Team) -> Result<Value, Error> {
    let members = state.store.team_members(team.id).await?;
    let since = rrouter_store::window_start(team.budget_window, crate::now_unix());
    let spend = state.store.team_spend(team.id, since).await?;
    Ok(team_json(team, members.len(), spend))
}

async fn reader_team_rows(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<Vec<Team>>, Box<Response>> {
    let Some(user) = state.auth.current_user(&state.store, headers).await else {
        return Ok(None);
    };
    if user.is_admin() {
        return Ok(None);
    }
    let teams = state
        .store
        .teams_for_user(user.id)
        .await
        .map_err(|e| Box::new(admin_error(&e)))?;
    Ok(Some(teams))
}

pub(crate) async fn reader_teams(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<Vec<Uuid>>, Box<Response>> {
    let Some(teams) = reader_team_rows(state, headers).await? else {
        return Ok(None);
    };
    Ok(Some(teams.into_iter().map(|team| team.id).collect()))
}

pub(crate) async fn scoped_teams(
    state: &AppState,
    headers: &HeaderMap,
    requested: Option<Uuid>,
) -> Result<Option<Vec<Uuid>>, Box<Response>> {
    let scope = reader_teams(state, headers).await?;
    match (scope, requested) {
        (None, None) => Ok(None),
        (None, Some(team)) => Ok(Some(vec![team])),
        (Some(mine), None) => Ok(Some(mine)),
        (Some(mine), Some(team)) => {
            if mine.contains(&team) {
                Ok(Some(vec![team]))
            } else {
                Err(Box::new(admin_error(&Error::Forbidden {
                    code: "team_forbidden",
                    message: "this account is not a member of that team".into(),
                })))
            }
        }
    }
}

pub(crate) fn connection_in_scope(
    conn: &rrouter_store::Connection,
    scope: &Option<Vec<Uuid>>,
) -> bool {
    match scope {
        None => true,
        Some(teams) => conn.team_id.is_some_and(|team| teams.contains(&team)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TeamAuthority {
    Admin,
    TeamAdmin,
}

pub(crate) struct TeamCaller {
    pub authority: TeamAuthority,
    pub user: Option<Uuid>,
}

impl TeamCaller {
    pub fn may_manage(&self, member: Uuid) -> bool {
        match self.authority {
            TeamAuthority::Admin => true,
            TeamAuthority::TeamAdmin => self.user != Some(member),
        }
    }

    pub fn cannot_manage_self(&self) -> Error {
        Error::Forbidden {
            code: "cannot_manage_self",
            message: "a team admin cannot change their own membership; ask a gateway admin".into(),
        }
    }
}

pub(crate) async fn team_authority(
    state: &AppState,
    headers: &HeaderMap,
    team_id: Uuid,
) -> Result<TeamCaller, Box<Response>> {
    let Some(user) = state.auth.current_user(&state.store, headers).await else {
        return Ok(TeamCaller {
            authority: TeamAuthority::Admin,
            user: None,
        });
    };
    if user.is_admin() {
        return Ok(TeamCaller {
            authority: TeamAuthority::Admin,
            user: Some(user.id),
        });
    }
    match state.store.team_member_role(team_id, user.id).await {
        Ok(Some(TeamRole::TeamAdmin)) => Ok(TeamCaller {
            authority: TeamAuthority::TeamAdmin,
            user: Some(user.id),
        }),
        Ok(_) => Err(Box::new(admin_error(&Error::Forbidden {
            code: "role_required",
            message: "this account cannot manage that team".into(),
        }))),
        Err(e) => Err(Box::new(admin_error(&e))),
    }
}

pub(super) async fn keys(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(team_id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    if let Err(response) = team_authority(&state, &headers, team_id).await {
        return *response;
    }
    match super::keys::rows_for_team(&state, team_id).await {
        Ok(rows) => ok_json(json!({ "data": rows })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn list(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let teams = match reader_team_rows(&state, &headers).await {
        Ok(Some(teams)) => teams,
        Ok(None) => match state.store.teams().await {
            Ok(teams) => teams,
            Err(e) => return admin_error(&e),
        },
        Err(response) => return *response,
    };
    if teams.is_empty() {
        return ok_json(json!({ "data": [] }));
    }
    let member_counts = match state.store.team_member_counts().await {
        Ok(counts) => counts,
        Err(e) => return admin_error(&e),
    };
    let now = crate::now_unix();
    let mut windows: Vec<(BudgetWindow, Option<i64>)> = Vec::new();
    for team in &teams {
        let since = rrouter_store::window_start(team.budget_window, now);
        if !windows
            .iter()
            .any(|(w, s)| *w == team.budget_window && *s == since)
        {
            windows.push((team.budget_window, since));
        }
    }
    let mut team_spend: HashMap<(Option<i64>, Uuid), rrouter_store::TeamSpend> = HashMap::new();
    for (_, since) in &windows {
        let spend_by_team = match state.store.team_spend_all(*since).await {
            Ok(map) => map,
            Err(e) => return admin_error(&e),
        };
        for (id, spend) in spend_by_team {
            team_spend.insert((*since, id), spend);
        }
    }
    let mut data = Vec::with_capacity(teams.len());
    for team in &teams {
        let members = member_counts.get(&team.id).copied().unwrap_or(0);
        let since = rrouter_store::window_start(team.budget_window, now);
        let spend = team_spend
            .get(&(since, team.id))
            .copied()
            .unwrap_or_default();
        data.push(team_json(team, members, spend));
    }
    ok_json(json!({ "data": data }))
}

const TEAM_FIELDS: &[&str] = &[
    "name",
    "budget_tokens",
    "budget_micros",
    "budget_window",
    "allowed_models",
];

const TEAM_READ_ONLY_FIELDS: &[&str] = &["id", "created_at", "members", "spend"];

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_create_fields(&value, &[TEAM_FIELDS], TEAM_FIELDS, "team") {
        return admin_error(&e);
    }
    let Some(name) = value.get("name").and_then(Value::as_str) else {
        return admin_error(&Error::BadRequest("a team name is required".into()));
    };
    let mut budget_tokens = 0;
    let mut budget_micros = 0;
    let mut window = BudgetWindow::Total;
    if let Err(e) = merge_budget(&value, &mut budget_tokens, &mut budget_micros, &mut window) {
        return admin_error(&e);
    }
    let allowlist = match parse_allowlist(&value) {
        Ok(allowlist) => allowlist,
        Err(e) => return admin_error(&e),
    };
    match state
        .store
        .create_team(name, budget_tokens, budget_micros, window)
        .await
    {
        Ok(mut team) => {
            if let Some(allowed) = allowlist {
                let patch = TeamPatch {
                    allowed_models: Some(allowed),
                    ..TeamPatch::default()
                };
                match state.store.update_team(team.id, &patch).await {
                    Ok(Some(updated)) => team = updated,
                    Ok(None) => {}
                    Err(e) => return admin_error(&e),
                }
            }
            state.auth.access_changed();
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "team_created",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!(
                    "team {} · name {} · allowed_models {}",
                    team.id,
                    team.name,
                    team.allowed_models.as_ref().map_or(0, Vec::len)
                ),
            )
            .await;
            match view(&state, &team).await {
                Ok(row) => {
                    (StatusCode::CREATED, axum::Json(json!({ "data": row }))).into_response()
                }
                Err(e) => admin_error(&e),
            }
        }
        Err(e) => admin_error(&e),
    }
}

fn merge_budget(
    value: &Value,
    tokens: &mut u64,
    micros: &mut u64,
    window: &mut BudgetWindow,
) -> Result<(), Error> {
    for (field, slot) in [
        ("budget_tokens", &mut *tokens),
        ("budget_micros", &mut *micros),
    ] {
        let Some(raw) = value.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(number) = raw.as_u64() else {
            return Err(Error::BadRequest(format!(
                "{field} must be a non-negative integer"
            )));
        };
        *slot = number;
    }
    if let Some(raw) = value.get("budget_window").filter(|v| !v.is_null()) {
        let Some(parsed) = raw.as_str().and_then(BudgetWindow::parse) else {
            return Err(Error::BadRequest(
                "budget_window must be total, daily, weekly or monthly".into(),
            ));
        };
        *window = parsed;
    }
    Ok(())
}

fn parse_allowlist(value: &Value) -> Result<Option<Option<Vec<String>>>, Error> {
    Ok(match value.get("allowed_models") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Array(items)) => {
            let mut models = Vec::with_capacity(items.len());
            for item in items {
                let Some(model) = item.as_str() else {
                    return Err(Error::BadRequest(
                        "allowed_models must be an array of model refs".into(),
                    ));
                };
                let model = model.trim();
                if model.is_empty() {
                    return Err(Error::BadRequest(
                        "allowed_models entries must not be empty".into(),
                    ));
                }
                if !models.iter().any(|seen: &String| seen == model) {
                    models.push(model.to_string());
                }
            }
            Some(Some(models))
        }
        Some(_) => {
            return Err(Error::BadRequest(
                "allowed_models must be an array of model refs or null".into(),
            ))
        }
    })
}

pub(super) async fn get(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    let allowed = match scoped_teams(&state, &headers, Some(id)).await {
        Ok(scope) => scope.as_deref().is_none_or(|ids| ids.contains(&id)),
        Err(response) => return *response,
    };
    if !allowed {
        return admin_error(&Error::NotFound(format!("team {id}")));
    }
    let team = match state.store.team(id).await {
        Ok(Some(team)) => team,
        Ok(None) => return admin_error(&Error::NotFound(format!("team {id}"))),
        Err(e) => return admin_error(&e),
    };
    let members = match members_json(&state, id).await {
        Ok(members) => members,
        Err(e) => return admin_error(&e),
    };
    match view(&state, &team).await {
        Ok(row) => {
            let mut row = row;
            row["members_list"] = Value::Array(members);
            ok_json(json!({ "data": row }))
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_patch_fields(
        &value,
        &[TEAM_FIELDS, TEAM_READ_ONLY_FIELDS],
        TEAM_FIELDS,
        "team",
    ) {
        return admin_error(&e);
    }
    let Some(team) = (match state.store.team(id).await {
        Ok(team) => team,
        Err(e) => return admin_error(&e),
    }) else {
        return admin_error(&Error::NotFound(format!("team {id}")));
    };
    let mut tokens = team.budget_tokens;
    let mut micros = team.budget_micros;
    let mut window = team.budget_window;
    if let Err(e) = merge_budget(&value, &mut tokens, &mut micros, &mut window) {
        return admin_error(&e);
    }
    let allowlist = match parse_allowlist(&value) {
        Ok(allowlist) => allowlist,
        Err(e) => return admin_error(&e),
    };
    let patch = TeamPatch {
        name: value
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string),
        budget_tokens: Some(tokens),
        budget_micros: Some(micros),
        budget_window: Some(window),
        allowed_models: allowlist,
    };
    match state.store.update_team(id, &patch).await {
        Ok(Some(team)) => {
            state.auth.access_changed();
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "team_updated",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!(
                    "team {} · name {} · budget_tokens {} · budget_micros {} · window {}",
                    team.id,
                    team.name,
                    team.budget_tokens,
                    team.budget_micros,
                    team.budget_window.as_str()
                ),
            )
            .await;
            match view(&state, &team).await {
                Ok(row) => ok_json(json!({ "data": row })),
                Err(e) => admin_error(&e),
            }
        }
        Ok(None) => admin_error(&Error::NotFound(format!("team {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    match state.store.delete_team(id).await {
        Ok(true) => {
            state.auth.access_changed();
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "team_deleted",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("team {id}"),
            )
            .await;
            ok_json(json!({ "deleted": true, "id": id.to_string() }))
        }
        Ok(false) => admin_error(&Error::NotFound(format!("team {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn members(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    let allowed = match scoped_teams(&state, &headers, Some(id)).await {
        Ok(scope) => scope.as_deref().is_none_or(|ids| ids.contains(&id)),
        Err(response) => return *response,
    };
    if !allowed {
        return admin_error(&Error::NotFound(format!("team {id}")));
    }
    match state.store.team(id).await {
        Ok(Some(_)) => {}
        Ok(None) => return admin_error(&Error::NotFound(format!("team {id}"))),
        Err(e) => return admin_error(&e),
    }
    match members_json(&state, id).await {
        Ok(members) => ok_json(json!({ "data": members })),
        Err(e) => admin_error(&e),
    }
}

async fn members_json(state: &AppState, team_id: Uuid) -> Result<Vec<Value>, Error> {
    let members = state.store.team_members(team_id).await?;
    let users = state.store.users().await?;
    Ok(members
        .iter()
        .map(|member| {
            let user = users.iter().find(|user| user.id == member.user_id);
            json!({
                "team_id": member.team_id.to_string(),
                "user_id": member.user_id.to_string(),
                "email": user.map(|u| u.email.clone()),
                "name": user.map(|u| u.name.clone()),
                "role": member.role.as_str(),
                "created_at": member.created_at,
            })
        })
        .collect())
}

pub(super) async fn add_member(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(team_id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::NotFound("team".into()));
    };
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let Some(role) = value
        .get("role")
        .and_then(Value::as_str)
        .and_then(TeamRole::parse)
    else {
        return admin_error(&Error::BadRequest(
            "role must be team_admin, member or viewer".into(),
        ));
    };
    let user_id = match value.get("user_id").and_then(Value::as_str) {
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("user_id must be a uuid".into())),
        },
        None => match value.get("email").and_then(Value::as_str) {
            Some(email) => match state.store.user_by_email(email).await {
                Ok(Some(user)) => Some(user.id),
                Ok(None) => return admin_error(&Error::NotFound(format!("user {email}"))),
                Err(e) => return admin_error(&e),
            },
            None => return admin_error(&Error::BadRequest("user_id or email is required".into())),
        },
    };
    let Some(user_id) = user_id else {
        return admin_error(&Error::BadRequest("user_id or email is required".into()));
    };
    let caller = match team_authority(&state, &headers, team_id).await {
        Ok(caller) => caller,
        Err(response) => return *response,
    };
    if !caller.may_manage(user_id) {
        return admin_error(&caller.cannot_manage_self());
    }
    match state.store.add_team_member(team_id, user_id, role).await {
        Ok(member) => {
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "team_member_added",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!(
                    "team {team_id} · user {user_id} · role {}",
                    member.role.as_str()
                ),
            )
            .await;
            (
                StatusCode::CREATED,
                axum::Json(json!({
                    "data": {
                        "team_id": member.team_id.to_string(),
                        "user_id": member.user_id.to_string(),
                        "role": member.role.as_str(),
                        "created_at": member.created_at,
                    }
                })),
            )
                .into_response()
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn remove_member(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path((id, user_id)): Path<(String, String)>,
) -> Response {
    let (Ok(team_id), Ok(user_id)) = (Uuid::parse_str(&id), Uuid::parse_str(&user_id)) else {
        return admin_error(&Error::NotFound("member".into()));
    };
    let caller = match team_authority(&state, &headers, team_id).await {
        Ok(caller) => caller,
        Err(response) => return *response,
    };
    if !caller.may_manage(user_id) {
        return admin_error(&caller.cannot_manage_self());
    }
    match state.store.remove_team_member(team_id, user_id).await {
        Ok(true) => {
            let actor = super::auth::actor(&state, &headers).await;
            super::auth::audit(
                &state,
                "team_member_removed",
                Some(&actor),
                &crate::auth::client_ip(&headers, peer.0),
                &format!("team {team_id} · user {user_id}"),
            )
            .await;
            ok_json(json!({ "removed": true }))
        }
        Ok(false) => admin_error(&Error::NotFound(format!("team {team_id} member {user_id}"))),
        Err(e) => admin_error(&e),
    }
}
