use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::db_params;
use crate::store::{
    hash_api_key, mint_bearer_token, now, ApiKey, BudgetWindow, KeyKind, KeyScope, Store,
};

impl Store {
    pub async fn set_connection_owner(
        &self,
        id: Uuid,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<()> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        self.write(move |s| -> Result<()> {
            let n = s.db_conn()?.execute(
                "UPDATE connections SET team_id = ?2, owner_user_id = ?3, updated_at = ?4 \
                 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    team_id.map(|t| t.to_string()),
                    owner_user_id.map(|u| u.to_string()),
                    now()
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

    pub async fn create_api_key(&self, name: Option<&str>) -> Result<(String, ApiKey)> {
        self.create_api_key_in_team(name, None).await
    }

    pub async fn create_api_key_in_team(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
    ) -> Result<(String, ApiKey)> {
        self.create_api_key_for(name, team_id, None).await
    }

    pub async fn create_api_key_for(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<(String, ApiKey)> {
        self.create_api_key_with_group(name, team_id, owner_user_id, None)
            .await
    }

    pub async fn create_api_key_with_group(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
        default_group: Option<&str>,
    ) -> Result<(String, ApiKey)> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        if let Some(user) = owner_user_id {
            if self.user(user).await?.is_none() {
                return Err(Error::NotFound(format!("user {user}")));
            }
        }
        let name_owned = name.map(str::to_owned);
        let default_group_owned = default_group.map(str::to_owned);
        self.write(move |s| -> Result<(String, ApiKey)> {
            let name = name_owned.as_deref();
            let default_group = default_group_owned.as_deref();

            let default_group = default_group
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let plaintext = mint_bearer_token();
            let key_hash = hash_api_key(&plaintext);
            let id = Uuid::new_v4();
            let created_at = now();
            s.db_conn()?.execute(
                "INSERT INTO api_keys \
                 (id, key_hash, name, is_active, created_at, team_id, owner_user_id, default_group) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
                db_params![
                    id.to_string(),
                    key_hash.as_str(),
                    name,
                    created_at,
                    team_id.map(|t| t.to_string()),
                    owner_user_id.map(|u| u.to_string()),
                    default_group.as_deref(),
                ],
            )?;
            Ok((
                plaintext,
                ApiKey {
                    id,
                    key_hash,
                    name: name.map(str::to_owned),
                    is_active: true,
                    scope: KeyScope::Inference,
                    created_at,
                    rpm: 0,
                    tpm: 0,
                    budget_tokens: 0,
                    budget_micros: 0,
                    allowed_models: None,
                    expires_at: None,
                    budget_window: BudgetWindow::Total,
                    guardrails: None,
                    team_id,
                    owner_user_id,
                    kind: KeyKind::User,
                    last_used_at: 0,
                    default_group,
                },
            ))
        })
        .await
    }

    pub async fn set_api_key_team(&self, id: Uuid, team_id: Option<Uuid>) -> Result<bool> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        self.write(move |s| -> Result<bool> {
            let n = s.db_conn()?.execute(
                "UPDATE api_keys SET team_id = ?2 WHERE id = ?1",
                db_params![id.to_string(), team_id.map(|t| t.to_string())],
            )?;
            Ok(n > 0)
        })
        .await
    }
}
