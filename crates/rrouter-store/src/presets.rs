use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::backend::{DbRow, DbTx};
use crate::db_params;
use crate::layout::{normalize_group_slugs, LayoutDocument, LayoutItem};
use crate::store::Store;

pub const MAX_PRESET_NAME: usize = 80;
pub const MAX_PRESET_DESCRIPTION: usize = 500;
pub const MAX_PRESET_ACTOR: usize = 200;
pub const MAX_PRESET_VERSIONS: i64 = 20;
pub const DEFAULT_MODEL_PRESET_ID: Uuid = Uuid::from_u128(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub scope: String,
    pub owner_user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub is_default: bool,
    pub revision: i64,
    pub layout: LayoutDocument,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub legacy_names: Vec<String>,
    #[serde(default)]
    is_live: bool,
}

impl ModelPreset {
    pub fn is_live(&self) -> bool {
        self.is_live
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPresetVersion {
    pub preset_id: Uuid,
    pub revision: i64,
    pub layout: LayoutDocument,
    pub created_by: Option<String>,
    pub created_at: i64,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PresetUpdateOutcome {
    Updated(ModelPreset),
    Conflict { current_revision: i64 },
    NotFound,
}

const PRESET_COLUMNS: &str = "id, name, description, scope, owner_user_id, team_id, is_default, \
     revision, layout_json, created_by, created_at, updated_at, legacy_names";

fn uuid_col(raw: String) -> Result<Uuid> {
    Uuid::parse_str(&raw).map_err(|e| Error::Store(format!("invalid uuid {raw:?}: {e}")))
}

fn opt_uuid_col(raw: Option<String>) -> Result<Option<Uuid>> {
    raw.map(uuid_col).transpose()
}

fn row_to_preset(r: &DbRow<'_>) -> Result<ModelPreset> {
    let raw_layout: String = r.get(8)?;
    let layout = serde_json::from_str(&raw_layout)
        .map_err(|e| Error::Store(format!("decode model preset layout: {e}")))?;
    Ok(ModelPreset {
        id: uuid_col(r.get(0)?)?,
        name: r.get(1)?,
        description: r.get(2)?,
        scope: r.get(3)?,
        owner_user_id: opt_uuid_col(r.get(4)?)?,
        team_id: opt_uuid_col(r.get(5)?)?,
        is_default: r.get::<i64>(6)? != 0,
        revision: r.get(7)?,
        layout,
        created_by: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        legacy_names: serde_json::from_str(&r.get::<String>(12)?).unwrap_or_default(),
        is_live: true,
    })
}

fn row_to_version(r: &DbRow<'_>) -> Result<ModelPresetVersion> {
    let raw_layout: String = r.get(2)?;
    let layout = serde_json::from_str(&raw_layout)
        .map_err(|e| Error::Store(format!("decode model preset version layout: {e}")))?;
    Ok(ModelPresetVersion {
        preset_id: uuid_col(r.get(0)?)?,
        revision: r.get(1)?,
        layout,
        created_by: r.get(3)?,
        created_at: r.get(4)?,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn check_name(raw: &str) -> Result<String> {
    let name = crate::canonical_ref(raw);
    if name.is_empty() {
        return Err(Error::BadRequest("a preset name is required".into()));
    }
    if name.chars().count() > MAX_PRESET_NAME {
        return Err(Error::BadRequest(format!(
            "a preset name is limited to {MAX_PRESET_NAME} characters"
        )));
    }
    Ok(name.to_string())
}

fn check_description(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let description = raw.trim();
    if description.is_empty() {
        return Ok(None);
    }
    if description.chars().count() > MAX_PRESET_DESCRIPTION {
        return Err(Error::BadRequest(format!(
            "a preset description is limited to {MAX_PRESET_DESCRIPTION} characters"
        )));
    }
    Ok(Some(description.to_string()))
}

fn check_actor(raw: &str) -> Result<String> {
    let actor = raw.trim();
    if actor.is_empty() {
        return Err(Error::BadRequest("an actor is required".into()));
    }
    if actor.chars().count() > MAX_PRESET_ACTOR {
        return Err(Error::BadRequest(format!(
            "an actor is limited to {MAX_PRESET_ACTOR} characters"
        )));
    }
    Ok(actor.to_string())
}

fn encode_layout(layout: &LayoutDocument) -> Result<String> {
    layout.validate()?;
    serde_json::to_string(layout)
        .map_err(|e| Error::Store(format!("serialize model preset layout: {e}")))
}

fn next_revision(tx: &mut DbTx<'_>, preset: &ModelPreset) -> Result<i64> {
    let newest = tx
        .query_optional(
            "SELECT MAX(revision) FROM model_preset_versions WHERE preset_id = ?1",
            db_params![preset.id.to_string()],
            |r| r.get::<Option<i64>>(0),
        )?
        .flatten()
        .unwrap_or(0);
    Ok(preset.revision.max(newest) + 1)
}

fn prune_versions(tx: &mut DbTx<'_>, preset_id: &Uuid, revision: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM model_preset_versions WHERE preset_id = ?1 AND revision <= ?2",
        db_params![preset_id.to_string(), revision - MAX_PRESET_VERSIONS],
    )?;
    Ok(())
}

fn prune_layout_entries(
    layout: &mut LayoutDocument,
    items: &HashSet<(String, String)>,
    gone_providers: &HashSet<String>,
) -> bool {
    let before_items = layout.items.len();
    let before_groups = layout.groups.len();
    layout.items.retain(|item| {
        let provider = item.provider.trim();
        !items.contains(&(provider.to_string(), item.id.trim().to_string()))
    });
    if !gone_providers.is_empty() {
        let keeping: HashSet<&str> = layout
            .items
            .iter()
            .map(|item| item.provider.trim())
            .collect();
        layout.groups.retain(|group| {
            group
                .provider
                .as_deref()
                .map(str::trim)
                .is_none_or(|provider| {
                    !gone_providers.contains(provider) || keeping.contains(provider)
                })
        });
    }
    if layout.items.len() == before_items && layout.groups.len() == before_groups {
        return false;
    }
    densify_positions(&mut layout.items);
    true
}

fn densify_positions(items: &mut [LayoutItem]) {
    for want_visible in [true, false] {
        let mut order: Vec<(u32, usize)> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.visible == want_visible)
            .map(|(index, item)| (item.position, index))
            .collect();
        order.sort_by_key(|(position, _)| *position);
        for (position, (_, index)) in order.into_iter().enumerate() {
            items[index].position = position as u32;
        }
    }
}

fn insert_version(
    tx: &mut DbTx<'_>,
    preset_id: &Uuid,
    revision: i64,
    layout_json: &str,
    actor: &str,
    stamp: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO model_preset_versions \
         (preset_id, revision, layout_json, created_by, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        db_params![preset_id.to_string(), revision, layout_json, actor, stamp],
    )?;
    Ok(())
}

fn read_preset(tx: &mut DbTx<'_>, id: &Uuid) -> Result<Option<ModelPreset>> {
    tx.query_optional(
        &format!("SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = ?1"),
        db_params![id.to_string()],
        row_to_preset,
    )
}

impl Store {
    pub async fn list_model_presets(&self) -> Result<Vec<ModelPreset>> {
        self.read(move |_s, conn| -> Result<Vec<ModelPreset>> {
            conn.query_all(
                &format!(
                    "SELECT {PRESET_COLUMNS} FROM model_presets \
                     ORDER BY is_default DESC, name ASC, id ASC"
                ),
                db_params![],
                row_to_preset,
            )
        })
        .await
    }

    pub async fn model_presets_named(&self, name: &str) -> Result<Vec<ModelPreset>> {
        let canonical = crate::canonical_ref(name);
        Ok(self
            .list_model_presets()
            .await?
            .into_iter()
            .filter(|preset| {
                preset.name == canonical
                    || crate::names::same_ref(&preset.name, name)
                    || preset
                        .legacy_names
                        .iter()
                        .any(|old| old.eq_ignore_ascii_case(name) || old == name)
            })
            .collect())
    }

    pub async fn get_model_preset(&self, id: Uuid) -> Result<Option<ModelPreset>> {
        self.read(move |_s, conn| -> Result<Option<ModelPreset>> {
            conn.query_optional(
                &format!("SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_preset,
            )
        })
        .await
    }

    pub async fn default_model_preset(&self) -> Result<Option<ModelPreset>> {
        self.read(move |_s, conn| -> Result<Option<ModelPreset>> {
            conn.query_optional(
                &format!(
                    "SELECT {PRESET_COLUMNS} FROM model_presets WHERE is_default = 1 \
                     ORDER BY created_at ASC, id ASC LIMIT 1"
                ),
                db_params![],
                row_to_preset,
            )
        })
        .await
    }

    pub async fn active_model_preset(&self, user: Option<Uuid>) -> Result<ModelPreset> {
        self.write_async(move |s| async move {
            if let Some(user) = user {
                let found = s.db_conn()?.query_optional(
                    &format!(
                        "SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = \
                         (SELECT active_preset_id FROM user_model_preferences WHERE user_id = ?1)"
                    ),
                    db_params![user.to_string()],
                    row_to_preset,
                )?;
                if let Some(preset) = found {
                    return Ok(preset);
                }
            }
            s.default_model_preset()
                .await?
                .ok_or_else(|| Error::Store("the default model preset is missing".into()))
        })
        .await
    }

    pub async fn model_preset_versions(&self, id: Uuid) -> Result<Vec<ModelPresetVersion>> {
        self.read(move |_s, conn| -> Result<Vec<ModelPresetVersion>> {
            conn.query_all(
                "SELECT preset_id, revision, layout_json, created_by, created_at \
                 FROM model_preset_versions WHERE preset_id = ?1 ORDER BY revision DESC",
                db_params![id.to_string()],
                row_to_version,
            )
        })
        .await
    }

    pub async fn create_model_preset(
        &self,
        name: &str,
        description: Option<&str>,
        layout: &LayoutDocument,
        actor: &str,
    ) -> Result<ModelPreset> {
        let name_owned = name.to_string();
        let description_owned = description.map(str::to_owned);
        let layout_owned = layout.clone();
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<ModelPreset> {
            let name = name_owned.as_str();
            let description = description_owned.as_deref();
            let layout = &layout_owned;
            let actor = actor_owned.as_str();

            let name = check_name(name)?;
            let description = check_description(description)?;
            let actor = check_actor(actor)?;
            let mut layout = layout.clone();
            normalize_group_slugs(&mut layout, None)?;
            let layout_json = encode_layout(&layout)?;
            let stamp = now();
            let preset = ModelPreset {
                id: Uuid::new_v4(),
                name,
                description,
                scope: "global".to_string(),
                owner_user_id: None,
                team_id: None,
                is_default: false,
                revision: 1,
                layout,
                created_by: Some(actor.clone()),
                created_at: stamp,
                updated_at: stamp,
                legacy_names: Vec::new(),
                is_live: true,
            };

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO model_presets \
                 (id, name, description, scope, owner_user_id, team_id, is_default, revision, \
                  layout_json, created_by, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                db_params![
                    preset.id.to_string(),
                    preset.name.as_str(),
                    preset.description.as_deref(),
                    preset.scope.as_str(),
                    preset.owner_user_id.map(|id| id.to_string()),
                    preset.team_id.map(|id| id.to_string()),
                    i64::from(preset.is_default),
                    preset.revision,
                    layout_json.as_str(),
                    preset.created_by.as_deref(),
                    preset.created_at,
                    preset.updated_at,
                ],
            )?;
            insert_version(
                &mut tx,
                &preset.id,
                preset.revision,
                &layout_json,
                &actor,
                stamp,
            )?;
            tx.commit()?;
            s.bump_config();
            Ok(preset)
        })
        .await
    }

    pub async fn update_model_preset_meta(
        &self,
        id: Uuid,
        name: Option<&str>,
        description: Option<Option<&str>>,
        actor: &str,
    ) -> Result<Option<ModelPreset>> {
        let name_owned = name.map(str::to_owned);
        let description_owned = description.map(|v| v.map(str::to_owned));
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<Option<ModelPreset>> {
            let name = name_owned.as_deref();
            let description = description_owned.as_ref().map(|v| v.as_deref());
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let Some(mut preset) = read_preset(&mut tx, &id)? else {
                return Ok(None);
            };
            if let Some(name) = name {
                let name = check_name(name)?;
                if name != preset.name {
                    let taken: i64 = tx.query_row(
                        "SELECT CASE WHEN EXISTS (SELECT 1 FROM model_presets WHERE name = ?1 AND id != ?2) THEN 1 ELSE 0 END",
                        db_params![name.as_str(), id.to_string()],
                        |r| r.get(0),
                    )?;
                    if taken != 0 {
                        return Err(Error::BadRequest(format!(
                            "a preset named {name:?} already exists"
                        )));
                    }
                    preset.legacy_names.push(preset.name.clone());
                    let legacy_json = serde_json::to_string(&preset.legacy_names)
                        .map_err(|e| Error::Store(format!("serialize legacy_names: {e}")))?;
                    tx.execute(
                        "UPDATE model_presets SET legacy_names = ?2 WHERE id = ?1",
                        db_params![id.to_string(), legacy_json],
                    )?;
                }
                preset.name = name;
            }
            if let Some(description) = description {
                preset.description = check_description(description)?;
            }
            preset.updated_at = now();
            tx.execute(
                "UPDATE model_presets SET name = ?2, description = ?3, updated_at = ?4 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    preset.name.as_str(),
                    preset.description.as_deref(),
                    preset.updated_at
                ],
            )?;
            tx.commit()?;
            s.bump_config();
            Ok(Some(preset))
        })
        .await
    }

    pub async fn update_model_preset_layout(
        &self,
        id: Uuid,
        expected_revision: i64,
        layout: &LayoutDocument,
        actor: &str,
    ) -> Result<PresetUpdateOutcome> {
        let layout_owned = layout.clone();
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<PresetUpdateOutcome> {
            let layout = &layout_owned;
            let actor = actor_owned.as_str();

            let actor = check_actor(actor)?;
            let stamp = now();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let Some(current) = read_preset(&mut tx, &id)? else {
                return Ok(PresetUpdateOutcome::NotFound);
            };
            if current.revision != expected_revision {
                return Ok(PresetUpdateOutcome::Conflict {
                    current_revision: current.revision,
                });
            }
            let mut layout = layout.clone();
            normalize_group_slugs(&mut layout, Some(&current.layout))?;
            let layout_json = encode_layout(&layout)?;
            let revision = next_revision(&mut tx, &current)?;
            tx.execute(
                "UPDATE model_presets SET layout_json = ?2, revision = ?3, updated_at = ?4 \
                 WHERE id = ?1",
                db_params![id.to_string(), layout_json.as_str(), revision, stamp],
            )?;
            insert_version(&mut tx, &id, revision, &layout_json, &actor, stamp)?;
            prune_versions(&mut tx, &id, revision)?;
            let updated = read_preset(&mut tx, &id)?.ok_or_else(|| {
                Error::Store(format!("model preset {id} disappeared during update"))
            })?;
            tx.commit()?;
            s.bump_config();
            Ok(PresetUpdateOutcome::Updated(updated))
        })
        .await
    }

    pub async fn prune_preset_entries(
        &self,
        items: &HashSet<(String, String)>,
        gone_providers: &HashSet<String>,
        actor: &str,
    ) -> Result<Vec<Uuid>> {
        let items_owned = items.clone();
        let gone_providers_owned = gone_providers.clone();
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<Vec<Uuid>> {
            let items = &items_owned;
            let gone_providers = &gone_providers_owned;
            let actor = actor_owned.as_str();

            let actor = check_actor(actor)?;
            if items.is_empty() && gone_providers.is_empty() {
                return Ok(Vec::new());
            }
            let stamp = now();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let presets: Vec<ModelPreset> = tx.query_all(
                &format!(
                    "SELECT {PRESET_COLUMNS} FROM model_presets ORDER BY is_default DESC, \
                     name ASC, id ASC"
                ),
                db_params![],
                row_to_preset,
            )?;
            let mut changed = Vec::new();
            for mut preset in presets {
                if !prune_layout_entries(&mut preset.layout, items, gone_providers) {
                    continue;
                }
                let layout_json = encode_layout(&preset.layout)?;
                let revision = next_revision(&mut tx, &preset)?;
                tx.execute(
                    "UPDATE model_presets SET layout_json = ?2, revision = ?3, updated_at = ?4 \
                     WHERE id = ?1",
                    db_params![preset.id.to_string(), layout_json.as_str(), revision, stamp],
                )?;
                insert_version(&mut tx, &preset.id, revision, &layout_json, &actor, stamp)?;
                prune_versions(&mut tx, &preset.id, revision)?;
                changed.push(preset.id);
            }
            tx.commit()?;
            s.bump_config();
            Ok(changed)
        })
        .await
    }

    pub async fn delete_model_preset(&self, id: Uuid, actor: &str) -> Result<bool> {
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<bool> {
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let is_default: Option<i64> = tx.query_optional(
                "SELECT is_default FROM model_presets WHERE id = ?1",
                db_params![id.to_string()],
                |r| r.get(0),
            )?;
            let Some(is_default) = is_default else {
                return Ok(false);
            };
            if is_default != 0 {
                return Err(Error::BadRequest(
                    "the default model preset cannot be deleted; make another preset the \
                     default first"
                        .into(),
                ));
            }
            let sid = id.to_string();
            tx.execute(
                "DELETE FROM model_preset_versions WHERE preset_id = ?1",
                db_params![sid.as_str()],
            )?;
            tx.execute(
                "DELETE FROM user_model_preferences WHERE active_preset_id = ?1",
                db_params![sid.as_str()],
            )?;
            tx.execute(
                "DELETE FROM model_presets WHERE id = ?1",
                db_params![sid.as_str()],
            )?;
            tx.commit()?;
            s.bump_config();
            Ok(true)
        })
        .await
    }

    pub async fn duplicate_model_preset(
        &self,
        id: Uuid,
        name: &str,
        actor: &str,
    ) -> Result<ModelPreset> {
        let name_owned = name.to_string();
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<ModelPreset> {
            let name = name_owned.as_str();
            let actor = actor_owned.as_str();

            let name = check_name(name)?;
            let actor = check_actor(actor)?;
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let Some(source) = read_preset(&mut tx, &id)? else {
                return Err(Error::NotFound(format!("model preset {id}")));
            };
            let layout_json = serde_json::to_string(&source.layout)
                .map_err(|e| Error::Store(format!("serialize model preset layout: {e}")))?;
            let stamp = now();
            let copy = ModelPreset {
                id: Uuid::new_v4(),
                name,
                description: source.description,
                scope: source.scope,
                owner_user_id: source.owner_user_id,
                team_id: source.team_id,
                is_default: false,
                revision: 1,
                layout: source.layout,
                created_by: Some(actor.clone()),
                created_at: stamp,
                updated_at: stamp,
                legacy_names: Vec::new(),
                is_live: true,
            };
            tx.execute(
                "INSERT INTO model_presets \
                 (id, name, description, scope, owner_user_id, team_id, is_default, revision, \
                  layout_json, created_by, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1, ?7, ?8, ?9, ?9)",
                db_params![
                    copy.id.to_string(),
                    copy.name.as_str(),
                    copy.description.as_deref(),
                    copy.scope.as_str(),
                    copy.owner_user_id.map(|id| id.to_string()),
                    copy.team_id.map(|id| id.to_string()),
                    layout_json.as_str(),
                    copy.created_by.as_deref(),
                    copy.created_at,
                ],
            )?;
            insert_version(&mut tx, &copy.id, 1, &layout_json, &actor, stamp)?;
            tx.commit()?;
            s.bump_config();
            Ok(copy)
        })
        .await
    }

    pub async fn set_default_model_preset(&self, id: Uuid, actor: &str) -> Result<ModelPreset> {
        let actor_owned = actor.to_string();
        self.write(move |s| -> Result<ModelPreset> {
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            if read_preset(&mut tx, &id)?.is_none() {
                return Err(Error::NotFound(format!("model preset {id}")));
            }
            let stamp = now();
            let sid = id.to_string();
            tx.execute(
                "UPDATE model_presets SET is_default = 0 WHERE is_default <> 0 AND id <> ?1",
                db_params![sid.as_str()],
            )?;
            tx.execute(
                "UPDATE model_presets SET is_default = 1, updated_at = ?2 WHERE id = ?1",
                db_params![sid.as_str(), stamp],
            )?;
            let promoted = read_preset(&mut tx, &id)?.ok_or_else(|| {
                Error::Store(format!("model preset {id} disappeared during update"))
            })?;
            tx.commit()?;
            s.bump_config();
            Ok(promoted)
        })
        .await
    }

    pub async fn set_active_model_preset(&self, user: Uuid, id: Uuid) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let exists: Option<String> = tx.query_optional(
                "SELECT id FROM model_presets WHERE id = ?1",
                db_params![id.to_string()],
                |r| r.get(0),
            )?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("model preset {id}")));
            }
            tx.execute(
                "INSERT INTO user_model_preferences (user_id, active_preset_id, updated_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(user_id) DO UPDATE SET \
                 active_preset_id = excluded.active_preset_id, updated_at = excluded.updated_at",
                db_params![user.to_string(), id.to_string(), now()],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    use crate::layout::{GroupAccess, LayoutGroup, LAYOUT_SCHEMA_VERSION};

    fn document(groups: Vec<LayoutGroup>, items: Vec<LayoutItem>) -> LayoutDocument {
        LayoutDocument {
            schema_version: LAYOUT_SCHEMA_VERSION,
            auto_include_new: true,
            groups,
            items,
        }
    }

    fn group(id: &str, name: &str, provider: Option<&str>) -> LayoutGroup {
        LayoutGroup {
            id: id.into(),
            name: name.into(),
            slug: None,
            provider: provider.map(str::to_string),
            visible: true,
            access: None,
        }
    }

    fn item(provider: &str, id: &str, group: Option<&str>) -> LayoutItem {
        LayoutItem {
            provider: provider.into(),
            id: id.into(),
            group: group.map(str::to_string),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }
    }

    #[test]
    fn access_matches_any_caller_identity() {
        let key = Uuid::new_v4();
        let team = Uuid::new_v4();
        let user = Uuid::new_v4();
        let access = GroupAccess {
            keys: vec![key],
            teams: vec![team],
            users: vec![user],
        };
        assert!(access.allows(Some(key), None, None));
        assert!(access.allows(None, Some(team), None));
        assert!(access.allows(None, None, Some(user)));
        assert!(!access.allows(Some(Uuid::new_v4()), None, None));
        assert!(!GroupAccess::default().allows(Some(key), None, None));
    }

    #[test]
    fn group_names_are_valid_routing_segments() {
        let duplicate = document(
            vec![group("a", "main", None), group("b", "main", None)],
            Vec::new(),
        );
        assert!(duplicate.validate().is_err(), "duplicate names");

        let slash = document(vec![group("a", "main/eu", None)], Vec::new());
        assert!(slash.validate().is_err(), "a name is one path segment");

        let mut permitted = group("a", "main", None);
        permitted.access = Some(GroupAccess {
            keys: vec![Uuid::new_v4()],
            ..GroupAccess::default()
        });
        document(vec![permitted], Vec::new())
            .validate()
            .expect("a grant list is valid");
    }

    #[test]
    fn membership_follows_the_board_and_provider_buckets() {
        let layout = document(
            vec![
                group("g-main", "main", None),
                group("provider:openai", "OpenAI", Some("openai")),
            ],
            vec![
                item("openai", "gpt-4.1", Some("g-main")),
                item("openai", "gpt-4o", Some("provider:openai")),
            ],
        );
        assert_eq!(layout.group_id_for("openai", "gpt-4.1"), "g-main");
        assert_eq!(layout.group_id_for("openai", "gpt-4o"), "provider:openai");
        assert_eq!(
            layout.group_id_for("anthropic", "claude"),
            "provider:anthropic"
        );

        let universe = vec![
            ("openai".to_string(), "gpt-4.1".to_string()),
            ("openai".to_string(), "gpt-4o".to_string()),
            ("anthropic".to_string(), "gpt-4.1".to_string()),
        ];
        let main = layout.group_by_name("main").expect("main");
        assert_eq!(
            layout.group_members(universe, main, "gpt-4.1"),
            vec![("openai".to_string(), "gpt-4.1".to_string())]
        );
    }

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    #[test]
    fn pruning_a_provider_lands_a_dense_revision() {
        let store = Store::open_in_memory().expect("store");
        let mut board = document(
            vec![
                group("g-main", "main", None),
                group("provider:acme", "Acme", Some("acme")),
                group("provider:openai", "OpenAI", Some("openai")),
            ],
            vec![
                item("acme", "a1", Some("g-main")),
                item("openai", "gpt-4.1", Some("g-main")),
                item("acme", "a2", Some("provider:acme")),
                item("acme", "a3", None),
            ],
        );
        board.items[0].position = 0;
        board.items[1].position = 1;
        board.items[2].position = 2;
        board.items[3].position = 0;
        board.items[3].visible = false;
        board.items[3].hidden_at = Some(1);
        board.validate().expect("fixture is valid");
        let board =
            block(store.create_model_preset("board", None, &board, "test")).expect("create board");
        let other =
            block(store.create_model_preset("other", None, &LayoutDocument::default(), "test"))
                .expect("create other");

        let entries: HashSet<(String, String)> = [
            ("acme".to_string(), "a1".to_string()),
            ("acme".to_string(), "a2".to_string()),
            ("acme".to_string(), "a3".to_string()),
        ]
        .into_iter()
        .collect();
        let gone: HashSet<String> = ["acme".to_string()].into_iter().collect();
        let changed = block(store.prune_preset_entries(&entries, &gone, "system")).expect("prune");
        assert_eq!(changed, vec![board.id]);

        let after = block(store.get_model_preset(board.id))
            .expect("read")
            .expect("exists");
        assert_eq!(after.revision, 2, "the prune is a layout revision");
        assert_eq!(after.layout.items.len(), 1);
        assert_eq!(after.layout.items[0].provider, "openai");
        assert_eq!(
            after.layout.items[0].position, 0,
            "positions stay dense from zero"
        );
        assert_eq!(
            after.layout.groups.len(),
            2,
            "the provider bucket went with its provider; the free-form group stays"
        );
        assert!(after.layout.group_by_id("provider:acme").is_none());
        after.layout.validate().expect("the pruned layout is valid");

        let versions = block(store.model_preset_versions(board.id)).expect("versions");
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].revision, 2);

        let untouched = block(store.get_model_preset(other.id))
            .expect("read")
            .expect("exists");
        assert_eq!(
            untouched.revision, 1,
            "an untouched preset keeps its revision"
        );
    }

    #[test]
    fn a_layout_write_steps_past_history_newer_than_the_preset() {
        let store = Store::open_in_memory().expect("store");
        let layout = document(Vec::new(), vec![item("acme", "a1", None)]);
        let preset =
            block(store.create_model_preset("board", None, &layout, "test")).expect("create");
        let ahead = |revision: i64| {
            let mut conn = store.db_conn().expect("conn");
            let mut tx = conn.transaction().expect("tx");
            let json = encode_layout(&layout).expect("encode");
            insert_version(&mut tx, &preset.id, revision, &json, "test", now()).expect("history");
            tx.commit().expect("commit");
        };

        ahead(5);
        let saved =
            block(store.update_model_preset_layout(preset.id, 1, &layout, "test")).expect("save");
        let PresetUpdateOutcome::Updated(saved) = saved else {
            panic!("the save must be accepted: {saved:?}");
        };
        assert_eq!(saved.revision, 6);

        ahead(9);
        let entries = HashSet::from([("acme".to_string(), "a1".to_string())]);
        block(store.prune_preset_entries(&entries, &HashSet::new(), "system")).expect("prune");
        let pruned = block(store.get_model_preset(preset.id))
            .expect("read")
            .expect("exists");
        assert_eq!(pruned.revision, 10);
    }

    #[test]
    fn pruning_nobody_is_a_no_op() {
        let store = Store::open_in_memory().expect("store");
        let preset = block(store.create_model_preset(
            "board",
            None,
            &document(Vec::new(), vec![item("openai", "gpt-4.1", None)]),
            "test",
        ))
        .expect("create");
        let changed = block(store.prune_preset_entries(&HashSet::new(), &HashSet::new(), "system"))
            .expect("prune");
        assert!(changed.is_empty());
        let after = block(store.get_model_preset(preset.id))
            .expect("read")
            .expect("exists");
        assert_eq!(after.revision, 1);
        assert_eq!(after.layout.items.len(), 1);
    }
}
