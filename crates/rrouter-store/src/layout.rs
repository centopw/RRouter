use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

pub const LAYOUT_SCHEMA_VERSION: u32 = 1;
pub const MAX_LAYOUT_ITEMS: usize = 20_000;
pub const MAX_LAYOUT_PROVIDER: usize = 64;
pub const MAX_LAYOUT_MODEL_ID: usize = 200;
pub const MAX_LAYOUT_GROUPS: usize = 500;
pub const MAX_LAYOUT_GROUP_ID: usize = 64;
pub const MAX_LAYOUT_GROUP_NAME: usize = 80;
pub const MAX_LAYOUT_GROUP_SLUG: usize = 64;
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

    pub fn combo_reference(&self, combo: &str) -> String {
        self.group_by_id(&self.group_id_for("rrouter", combo))
            .and_then(LayoutGroup::effective_slug)
            .map_or_else(|| combo.to_string(), |slug| format!("{slug}/{combo}"))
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
