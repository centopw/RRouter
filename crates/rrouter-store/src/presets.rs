use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::migrations;
use crate::store::Store;

pub const LAYOUT_SCHEMA_VERSION: u32 = 1;
pub const MAX_LAYOUT_ITEMS: usize = 20_000;
pub const MAX_LAYOUT_PROVIDER: usize = 64;
pub const MAX_LAYOUT_MODEL_ID: usize = 200;
pub const MAX_LAYOUT_GROUPS: usize = 500;
pub const MAX_LAYOUT_GROUP_ID: usize = 64;
pub const MAX_LAYOUT_GROUP_NAME: usize = 80;
pub const MAX_LAYOUT_GROUP_SLUG: usize = 64;
pub const MAX_PRESET_NAME: usize = 80;
pub const MAX_PRESET_DESCRIPTION: usize = 500;
pub const MAX_PRESET_ACTOR: usize = 200;
pub const MAX_PRESET_VERSIONS: i64 = 20;
pub const DEFAULT_MODEL_PRESET_ID: Uuid = Uuid::from_u128(1);

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutItem {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub position: u32,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_visible_position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_at: Option<i64>,
}

pub const MAX_GROUP_ACCESS: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAccess {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Uuid>,
}

impl GroupAccess {
    pub fn allows(&self, key: Option<Uuid>, team: Option<Uuid>, user: Option<Uuid>) -> bool {
        key.is_some_and(|id| self.keys.contains(&id))
            || team.is_some_and(|id| self.teams.contains(&id))
            || user.is_some_and(|id| self.users.contains(&id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutGroup {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<GroupAccess>,
}

impl LayoutGroup {
    pub fn effective_slug(&self) -> Option<&str> {
        if self.provider.is_some() {
            return None;
        }
        self.slug
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(Some(self.name.as_str()))
    }
}

pub fn is_valid_group_slug(slug: &str) -> bool {
    if slug.is_empty() || slug.len() > MAX_LAYOUT_GROUP_SLUG || slug.starts_with("provider:") {
        return false;
    }
    let mut bytes = slug.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn slugify_group_name(name: &str, fallback: &str) -> String {
    fn clean(raw: &str) -> String {
        let mut out: String = crate::canonical_ref(raw)
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .collect();
        out = out.trim_matches(|c| c == '-' || c == '_').to_string();
        if out.len() > MAX_LAYOUT_GROUP_SLUG {
            out.truncate(MAX_LAYOUT_GROUP_SLUG);
            out = out.trim_end_matches(['-', '_']).to_string();
        }
        out
    }
    let candidate = clean(name);
    if is_valid_group_slug(&candidate) {
        return candidate;
    }
    let fallback_clean = clean(fallback);
    if is_valid_group_slug(&fallback_clean) {
        return fallback_clean;
    }
    "group".to_string()
}

pub fn group_name(raw: &str) -> String {
    crate::canonical_ref(raw)
}

pub(crate) fn normalize_group_slugs(
    layout: &mut LayoutDocument,
    previous: Option<&LayoutDocument>,
) -> Result<()> {
    let prev_by_id: std::collections::HashMap<&str, &str> = previous
        .map(|doc| {
            doc.groups
                .iter()
                .filter(|g| g.provider.is_none())
                .filter_map(|g| g.slug.as_deref().map(|slug| (g.id.as_str(), slug)))
                .collect()
        })
        .unwrap_or_default();

    let mut used: HashSet<String> = HashSet::with_capacity(layout.groups.len());

    for group in &mut layout.groups {
        if group.provider.is_some() {
            if group.slug.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                return Err(Error::BadRequest(format!(
                    "provider group {} cannot have a routing slug",
                    group.id
                )));
            }
            group.slug = None;
            continue;
        }
        let canonical = group_name(&group.name);
        if canonical.is_empty() {
            return Err(Error::BadRequest(format!(
                "group {} name {:?} is empty once normalised",
                group.id, group.name
            )));
        }
        group.name = canonical;
        if let Some(&stored) = prev_by_id.get(group.id.as_str()) {
            if let Some(incoming) = group
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if incoming != stored {
                    return Err(Error::BadRequest(format!(
                        "group {} slug is immutable (stored {:?}, got {:?}); rename its display name instead",
                        group.id, stored, incoming
                    )));
                }
            }
            group.slug = Some(stored.to_string());
            used.insert(stored.to_string());
        }
    }

    for group in &mut layout.groups {
        if group.provider.is_some() || prev_by_id.contains_key(group.id.as_str()) {
            continue;
        }
        if let Some(incoming) = group
            .slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let slug = incoming.to_string();
            if !is_valid_group_slug(&slug) {
                return Err(Error::BadRequest(format!(
                    "invalid layout group slug {:?}: must start with [a-z0-9] and contain only [a-z0-9_-] (max {MAX_LAYOUT_GROUP_SLUG} chars)",
                    slug
                )));
            }
            if !used.insert(slug.clone()) {
                return Err(Error::BadRequest(format!(
                    "duplicate layout group slug: {slug}"
                )));
            }
            group.slug = Some(slug);
        } else {
            let base = slugify_group_name(&group.name, &group.id);
            let mut candidate = base.clone();
            let mut suffix = 2usize;
            while !used.insert(candidate.clone()) {
                let tail = format!("-{suffix}");
                let max_prefix = MAX_LAYOUT_GROUP_SLUG.saturating_sub(tail.len());
                let prefix = &base[..base.len().min(max_prefix)];
                candidate = format!("{prefix}{tail}");
                suffix += 1;
            }
            group.slug = Some(candidate);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutDocument {
    pub schema_version: u32,
    #[serde(default = "default_true")]
    pub auto_include_new: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<LayoutGroup>,
    #[serde(default)]
    pub items: Vec<LayoutItem>,
}

impl Default for LayoutDocument {
    fn default() -> Self {
        Self {
            schema_version: LAYOUT_SCHEMA_VERSION,
            auto_include_new: true,
            groups: Vec::new(),
            items: Vec::new(),
        }
    }
}

impl LayoutDocument {
    pub fn group_by_id(&self, id: &str) -> Option<&LayoutGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub fn group_by_slug(&self, slug: &str) -> Option<&LayoutGroup> {
        self.groups
            .iter()
            .find(|group| group.provider.is_none() && group.slug.as_deref() == Some(slug))
    }

    pub fn group_by_name(&self, name: &str) -> Option<&LayoutGroup> {
        self.groups.iter().find(|group| group.name == name)
    }

    pub fn resolve_group_prefix(&self, prefix: &str) -> Option<(&LayoutGroup, bool)> {
        if let Some(group) = self.group_by_slug(prefix) {
            return Some((group, false));
        }
        let want = crate::canonical_ref(prefix);
        let group = self
            .groups
            .iter()
            .find(|group| group.provider.is_none() && group_name(&group.name) == want)?;
        let legacy = group
            .slug
            .as_deref()
            .is_some_and(|slug| slug != prefix && group.name != prefix);
        Some((group, legacy))
    }

    pub fn allows(
        group: &LayoutGroup,
        key: Option<Uuid>,
        team: Option<Uuid>,
        user: Option<Uuid>,
    ) -> bool {
        group
            .access
            .as_ref()
            .is_none_or(|access| access.allows(key, team, user))
    }

    pub fn group_id_for(&self, provider: &str, id: &str) -> String {
        if let Some(item) = self
            .items
            .iter()
            .find(|item| item.provider == provider && item.id == id)
        {
            if let Some(group) = item
                .group
                .as_deref()
                .filter(|group| self.groups.iter().any(|candidate| candidate.id == *group))
            {
                return group.to_string();
            }
        }
        self.groups
            .iter()
            .find(|group| group.provider.as_deref() == Some(provider))
            .map(|group| group.id.clone())
            .unwrap_or_else(|| format!("provider:{provider}"))
    }

    pub fn group_members<I>(
        &self,
        models: I,
        group: &LayoutGroup,
        model: &str,
    ) -> Vec<(String, String)>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut members: Vec<(String, String)> = models
            .into_iter()
            .filter(|(provider, id)| id == model && self.group_id_for(provider, id) == group.id)
            .collect();
        members.sort();
        members.dedup();
        members
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != LAYOUT_SCHEMA_VERSION {
            return Err(Error::BadRequest(format!(
                "layout schema_version must be {LAYOUT_SCHEMA_VERSION}"
            )));
        }
        if self.items.len() > MAX_LAYOUT_ITEMS {
            return Err(Error::BadRequest(format!(
                "a layout holds at most {MAX_LAYOUT_ITEMS} items"
            )));
        }
        if self.groups.len() > MAX_LAYOUT_GROUPS {
            return Err(Error::BadRequest(format!(
                "a layout holds at most {MAX_LAYOUT_GROUPS} groups"
            )));
        }

        let mut group_by_id: std::collections::HashMap<&str, &LayoutGroup> =
            std::collections::HashMap::with_capacity(self.groups.len());
        let mut names: HashSet<&str> = HashSet::with_capacity(self.groups.len());
        let mut slugs: HashSet<&str> = HashSet::with_capacity(self.groups.len());
        let mut providers = HashSet::with_capacity(self.groups.len());
        for group in &self.groups {
            let id = group.id.trim();
            let name = group.name.trim();
            if id.is_empty() {
                return Err(Error::BadRequest("a layout group needs an id".to_string()));
            }
            if id.chars().count() > MAX_LAYOUT_GROUP_ID {
                return Err(Error::BadRequest(format!(
                    "a layout group id is limited to {MAX_LAYOUT_GROUP_ID} characters"
                )));
            }
            if name.is_empty() {
                return Err(Error::BadRequest("a layout group needs a name".to_string()));
            }
            if name.chars().count() > MAX_LAYOUT_GROUP_NAME {
                return Err(Error::BadRequest(format!(
                    "a layout group name is limited to {MAX_LAYOUT_GROUP_NAME} characters"
                )));
            }
            if name.contains('/') {
                return Err(Error::BadRequest(
                    "a layout group name cannot contain '/' because it prefixes model ids"
                        .to_string(),
                ));
            }
            if !names.insert(name) {
                return Err(Error::BadRequest(format!(
                    "duplicate layout group name: {name}"
                )));
            }
            if let Some(slug) = group.slug.as_deref() {
                let slug = slug.trim();
                if group.provider.is_some() {
                    return Err(Error::BadRequest(format!(
                        "provider group {id} cannot have a routing slug"
                    )));
                }
                if !is_valid_group_slug(slug) {
                    return Err(Error::BadRequest(format!(
                        "invalid layout group slug {slug:?}: must start with [a-z0-9] and contain only [a-z0-9_-] (max {MAX_LAYOUT_GROUP_SLUG} chars)"
                    )));
                }
                if !slugs.insert(slug) {
                    return Err(Error::BadRequest(format!(
                        "duplicate layout group slug: {slug}"
                    )));
                }
            }
            if let Some(access) = &group.access {
                for (label, ids) in [
                    ("teams", &access.teams),
                    ("keys", &access.keys),
                    ("users", &access.users),
                ] {
                    if ids.len() > MAX_GROUP_ACCESS {
                        return Err(Error::BadRequest(format!(
                            "a group grants at most {MAX_GROUP_ACCESS} {label}"
                        )));
                    }
                    let mut seen = HashSet::with_capacity(ids.len());
                    if ids.iter().any(|id| !seen.insert(*id)) {
                        return Err(Error::BadRequest(format!(
                            "duplicate {label} grant on group {id}"
                        )));
                    }
                }
            }
            if group_by_id.insert(id, group).is_some() {
                return Err(Error::BadRequest(format!(
                    "duplicate layout group id: {id}"
                )));
            }
            match group.provider.as_deref().map(str::trim) {
                Some("") => {
                    return Err(Error::BadRequest(
                        "a provider group needs a provider".to_string(),
                    ));
                }
                Some(provider) => {
                    if provider.chars().count() > MAX_LAYOUT_PROVIDER {
                        return Err(Error::BadRequest(format!(
                            "a layout group provider is limited to {MAX_LAYOUT_PROVIDER} characters"
                        )));
                    }
                    if id != format!("provider:{provider}") {
                        return Err(Error::BadRequest(format!(
                            "provider group {id} must use the id provider:{provider}"
                        )));
                    }
                    if !providers.insert(provider) {
                        return Err(Error::BadRequest(format!(
                            "duplicate provider group for {provider}"
                        )));
                    }
                }
                None if id.starts_with("provider:") => {
                    return Err(Error::BadRequest(format!(
                        "group id {id} uses the reserved provider: prefix"
                    )));
                }
                None => {}
            }
        }

        let mut seen: HashSet<(&str, &str)> = HashSet::with_capacity(self.items.len());
        let mut visible = Vec::new();
        let mut inactive = Vec::new();
        for item in &self.items {
            let provider = item.provider.trim();
            let id = item.id.trim();
            if provider.is_empty() {
                return Err(Error::BadRequest(
                    "a layout item needs a provider".to_string(),
                ));
            }
            if id.is_empty() {
                return Err(Error::BadRequest(
                    "a layout item needs a model id".to_string(),
                ));
            }
            if provider.chars().count() > MAX_LAYOUT_PROVIDER {
                return Err(Error::BadRequest(format!(
                    "a layout provider is limited to {MAX_LAYOUT_PROVIDER} characters"
                )));
            }
            if id.chars().count() > MAX_LAYOUT_MODEL_ID {
                return Err(Error::BadRequest(format!(
                    "a layout model id is limited to {MAX_LAYOUT_MODEL_ID} characters"
                )));
            }
            if !seen.insert((provider, id)) {
                return Err(Error::BadRequest(format!(
                    "duplicate layout item: {provider}/{id}"
                )));
            }
            if let Some(group) = item.group.as_deref() {
                let group = group.trim();
                let Some(target) = group_by_id.get(group) else {
                    return Err(Error::BadRequest(format!(
                        "layout item {provider}/{id} references unknown group {group}"
                    )));
                };
                if let Some(group_provider) = target.provider.as_deref() {
                    if group_provider.trim() != provider {
                        return Err(Error::BadRequest(format!(
                            "layout item {provider}/{id} cannot join provider group {group}"
                        )));
                    }
                }
            }
            if item
                .last_visible_position
                .is_some_and(|position| position as usize >= MAX_LAYOUT_ITEMS)
            {
                return Err(Error::BadRequest(format!(
                    "a last_visible_position must be below {MAX_LAYOUT_ITEMS}"
                )));
            }
            if item.visible {
                visible.push(item.position);
            } else {
                inactive.push(item.position);
            }
        }

        for (label, mut positions) in [("visible", visible), ("inactive", inactive)] {
            positions.sort_unstable();
            for (expected, actual) in positions.iter().enumerate() {
                if *actual as usize != expected {
                    return Err(Error::BadRequest(format!(
                        "{label} layout positions must be dense from 0: found {actual} at \
                         index {expected}"
                    )));
                }
            }
        }
        Ok(())
    }
}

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

fn uuid_col(index: usize, raw: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn opt_uuid_col(index: usize, raw: Option<String>) -> rusqlite::Result<Option<Uuid>> {
    raw.map(|value| uuid_col(index, value)).transpose()
}

fn row_to_preset(r: &Row<'_>) -> rusqlite::Result<ModelPreset> {
    let raw_layout: String = r.get(8)?;
    let layout = serde_json::from_str(&raw_layout).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(ModelPreset {
        id: uuid_col(0, r.get(0)?)?,
        name: r.get(1)?,
        description: r.get(2)?,
        scope: r.get(3)?,
        owner_user_id: opt_uuid_col(4, r.get(4)?)?,
        team_id: opt_uuid_col(5, r.get(5)?)?,
        is_default: r.get::<_, i64>(6)? != 0,
        revision: r.get(7)?,
        layout,
        created_by: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        legacy_names: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default(),
        is_live: true,
    })
}

fn row_to_version(r: &Row<'_>) -> rusqlite::Result<ModelPresetVersion> {
    let raw_layout: String = r.get(2)?;
    let layout = serde_json::from_str(&raw_layout).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(ModelPresetVersion {
        preset_id: uuid_col(0, r.get(0)?)?,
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

fn prune_versions(tx: &rusqlite::Transaction<'_>, preset_id: &Uuid, revision: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM model_preset_versions WHERE preset_id = ?1 AND revision <= ?2",
        params![preset_id.to_string(), revision - MAX_PRESET_VERSIONS],
    )
    .map_err(migrations::db_err)?;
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
    tx: &rusqlite::Transaction<'_>,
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
        params![preset_id.to_string(), revision, layout_json, actor, stamp],
    )
    .map_err(migrations::db_err)?;
    Ok(())
}

fn read_preset(tx: &rusqlite::Transaction<'_>, id: &Uuid) -> Result<Option<ModelPreset>> {
    tx.query_row(
        &format!("SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = ?1"),
        params![id.to_string()],
        row_to_preset,
    )
    .optional()
    .map_err(migrations::db_err)
}

impl Store {
    pub async fn list_model_presets(&self) -> Result<Vec<ModelPreset>> {
        crate::store::db(self, move |s| -> Result<Vec<ModelPreset>> {
            let conn = s.conn();
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {PRESET_COLUMNS} FROM model_presets \
                 ORDER BY is_default DESC, name ASC, id ASC"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map([], row_to_preset)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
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
        crate::store::db(self, move |s| -> Result<Option<ModelPreset>> {
            s.conn()
                .query_row(
                    &format!("SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = ?1"),
                    params![id.to_string()],
                    row_to_preset,
                )
                .optional()
                .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn default_model_preset(&self) -> Result<Option<ModelPreset>> {
        crate::store::db(self, move |s| -> Result<Option<ModelPreset>> {
            s.conn()
                .query_row(
                    &format!(
                        "SELECT {PRESET_COLUMNS} FROM model_presets WHERE is_default = 1 \
                     ORDER BY created_at ASC, id ASC LIMIT 1"
                    ),
                    [],
                    row_to_preset,
                )
                .optional()
                .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn active_model_preset(&self, user: Option<Uuid>) -> Result<ModelPreset> {
        crate::store::db_async(self, move |s| async move {
            if let Some(user) = user {
                let found = s
                    .conn()
                    .query_row(
                        &format!(
                            "SELECT {PRESET_COLUMNS} FROM model_presets WHERE id = \
                         (SELECT active_preset_id FROM user_model_preferences WHERE user_id = ?1)"
                        ),
                        params![user.to_string()],
                        row_to_preset,
                    )
                    .optional()
                    .map_err(migrations::db_err)?;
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
        crate::store::db(self, move |s| -> Result<Vec<ModelPresetVersion>> {
            let conn = s.conn();
            let mut stmt = conn
                .prepare(
                    "SELECT preset_id, revision, layout_json, created_by, created_at \
                 FROM model_preset_versions WHERE preset_id = ?1 ORDER BY revision DESC",
                )
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params![id.to_string()], row_to_version)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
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
        crate::store::db(self, move |s| -> Result<ModelPreset> {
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

            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            tx.execute(
                "INSERT INTO model_presets \
             (id, name, description, scope, owner_user_id, team_id, is_default, revision, \
              layout_json, created_by, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    preset.id.to_string(),
                    preset.name,
                    preset.description,
                    preset.scope,
                    preset.owner_user_id.map(|id| id.to_string()),
                    preset.team_id.map(|id| id.to_string()),
                    i64::from(preset.is_default),
                    preset.revision,
                    layout_json,
                    preset.created_by,
                    preset.created_at,
                    preset.updated_at,
                ],
            )
            .map_err(migrations::db_err)?;
            insert_version(
                &tx,
                &preset.id,
                preset.revision,
                &layout_json,
                &actor,
                stamp,
            )?;
            tx.commit().map_err(migrations::db_err)?;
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
        crate::store::db(self, move |s| ->Result<Option<ModelPreset>> {
            let name = name_owned.as_deref();
            let description = description_owned.as_ref().map(|v| v.as_deref());
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let Some(mut preset) = read_preset(&tx, &id)? else {
                return Ok(None);
            };
            if let Some(name) = name {
                let name = check_name(name)?;
                if name != preset.name {
                    let taken: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM model_presets WHERE name = ?1 AND id != ?2)",
                        params![name, id.to_string()],
                        |r| r.get(0),
                    )
                    .map_err(migrations::db_err)?;
                    if taken {
                        return Err(Error::BadRequest(format!(
                            "a preset named {name:?} already exists"
                        )));
                    }
                    tx.execute(
                    "UPDATE model_presets                      SET legacy_names = (SELECT json_insert(legacy_names, '$[#]', ?2) FROM model_presets WHERE id = ?1)                      WHERE id = ?1",
                    params![id.to_string(), preset.name],
                )
                .map_err(migrations::db_err)?;
                }
                preset.name = name;
            }
            if let Some(description) = description {
                preset.description = check_description(description)?;
            }
            preset.updated_at = now();
            tx.execute(
            "UPDATE model_presets SET name = ?2, description = ?3, updated_at = ?4 WHERE id = ?1",
            params![
                id.to_string(),
                preset.name,
                preset.description,
                preset.updated_at
            ],
        )
        .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
            Ok(Some(preset))
        }).await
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
        crate::store::db(self, move |s| -> Result<PresetUpdateOutcome> {
            let layout = &layout_owned;
            let actor = actor_owned.as_str();

            let actor = check_actor(actor)?;
            let stamp = now();
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let Some(current) = read_preset(&tx, &id)? else {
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
            let revision = current.revision + 1;
            tx.execute(
                "UPDATE model_presets SET layout_json = ?2, revision = ?3, updated_at = ?4 \
             WHERE id = ?1",
                params![id.to_string(), layout_json, revision, stamp],
            )
            .map_err(migrations::db_err)?;
            insert_version(&tx, &id, revision, &layout_json, &actor, stamp)?;
            prune_versions(&tx, &id, revision)?;
            let updated = read_preset(&tx, &id)?.ok_or_else(|| {
                Error::Store(format!("model preset {id} disappeared during update"))
            })?;
            tx.commit().map_err(migrations::db_err)?;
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
        crate::store::db(self, move |s| -> Result<Vec<Uuid>> {
            let items = &items_owned;
            let gone_providers = &gone_providers_owned;
            let actor = actor_owned.as_str();

            let actor = check_actor(actor)?;
            if items.is_empty() && gone_providers.is_empty() {
                return Ok(Vec::new());
            }
            let stamp = now();
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let presets: Vec<ModelPreset> = {
                let mut stmt = tx
                    .prepare(&format!(
                        "SELECT {PRESET_COLUMNS} FROM model_presets ORDER BY is_default DESC, \
                     name ASC, id ASC"
                    ))
                    .map_err(migrations::db_err)?;
                let rows = stmt
                    .query_map([], row_to_preset)
                    .map_err(migrations::db_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(migrations::db_err)?
            };
            let mut changed = Vec::new();
            for mut preset in presets {
                if !prune_layout_entries(&mut preset.layout, items, gone_providers) {
                    continue;
                }
                let layout_json = encode_layout(&preset.layout)?;
                let revision = preset.revision + 1;
                tx.execute(
                    "UPDATE model_presets SET layout_json = ?2, revision = ?3, updated_at = ?4 \
                 WHERE id = ?1",
                    params![preset.id.to_string(), layout_json, revision, stamp],
                )
                .map_err(migrations::db_err)?;
                insert_version(&tx, &preset.id, revision, &layout_json, &actor, stamp)?;
                prune_versions(&tx, &preset.id, revision)?;
                changed.push(preset.id);
            }
            tx.commit().map_err(migrations::db_err)?;
            Ok(changed)
        })
        .await
    }

    pub async fn delete_model_preset(&self, id: Uuid, actor: &str) -> Result<bool> {
        let actor_owned = actor.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let is_default: Option<i64> = tx
                .query_row(
                    "SELECT is_default FROM model_presets WHERE id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(migrations::db_err)?;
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
                params![sid],
            )
            .map_err(migrations::db_err)?;
            tx.execute(
                "DELETE FROM user_model_preferences WHERE active_preset_id = ?1",
                params![sid],
            )
            .map_err(migrations::db_err)?;
            tx.execute("DELETE FROM model_presets WHERE id = ?1", params![sid])
                .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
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
        crate::store::db(self, move |s| -> Result<ModelPreset> {
            let name = name_owned.as_str();
            let actor = actor_owned.as_str();

            let name = check_name(name)?;
            let actor = check_actor(actor)?;
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let Some(source) = read_preset(&tx, &id)? else {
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
                params![
                    copy.id.to_string(),
                    copy.name,
                    copy.description,
                    copy.scope,
                    copy.owner_user_id.map(|id| id.to_string()),
                    copy.team_id.map(|id| id.to_string()),
                    layout_json,
                    copy.created_by,
                    copy.created_at,
                ],
            )
            .map_err(migrations::db_err)?;
            insert_version(&tx, &copy.id, 1, &layout_json, &actor, stamp)?;
            tx.commit().map_err(migrations::db_err)?;
            Ok(copy)
        })
        .await
    }

    pub async fn set_default_model_preset(&self, id: Uuid, actor: &str) -> Result<ModelPreset> {
        let actor_owned = actor.to_string();
        crate::store::db(self, move |s| -> Result<ModelPreset> {
            let actor = actor_owned.as_str();

            check_actor(actor)?;
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            if read_preset(&tx, &id)?.is_none() {
                return Err(Error::NotFound(format!("model preset {id}")));
            }
            let stamp = now();
            let sid = id.to_string();
            tx.execute(
                "UPDATE model_presets SET is_default = 0 WHERE is_default <> 0 AND id <> ?1",
                params![sid],
            )
            .map_err(migrations::db_err)?;
            tx.execute(
                "UPDATE model_presets SET is_default = 1, updated_at = ?2 WHERE id = ?1",
                params![sid, stamp],
            )
            .map_err(migrations::db_err)?;
            let promoted = read_preset(&tx, &id)?.ok_or_else(|| {
                Error::Store(format!("model preset {id} disappeared during update"))
            })?;
            tx.commit().map_err(migrations::db_err)?;
            Ok(promoted)
        })
        .await
    }

    pub async fn set_active_model_preset(&self, user: Uuid, id: Uuid) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM model_presets WHERE id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(migrations::db_err)?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("model preset {id}")));
            }
            tx.execute(
                "INSERT INTO user_model_preferences (user_id, active_preset_id, updated_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(user_id) DO UPDATE SET \
             active_preset_id = excluded.active_preset_id, updated_at = excluded.updated_at",
                params![user.to_string(), id.to_string(), now()],
            )
            .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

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
