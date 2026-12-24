use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use rrouter_core::{ChatRequest, ChatResponse, Dialect, Error, Message, Part, Role};
use rrouter_store::ModelRow;
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::combo_meta::{self, ComboMetadata, RegistrySnapshot};
use crate::model_shapes::ModelItem;
use crate::models_registry::{self, SOURCE_CUSTOM};
use crate::provider_catalog;
use crate::routes::{
    admin_error, body_json, ok_json, query_param, refuse_create_fields, str_field, unknown_field,
};
use crate::state::{AppState, Caller};

struct ListedModel {
    id: String,
    provider: String,
    meta: Option<ModelItem>,
    combo: Option<ComboMetadata>,
}

pub(crate) async fn list_models(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let caller = match state.authenticate(&headers).await {
        Ok(caller) => caller,
        Err(e) => {
            return crate::error::error_response(Dialect::OpenAiChat, &e);
        }
    };
    let registry = match models_registry::list(&state).await {
        Ok(items) => items,
        Err(e) => return admin_error(&e),
    };
    let aliases = state.store.list_aliases().await.unwrap_or_default();
    let combos = state.store.list_combos().await.unwrap_or_default();
    let free_models = state.store.list_free_models().await.unwrap_or_default();
    let layout = state
        .store
        .default_model_preset()
        .await
        .ok()
        .flatten()
        .map(|preset| preset.layout);
    let snapshot =
        RegistrySnapshot::new(registry, aliases, layout).with_routing(combos.clone(), free_models);
    let index = snapshot.index();
    let known_ids: BTreeSet<&str> = snapshot
        .items
        .iter()
        .filter(|item| item.enabled)
        .map(|item| item.id.as_str())
        .collect();
    let mut models: Vec<ListedModel> = snapshot
        .items
        .iter()
        .filter(|item| item.enabled)
        .map(|item| ListedModel {
            id: item.id.clone(),
            provider: item.provider.clone(),
            meta: Some(item.clone()),
            combo: None,
        })
        .collect();

    for alias in &snapshot.aliases {
        if known_ids.contains(alias.alias.as_str()) {
            continue;
        }
        models.push(ListedModel {
            meta: index.resolve_one(&alias.target).map(without_display),
            id: alias.alias.clone(),
            provider: "rrouter".to_string(),
            combo: None,
        });
    }
    let alias_names: BTreeSet<&str> = snapshot
        .aliases
        .iter()
        .map(|alias| alias.alias.as_str())
        .collect();
    for combo in &combos {
        if alias_names.contains(combo.name.as_str()) {
            continue;
        }
        let metadata = combo_meta::combo_metadata(&index, combo);
        models.push(ListedModel {
            meta: metadata.legacy_meta(),
            id: combo.name.clone(),
            provider: "rrouter".to_string(),
            combo: Some(metadata),
        });
    }

    let created = crate::now_unix();
    let (data, groups) =
        grouped_models(&state, created, models, &caller, snapshot.layout.as_ref()).await;
    ok_json(json!({ "object": "list", "data": data, "groups": groups }))
}

fn without_display(mut meta: ModelItem) -> ModelItem {
    meta.display = None;
    meta
}

async fn grouped_models(
    state: &AppState,
    created: i64,
    models: Vec<ListedModel>,
    caller: &Caller,
    layout: Option<&rrouter_store::LayoutDocument>,
) -> (Vec<Value>, Vec<Value>) {
    let auto_include = layout.map(|layout| layout.auto_include_new).unwrap_or(true);
    let empty = Vec::new();
    let explicit_groups: &[rrouter_store::LayoutGroup] = layout
        .map(|layout| layout.groups.as_slice())
        .unwrap_or(&empty);
    let group_by_id: HashMap<&str, &rrouter_store::LayoutGroup> = explicit_groups
        .iter()
        .map(|group| (group.id.as_str(), group))
        .collect();
    let provider_groups: HashMap<&str, &str> = explicit_groups
        .iter()
        .filter_map(|group| group.provider.as_deref().map(|p| (p, group.id.as_str())))
        .collect();
    let denied: HashSet<&str> = explicit_groups
        .iter()
        .filter(|group| {
            !rrouter_store::LayoutDocument::allows(
                group,
                caller.key_id(),
                caller.team_id(),
                caller.owner_user_id(),
            )
        })
        .map(|group| group.id.as_str())
        .collect();
    let item_by_ref: HashMap<String, &rrouter_store::LayoutItem> = layout
        .map(|layout| {
            layout
                .items
                .iter()
                .map(|item| (format!("{}\0{}", item.provider, item.id), item))
                .collect()
        })
        .unwrap_or_default();

    let mut resolved: Vec<(String, String, String, u32)> = Vec::with_capacity(models.len());
    let mut used_groups: HashSet<String> = HashSet::new();
    let mut implicit: Vec<&str> = Vec::new();
    for model in &models {
        let id = &model.id;
        let provider = &model.provider;
        let item = item_by_ref.get(&format!("{provider}\0{id}"));
        if !item.map(|item| item.visible).unwrap_or(auto_include) {
            continue;
        }
        let group = item
            .and_then(|item| item.group.as_deref())
            .filter(|group| group_by_id.contains_key(group))
            .map(str::to_string)
            .or_else(|| {
                provider_groups
                    .get(provider.as_str())
                    .map(|id| (*id).to_string())
            })
            .unwrap_or_else(|| {
                let id = format!("provider:{provider}");
                if !implicit.contains(&provider.as_str()) {
                    implicit.push(provider.as_str());
                }
                id
            });
        if group_by_id
            .get(group.as_str())
            .is_some_and(|group| !group.visible)
        {
            continue;
        }
        if denied.contains(group.as_str()) {
            continue;
        }
        used_groups.insert(group.clone());
        let position = item
            .map(|item| {
                if item.visible {
                    item.position
                } else {
                    item.last_visible_position.unwrap_or(u32::MAX)
                }
            })
            .unwrap_or(u32::MAX);
        resolved.push((id.clone(), provider.clone(), group, position));
    }

    let mut group_order: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
    for group in explicit_groups {
        if !used_groups.contains(&group.id) {
            continue;
        }
        group_order.push((
            group.id.clone(),
            group.name.clone(),
            group.effective_slug().map(str::to_string),
            group.provider.clone(),
        ));
    }
    for provider in implicit {
        let id = format!("provider:{provider}");
        if !used_groups.contains(&id)
            || group_order
                .iter()
                .any(|(existing, _, _, _)| *existing == id)
        {
            continue;
        }
        let name = if provider == "rrouter" {
            "RRouter".to_string()
        } else {
            rrouter_auth::registry::get(provider)
                .map(|spec| spec.display.to_string())
                .unwrap_or_else(|| provider.to_string())
        };
        group_order.push((id, name, None, Some(provider.to_string())));
    }
    let index: HashMap<&str, usize> = group_order
        .iter()
        .enumerate()
        .map(|(index, (id, _, _, _))| (id.as_str(), index))
        .collect();

    resolved.sort_by(|a, b| {
        let a_index = index.get(a.2.as_str()).copied().unwrap_or(usize::MAX);
        let b_index = index.get(b.2.as_str()).copied().unwrap_or(usize::MAX);
        a_index
            .cmp(&b_index)
            .then(a.3.cmp(&b.3))
            .then(a.0.cmp(&b.0))
    });

    let groups: Vec<Value> = group_order
        .iter()
        .enumerate()
        .map(|(position, (id, name, slug, provider))| {
            json!({
                "id": id,
                "name": name,
                "slug": slug,
                "provider": provider,
                "position": position,
            })
        })
        .collect();
    let meta_by_ref: HashMap<(&str, &str), &ModelItem> = models
        .iter()
        .filter_map(|model| {
            model
                .meta
                .as_ref()
                .map(|meta| ((model.provider.as_str(), model.id.as_str()), meta))
        })
        .collect();
    let group_meta: HashMap<&str, (&str, Option<&str>, Option<&str>)> = group_order
        .iter()
        .map(|(id, name, slug, provider)| {
            (
                id.as_str(),
                (name.as_str(), slug.as_deref(), provider.as_deref()),
            )
        })
        .collect();
    let combo_by_ref: HashMap<(&str, &str), &ComboMetadata> = models
        .iter()
        .filter_map(|model| {
            model
                .combo
                .as_ref()
                .map(|combo| ((model.provider.as_str(), model.id.as_str()), combo))
        })
        .collect();
    let data = resolved
        .into_iter()
        .map(|(id, provider, group, _)| {
            let (canonical, bare) = if provider == "rrouter" {
                (id.clone(), None)
            } else {
                let (name, slug, source) = group_meta.get(group.as_str()).copied().unwrap_or((
                    provider.as_str(),
                    None,
                    Some(provider.as_str()),
                ));
                let code = state.provider_code(&provider);
                let qualifier = if source.is_some() {
                    code
                } else {
                    let prefix = slug.unwrap_or(name);
                    format!("{prefix}/{code}")
                };
                (format!("{qualifier}/{id}"), Some(id.clone()))
            };
            model_json(
                &canonical,
                bare.as_deref(),
                &provider,
                created,
                Some(&group),
                meta_by_ref.get(&(provider.as_str(), id.as_str())).copied(),
                combo_by_ref.get(&(provider.as_str(), id.as_str())).copied(),
            )
        })
        .collect();
    (data, groups)
}

fn model_json(
    id: &str,
    bare: Option<&str>,
    owned_by: &str,
    created: i64,
    group: Option<&str>,
    meta: Option<&ModelItem>,
    combo: Option<&ComboMetadata>,
) -> Value {
    let mut object = Map::new();
    object.insert("id".into(), Value::String(id.to_string()));
    if let Some(bare) = bare {
        object.insert("model".into(), Value::String(bare.to_string()));
    }
    object.insert("object".into(), Value::String("model".into()));
    object.insert("owned_by".into(), Value::String(owned_by.to_string()));
    object.insert("created".into(), Value::Number(created.into()));
    if let Some(group) = group {
        object.insert("group".into(), Value::String(group.to_string()));
    }
    if let Some(combo) = combo {
        object.insert("members".into(), combo.members_json());
        object.insert("aggregate".into(), combo.aggregate_json());
    }
    let Some(meta) = meta else {
        return Value::Object(object);
    };
    if let Some(name) = &meta.display {
        object.insert("name".into(), Value::String(name.clone()));
    }
    if let Some(context) = meta.context {
        object.insert("context_window".into(), Value::Number(context.into()));
        object.insert("context_length".into(), Value::Number(context.into()));
    }
    if let Some(max_output) = meta.max_output {
        object.insert("max_output_tokens".into(), Value::Number(max_output.into()));
        object.insert(
            "max_completion_tokens".into(),
            Value::Number(max_output.into()),
        );
    }
    let caps = meta.capabilities;
    let combo_unknown = combo.is_some_and(|combo| {
        combo
            .aggregate
            .as_ref()
            .is_none_or(|aggregate| aggregate.guaranteed_capabilities.is_none())
    });
    if !combo_unknown
        && (meta.context.is_some()
            || meta.max_output.is_some()
            || caps.vision
            || caps.pdf
            || caps.audio_input
            || caps.video_input
            || caps.image_output
            || caps.audio_output)
    {
        let mut input = vec!["text"];
        if caps.vision {
            input.push("image");
        }
        if caps.pdf {
            input.push("pdf");
        }
        if caps.audio_input {
            input.push("audio");
        }
        if caps.video_input {
            input.push("video");
        }
        let mut output = vec!["text"];
        if caps.image_output {
            output.push("image");
        }
        if caps.audio_output {
            output.push("audio");
        }
        object.insert("input_modalities".into(), json!(input));
        object.insert("output_modalities".into(), json!(output));
    }
    if !combo_unknown {
        let mut capabilities = Map::new();
        for (key, flag) in [
            ("vision", caps.vision),
            ("pdf", caps.pdf),
            ("audioInput", caps.audio_input),
            ("videoInput", caps.video_input),
            ("imageOutput", caps.image_output),
            ("audioOutput", caps.audio_output),
            ("search", caps.search),
            ("tools", caps.tools),
            ("reasoning", caps.reasoning),
        ] {
            capabilities.insert(key.into(), Value::Bool(flag));
        }
        if let Some(context) = meta.context {
            capabilities.insert("contextWindow".into(), Value::Number(context.into()));
        }
        if let Some(max_output) = meta.max_output {
            capabilities.insert("maxOutput".into(), Value::Number(max_output.into()));
        }
        if let Some(extra) = &meta.capabilities_extra {
            for (key, value) in extra {
                capabilities.insert(key.clone(), value.clone());
            }
        }
        object.insert("capabilities".into(), Value::Object(capabilities));
    }
    if let Some(effort) = &meta.effort {
        object.insert("effort".into(), effort.clone());
    }
    if let Some(reasoning) = &meta.reasoning {
        object.insert(
            "reasoning".into(),
            serde_json::to_value(reasoning).unwrap_or(Value::Null),
        );
    }
    if let Some(api) = &meta.api_capabilities {
        object.insert("api_capabilities".into(), api.clone());
    }
    if meta.deprecated {
        object.insert("deprecated".into(), Value::Bool(true));
    }
    Value::Object(object)
}

pub(crate) async fn get_model(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(reference): Path<String>,
) -> Response {
    let caller = match state.authenticate(&headers).await {
        Ok(caller) => caller,
        Err(e) => {
            return crate::error::error_response(Dialect::OpenAiChat, &e);
        }
    };
    let reference = reference.trim_start_matches('/');
    match routable_model(&state, reference, &caller).await {
        Ok(Some((owned_by, canonical, bare, meta, combo))) => ok_json(model_json(
            &canonical,
            bare.as_deref(),
            &owned_by,
            crate::now_unix(),
            None,
            meta.as_ref(),
            combo.as_ref(),
        )),
        Ok(None) => crate::error::error_response(
            Dialect::OpenAiChat,
            &Error::NotFound(format!(
                "model {reference} is not available to this key; GET /v1/models lists the \
                 models this key can use, and the model's provider must be connected in the \
                 dashboard"
            )),
        ),
        Err(e) => crate::error::error_response(Dialect::OpenAiChat, &e),
    }
}

type RoutedModel = (
    String,
    String,
    Option<String>,
    Option<ModelItem>,
    Option<ComboMetadata>,
);

async fn routable_model(
    state: &AppState,
    reference: &str,
    caller: &Caller,
) -> rrouter_core::Result<Option<RoutedModel>> {
    let grouped = match reference.split_once('/') {
        Some((head, rest)) if state.provider_by_ref(head).is_none() => {
            state.grouped_combo(reference, head, rest).await?
        }
        _ => None,
    };
    let reference = grouped.as_deref().unwrap_or(reference);
    let (provider, bare) = match reference.split_once('/') {
        Some((prefix, rest)) => match state.provider_by_ref(prefix) {
            Some(provider) => (Some(provider), rest),
            None => (None, reference),
        },
        _ => (None, reference),
    };
    let snapshot = RegistrySnapshot::load(state).await?;
    let index = snapshot.index();

    if let Some(alias) = snapshot
        .aliases
        .iter()
        .find(|alias| alias.alias == reference)
    {
        let meta = index.resolve_one(&alias.target).map(without_display);
        return Ok(Some((
            "rrouter".to_string(),
            reference.to_string(),
            None,
            meta,
            None,
        )));
    }
    if let Some(combo) = state
        .store
        .list_combos()
        .await?
        .iter()
        .find(|combo| combo.name == reference)
    {
        let metadata = combo_meta::combo_metadata(&index, combo);
        return Ok(Some((
            "rrouter".to_string(),
            reference.to_string(),
            None,
            metadata.legacy_meta(),
            Some(metadata),
        )));
    }

    if let Some(item) = snapshot.items.iter().find(|item| {
        item.enabled && item.id == bare && provider.as_deref().is_none_or(|p| item.provider == p)
    }) {
        return Ok(Some((
            item.provider.clone(),
            format!("{}/{}", item.provider, item.id),
            Some(item.id.clone()),
            Some(item.clone()),
            None,
        )));
    }

    if provider.is_none() {
        if let Some((head, rest)) = reference.split_once('/') {
            if let Some((segment, id)) = rest.split_once('/') {
                if !id.is_empty() {
                    if let Some(provider) = state.provider_by_ref(segment) {
                        if let Some(layout) = snapshot.layout.as_ref() {
                            if let Some((group, matched_by_name)) =
                                layout.resolve_group_prefix(head)
                            {
                                let slug = group.effective_slug().unwrap_or(&group.name);
                                if matched_by_name {
                                    crate::state::log_legacy_group_prefix_once(head, slug);
                                }
                                if !rrouter_store::LayoutDocument::allows(
                                    group,
                                    caller.key_id(),
                                    caller.team_id(),
                                    caller.owner_user_id(),
                                ) {
                                    return Ok(None);
                                }
                                let code = state.provider_code(&provider);
                                let canonical = format!("{slug}/{code}/{id}");
                                return Ok(snapshot
                                    .items
                                    .iter()
                                    .find(|item| {
                                        item.enabled && item.provider == provider && item.id == id
                                    })
                                    .map(|item| {
                                        (
                                            item.provider.clone(),
                                            canonical,
                                            Some(id.to_string()),
                                            Some(item.clone()),
                                            None,
                                        )
                                    }));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

pub(super) async fn list_aliases(State(state): State<Arc<AppState>>) -> Response {
    match state.store.list_aliases().await {
        Ok(aliases) => {
            let data: Vec<Value> = aliases
                .into_iter()
                .map(|a| json!({ "alias": a.alias, "target": a.target }))
                .collect();
            ok_json(json!({ "data": data }))
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn create_alias(State(state): State<Arc<AppState>>, body: Body) -> Response {
    upsert_alias(&state, body).await
}

pub(super) async fn update_alias(State(state): State<Arc<AppState>>, body: Body) -> Response {
    upsert_alias(&state, body).await
}

const ALIAS_FIELDS: &[&str] = &["alias", "target"];

const CUSTOM_MODEL_FIELDS: &[&str] = &[
    "provider",
    "id",
    "display",
    "context",
    "max_output",
    "capabilities",
    "cost",
];

const CUSTOM_MODEL_READ_ONLY_FIELDS: &[&str] = &[
    "ref",
    "reference",
    "also_matches",
    "code",
    "capabilities_extra",
    "effort",
    "api_capabilities",
    "reasoning",
    "source",
    "enabled",
    "available",
    "deprecated",
];

const CAPABILITY_FIELDS: &[&str] = &[
    "vision",
    "pdf",
    "audio_input",
    "video_input",
    "image_output",
    "audio_output",
    "tools",
    "reasoning",
    "search",
];

async fn upsert_alias(state: &AppState, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = refuse_create_fields(&value, &[ALIAS_FIELDS], ALIAS_FIELDS, "alias") {
        return admin_error(&e);
    }
    let (Some(alias), Some(target)) = (str_field(&value, "alias"), str_field(&value, "target"))
    else {
        return admin_error(&Error::BadRequest("alias and target are required".into()));
    };
    let existing = match state.store.alias_target(&alias).await {
        Ok(existing) => existing.is_some(),
        Err(e) => return admin_error(&e),
    };
    if !existing {
        match state.store.get_combo(&alias).await {
            Ok(Some(_)) => {
                return admin_error(&Error::BadRequest(format!(
                    "name {alias:?} is already a combo; a combo keeps the name and an alias must choose another"
                )))
            }
            Ok(None) => {}
            Err(e) => return admin_error(&e),
        }
    }
    let mut aliases = match state.store.list_aliases().await {
        Ok(list) => list,
        Err(e) => return admin_error(&e),
    };
    let combos = match state.store.list_combos().await {
        Ok(list) => list,
        Err(e) => return admin_error(&e),
    };
    aliases.retain(|item| item.alias != alias);
    aliases.push(rrouter_store::ModelAlias {
        alias: alias.clone(),
        target: target.clone(),
    });
    if let Err(e) = rrouter_router::validate_route_graph(&alias, &aliases, &combos) {
        return admin_error(&e);
    }
    match state.store.upsert_alias(&alias, &target).await {
        Ok(()) => {
            state.auth.preset_changed();
            ok_json(json!({ "alias": alias, "target": target }))
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn delete_alias(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
) -> Response {
    let alias = match alias_from_request(req).await {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    match state.store.delete_alias(&alias).await {
        Ok(true) => {
            state.auth.preset_changed();
            ok_json(json!({ "deleted": true, "alias": alias }))
        }
        Ok(false) => admin_error(&Error::NotFound(format!("alias {alias}"))),
        Err(e) => admin_error(&e),
    }
}

async fn alias_from_request(req: axum::extract::Request) -> Result<String, Box<Response>> {
    let query = req.uri().query().unwrap_or("");
    if let Some(alias) = query_param(query, "alias") {
        return Ok(alias);
    }
    let (_, body) = req.into_parts();
    let value = body_json(body).await?;
    str_field(&value, "alias")
        .ok_or_else(|| Box::new(admin_error(&Error::BadRequest("alias is required".into()))))
}

pub(super) async fn disable(
    State(state): State<Arc<AppState>>,
    Path(model): Path<String>,
) -> Response {
    set_disabled(&state, &model, true).await
}

pub(super) async fn enable(
    State(state): State<Arc<AppState>>,
    Path(model): Path<String>,
) -> Response {
    set_disabled(&state, &model, false).await
}

async fn set_disabled(state: &AppState, model: &str, disabled: bool) -> Response {
    match state.store.set_disabled(model, disabled).await {
        Ok(()) => ok_json(json!({ "model": model, "disabled": disabled })),
        Err(e) => admin_error(&e),
    }
}

struct LayoutGroupIndex<'a> {
    groups_by_id: HashMap<&'a str, &'a rrouter_store::LayoutGroup>,
    provider_groups: HashMap<&'a str, &'a rrouter_store::LayoutGroup>,
    item_groups: HashMap<(&'a str, &'a str), Option<&'a rrouter_store::LayoutGroup>>,
    has_provider_prefixed_free_group: bool,
}

impl<'a> LayoutGroupIndex<'a> {
    fn new(layout: &'a rrouter_store::LayoutDocument) -> Self {
        let mut groups_by_id: HashMap<&'a str, &'a rrouter_store::LayoutGroup> =
            HashMap::with_capacity(layout.groups.len());
        let mut provider_groups: HashMap<&'a str, &'a rrouter_store::LayoutGroup> = HashMap::new();
        let mut has_provider_prefixed_free_group = false;

        for group in &layout.groups {
            groups_by_id.entry(group.id.as_str()).or_insert(group);
            if let Some(provider) = group.provider.as_deref() {
                provider_groups.entry(provider).or_insert(group);
            } else if group.id.starts_with("provider:") {
                has_provider_prefixed_free_group = true;
            }
        }

        let mut item_groups: HashMap<(&'a str, &'a str), Option<&'a rrouter_store::LayoutGroup>> =
            HashMap::with_capacity(layout.items.len());
        for item in &layout.items {
            item_groups
                .entry((item.provider.as_str(), item.id.as_str()))
                .or_insert_with(|| {
                    item.group
                        .as_deref()
                        .and_then(|gid| groups_by_id.get(gid).copied())
                });
        }

        Self {
            groups_by_id,
            provider_groups,
            item_groups,
            has_provider_prefixed_free_group,
        }
    }

    fn free_group_for(&self, provider: &str, id: &str) -> Option<&'a rrouter_store::LayoutGroup> {
        let group = self
            .item_groups
            .get(&(provider, id))
            .copied()
            .flatten()
            .or_else(|| self.provider_groups.get(provider).copied())
            .or_else(|| {
                if self.has_provider_prefixed_free_group {
                    self.groups_by_id
                        .get(format!("provider:{provider}").as_str())
                        .copied()
                } else {
                    None
                }
            });
        group.filter(|g| g.provider.is_none())
    }
}

#[derive(Serialize)]
struct RegistryListItem<'a> {
    #[serde(flatten)]
    item: &'a ModelItem,
    reference: String,
    also_matches: Vec<String>,
}

#[derive(Serialize)]
struct RegistryListResponse<'a> {
    data: Vec<RegistryListItem<'a>>,
}

fn canonical_refs_for(
    item: &ModelItem,
    layout: Option<&LayoutGroupIndex<'_>>,
) -> (String, Vec<String>) {
    let free_group = layout.and_then(|index| index.free_group_for(&item.provider, &item.id));

    let mut candidates: Vec<String> = Vec::new();
    let canonical = if let Some(group) = free_group {
        let slug = group.effective_slug().unwrap_or(&group.name);
        let canonical = format!("{slug}/{}/{}", item.code, item.id);
        if item.code != item.provider {
            candidates.push(format!("{slug}/{}/{}", item.provider, item.id));
        }
        if group.name != slug {
            candidates.push(format!("{}/{}/{}", group.name, item.code, item.id));
            if item.code != item.provider {
                candidates.push(format!("{}/{}/{}", group.name, item.provider, item.id));
            }
        }
        if item.code != item.provider {
            candidates.push(format!("{}/{}", item.code, item.id));
        }
        candidates.push(format!("{}/{}", item.provider, item.id));
        candidates.push(item.id.clone());
        canonical
    } else {
        let canonical = format!("{}/{}", item.provider, item.id);
        if item.code != item.provider {
            candidates.push(format!("{}/{}", item.code, item.id));
        }
        candidates.push(item.id.clone());
        canonical
    };

    let mut also_matches: Vec<String> = Vec::with_capacity(candidates.len());
    for spelling in candidates {
        if spelling != canonical && !also_matches.contains(&spelling) {
            also_matches.push(spelling);
        }
    }
    (canonical, also_matches)
}

pub(super) async fn registry_count(State(state): State<Arc<AppState>>) -> Response {
    match models_registry::count(&state).await {
        Ok(count) => ok_json(json!({ "count": count })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn registry_list(State(state): State<Arc<AppState>>) -> Response {
    let layout = state
        .store
        .default_model_preset()
        .await
        .ok()
        .flatten()
        .map(|preset| preset.layout);
    let layout_index = layout.as_ref().map(LayoutGroupIndex::new);
    match models_registry::list(&state).await {
        Ok(items) => {
            let data: Vec<RegistryListItem<'_>> = items
                .iter()
                .map(|item| {
                    let (reference, also_matches) = canonical_refs_for(item, layout_index.as_ref());
                    RegistryListItem {
                        item,
                        reference,
                        also_matches,
                    }
                })
                .collect();
            ok_json(RegistryListResponse { data })
        }
        Err(e) => admin_error(&e),
    }
}

fn base_url_example(spec: &rrouter_auth::ProviderSpec) -> Option<String> {
    let (scheme, rest) = spec.base_url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    if host.is_empty() {
        return None;
    }
    let placeholder = spec.base_url_requires_override
        || rrouter_auth::manifest::is_placeholder_host(spec.base_url);
    if placeholder {
        let (_, tail) = host.split_once('.')?;
        return Some(format!("{scheme}://<resource>.{tail}"));
    }
    Some(format!("{scheme}://{host}"))
}

pub(super) async fn providers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let scope = match crate::routes::access::teams::reader_teams(&state, &headers).await {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(e) => return admin_error(&e),
    };
    let mut active: BTreeSet<String> = BTreeSet::new();
    let mut shared: BTreeSet<String> = BTreeSet::new();
    for conn in connections.into_iter().filter(|conn| {
        conn.is_active && crate::routes::access::teams::connection_in_scope(conn, &scope)
    }) {
        if conn.team_id.is_none() {
            shared.insert(conn.provider.clone());
        }
        active.insert(conn.provider);
    }
    let mut data: Vec<Value> = rrouter_auth::all()
        .map(|spec| {
            let (currency, usd_rate) = state.provider_currency(spec.id);
            json!({
                "currency": currency,
                "usd_rate": usd_rate,
                "id": spec.id,
                "display": spec.display,
                "kind": match spec.kind {
                    rrouter_auth::ProviderKind::OAuth => "oauth",
                    rrouter_auth::ProviderKind::ApiKey => "api_key",
                    rrouter_auth::ProviderKind::Local => "local",
                },
                "has_connection": active.contains(spec.id),
                "scope": if shared.contains(spec.id) {
                    "global"
                } else if active.contains(spec.id) {
                    "team"
                } else {
                    "none"
                },
                "listed": provider_catalog::can_list(spec.id),
                "code": state.provider_code(spec.id),
                "custom": false,
                "dialect": spec.default_dialect.as_str(),
                "compaction": match spec.id {
                    "openai" => Some("openai_responses"),
                    "anthropic" | "claude" => Some("anthropic_messages"),
                    _ => None,
                },
                "requires_base_url_override": spec.base_url_requires_override,
                "base_url_example": base_url_example(spec),
            })
        })
        .collect();
    let customs: Vec<_> = state
        .providers
        .read()
        .map(|catalog| catalog.customs().cloned().collect())
        .unwrap_or_default();
    for profile in customs {
        let has_connection = active.contains(&profile.provider);
        data.push(json!({
            "currency": profile.currency,
            "usd_rate": profile.usd_rate,
            "id": profile.provider,
            "display": profile.display,
            "kind": "api_key",
            "has_connection": has_connection,
            "scope": if shared.contains(&profile.provider) {
                "global"
            } else if has_connection {
                "team"
            } else {
                "none"
            },
            "listed": true,
            "code": state.provider_code(&profile.provider),
            "custom": true,
            "dialect": profile.dialect,
            "compaction": null,
            "requires_base_url_override": false,
            "base_url": profile.base_url,
            "base_url_example": profile.base_url,
        }));
    }
    data.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    ok_json(json!({ "data": data }))
}

pub(super) async fn sync(State(state): State<Arc<AppState>>) -> Response {
    match models_registry::sync(&state).await {
        Ok((models, providers, synced_at)) => ok_json(json!({
            "ok": true,
            "models": models,
            "providers": providers,
            "synced_at": synced_at,
        })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn sync_status() -> Response {
    let status = models_registry::last_sync();
    ok_json(json!({
        "ok": true,
        "models": status.models,
        "providers": status.providers,
        "synced_at": status.synced_at,
        "interval_secs": status.interval_secs,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FetchPlan {
    All,
    Connection(Uuid),
    Provider(String),
    Invalid(&'static str),
}

fn fetch_plan(value: &Value) -> FetchPlan {
    if value.is_null() || value.as_object().is_some_and(Map::is_empty) {
        return FetchPlan::All;
    }
    if value.get("all").and_then(Value::as_bool).unwrap_or(false) {
        return FetchPlan::All;
    }
    if let Some(raw) = str_field(value, "connection_id") {
        return Uuid::parse_str(&raw).map_or(
            FetchPlan::Invalid("connection_id must be a uuid"),
            FetchPlan::Connection,
        );
    }
    match str_field(value, "provider").as_deref() {
        Some("all") => FetchPlan::All,
        Some(provider) => FetchPlan::Provider(provider.to_string()),
        None => FetchPlan::Invalid("send all: true, a provider, or a connection_id"),
    }
}

pub(super) async fn fetch(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    match fetch_plan(&value) {
        FetchPlan::All => ok_json(models_registry::refresh_all(&state).await),
        FetchPlan::Connection(id) => {
            let conn = match state.store.get_connection(id).await {
                Ok(Some(conn)) => conn,
                Ok(None) => return admin_error(&Error::NotFound(format!("connection {id}"))),
                Err(e) => return admin_error(&e),
            };
            match models_registry::fetch_connection(&state, &conn).await {
                Ok(report) => ok_json(report),
                Err(e) => admin_error(&e),
            }
        }
        FetchPlan::Provider(provider) => {
            let conn = match models_registry::connection_for_provider(&state, &provider).await {
                Ok(conn) => conn,
                Err(e) => return admin_error(&e),
            };
            match models_registry::fetch_connection(&state, &conn).await {
                Ok(report) => ok_json(report),
                Err(e) => admin_error(&e),
            }
        }
        FetchPlan::Invalid(message) => admin_error(&Error::BadRequest(message.into())),
    }
}

fn check_custom_model(value: &Value) -> Result<(), Error> {
    refuse_create_fields(
        value,
        &[CUSTOM_MODEL_FIELDS, CUSTOM_MODEL_READ_ONLY_FIELDS],
        CUSTOM_MODEL_FIELDS,
        "custom model",
    )?;
    let Some(capabilities) = value.get("capabilities").filter(|raw| raw.is_object()) else {
        return Ok(());
    };
    let Some(field) = unknown_field(capabilities, &[CAPABILITY_FIELDS]) else {
        return Ok(());
    };
    Err(Error::BadRequest(format!(
        "capabilities.{field} is not a model capability, so no model was created; remove it or check the spelling. Capabilities accept {}",
        CAPABILITY_FIELDS.join(", ")
    )))
}

pub(super) async fn custom(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    if let Err(e) = check_custom_model(&value) {
        return admin_error(&e);
    }
    let (Some(provider), Some(id)) = (str_field(&value, "provider"), str_field(&value, "id"))
    else {
        return admin_error(&Error::BadRequest("provider and id are required".into()));
    };
    let id = rrouter_store::canonical_name(&id);
    if id.is_empty() {
        return admin_error(&Error::BadRequest(
            "model id is empty once normalised".into(),
        ));
    }
    let row = ModelRow {
        provider: provider.clone(),
        model: id.clone(),
        display: str_field(&value, "display"),
        context: u32_field(&value, "context"),
        max_output: u32_field(&value, "max_output"),
        caps: capabilities_from(&value),
        cost: value.get("cost").cloned().filter(|c| c.is_object()),
        source: SOURCE_CUSTOM.to_string(),
        updated_at: 0,
    };
    if let Err(e) = state.store.upsert_model(&row).await {
        return admin_error(&e);
    }
    match models_registry::item(&state, &provider, &id).await {
        Ok(Some(item)) => ok_json(item),
        Ok(None) => admin_error(&Error::Store(format!(
            "custom row {provider}/{id} vanished"
        ))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn delete_custom(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let param = |key: &str| {
        query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    };
    let (Some(provider), Some(id)) = (param("provider"), param("id")) else {
        return admin_error(&Error::BadRequest("provider and id are required".into()));
    };
    match state.store.delete_model(&provider, &id).await {
        Ok(true) => ok_json(json!({ "deleted": true })),
        Ok(false) => admin_error(&Error::NotFound(format!("custom model {provider}/{id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn test(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let Some(model) = str_field(&value, "model") else {
        return admin_error(&Error::BadRequest("model is required".into()));
    };
    let started = Instant::now();
    let mut request = ChatRequest::new(model.clone());
    request.messages.push(Message::text(Role::User, "ping"));
    request.max_tokens = Some(16);
    let result = match rrouter_translate::build_request(Dialect::OpenAiChat, &request, false) {
        Ok(probe) => crate::proxy::complete(&state, Dialect::OpenAiChat, &probe).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(response) => ok_json(json!({
            "ok": true,
            "status": 200,
            "latency_ms": elapsed_ms(started),
            "model": model,
            "reply": reply_text(&response),
        })),
        Err(e) => test_failure(&e, started),
    }
}

fn test_failure(error: &Error, started: Instant) -> Response {
    ok_json(json!({
        "ok": false,
        "status": error.status(),
        "latency_ms": elapsed_ms(started),
        "error": error.to_string(),
    }))
}

fn elapsed_ms(started: Instant) -> u32 {
    started.elapsed().as_millis().min(u32::MAX as u128) as u32
}

fn reply_text(response: &ChatResponse) -> String {
    response
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn capabilities_from(value: &Value) -> Value {
    let mut caps = Map::new();
    let Some(given) = value.get("capabilities").and_then(Value::as_object) else {
        return Value::Object(caps);
    };
    for key in CAPABILITY_FIELDS {
        if let Some(flag) = given.get(*key).and_then(Value::as_bool) {
            caps.insert((*key).to_string(), Value::Bool(flag));
        }
    }
    Value::Object(caps)
}

fn u32_field(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_shapes::Capabilities;

    #[test]
    fn fetch_dispatch_reads_all_flag_provider_and_connection_id() {
        assert_eq!(fetch_plan(&Value::Null), FetchPlan::All);
        assert_eq!(fetch_plan(&json!({})), FetchPlan::All);
        assert_eq!(fetch_plan(&json!({"all": true})), FetchPlan::All);
        assert_eq!(fetch_plan(&json!({"provider": "all"})), FetchPlan::All);
        assert_eq!(
            fetch_plan(&json!({"provider": " claude "})),
            FetchPlan::Provider("claude".to_string())
        );
        let id = Uuid::new_v4();
        assert_eq!(
            fetch_plan(&json!({"connection_id": id.to_string()})),
            FetchPlan::Connection(id)
        );
        assert_eq!(
            fetch_plan(&json!({"connection_id": "not-a-uuid"})),
            FetchPlan::Invalid("connection_id must be a uuid")
        );
        assert!(matches!(
            fetch_plan(&json!({"unrelated": 1})),
            FetchPlan::Invalid(_)
        ));
        assert_eq!(
            fetch_plan(&json!({"connection_id": id.to_string(), "all": false})),
            FetchPlan::Connection(id),
            "an explicit connection wins over the all flag being off"
        );
    }

    #[test]
    fn canonical_refs_index_matches_layout_document_edge_cases() {
        let layout = rrouter_store::LayoutDocument {
            schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
            auto_include_new: true,
            groups: vec![
                rrouter_store::LayoutGroup {
                    id: "g-free-1".into(),
                    name: "Fast Tier".into(),
                    slug: Some("fast".into()),
                    provider: None,
                    visible: true,
                    access: None,
                },
                rrouter_store::LayoutGroup {
                    id: "g-free-1".into(),
                    name: "Shadow Duplicate".into(),
                    slug: Some("shadow".into()),
                    provider: None,
                    visible: true,
                    access: None,
                },
                rrouter_store::LayoutGroup {
                    id: "g-free-2".into(),
                    name: "Pro Tier".into(),
                    slug: Some("pro".into()),
                    provider: None,
                    visible: true,
                    access: None,
                },
                rrouter_store::LayoutGroup {
                    id: "provider:openai".into(),
                    name: "OpenAI".into(),
                    slug: None,
                    provider: Some("openai".into()),
                    visible: true,
                    access: None,
                },
            ],
            items: vec![
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-valid".into(),
                    group: Some("g-free-1".into()),
                    position: 0,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-valid".into(),
                    group: Some("g-free-2".into()),
                    position: 1,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-missing-first".into(),
                    group: Some("does-not-exist".into()),
                    position: 2,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-missing-first".into(),
                    group: Some("g-free-2".into()),
                    position: 3,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-none-first".into(),
                    group: None,
                    position: 4,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "dup-none-first".into(),
                    group: Some("g-free-2".into()),
                    position: 5,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
                rrouter_store::LayoutItem {
                    provider: "openai".into(),
                    id: "provider-bound".into(),
                    group: Some("provider:openai".into()),
                    position: 6,
                    visible: true,
                    last_visible_position: None,
                    hidden_at: None,
                },
            ],
        };

        let index = LayoutGroupIndex::new(&layout);
        let make_item = |provider: &str, code: &str, id: &str| ModelItem {
            reference: format!("{provider}/{id}"),
            provider: provider.into(),
            code: code.into(),
            id: id.into(),
            display: None,
            context: None,
            max_output: None,
            capabilities: Capabilities::default(),
            capabilities_extra: None,
            effort: None,
            api_capabilities: None,
            reasoning: None,
            cost: None,
            source: models_registry::SOURCE_CATALOG.into(),
            enabled: true,
            available: true,
            deprecated: false,
        };

        let cases = vec![
            make_item("openai", "oai", "dup-valid"),
            make_item("openai", "oai", "dup-missing-first"),
            make_item("openai", "oai", "dup-none-first"),
            make_item("openai", "oai", "provider-bound"),
            make_item("openai", "oai", "unlisted-model"),
            make_item("anthropic", "ant", "claude-sonnet-4"),
        ];

        for item in &cases {
            let expected_group = {
                let gid = layout.group_id_for(&item.provider, &item.id);
                layout.group_by_id(&gid).filter(|g| g.provider.is_none())
            };
            let indexed_group = index.free_group_for(&item.provider, &item.id);
            assert_eq!(
                indexed_group.map(|g| (&g.id, &g.name, &g.slug)),
                expected_group.map(|g| (&g.id, &g.name, &g.slug)),
                "group mismatch for {}/{}",
                item.provider,
                item.id
            );

            let (reference, also_matches) = canonical_refs_for(item, Some(&index));
            if item.id == "dup-valid" {
                assert_eq!(reference, "fast/oai/dup-valid");
                assert!(also_matches.contains(&"fast/openai/dup-valid".to_string()));
                assert!(also_matches.contains(&"Fast Tier/oai/dup-valid".to_string()));
            } else {
                assert_eq!(reference, format!("{}/{}", item.provider, item.id));
            }
        }
    }
}
