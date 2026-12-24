use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use rrouter_core::{Dialect, Error, Result};
use rrouter_store::{AccountQuota, AccountQuotaState, Connection, ConnectionScope, Store};
use uuid::Uuid;

use crate::candidate::{Candidate, CapacityHints, Plan, RouteStep};
use crate::capabilities::capabilities;
use crate::catalog::Catalog;
use crate::free_mode::{
    is_anonymous_connection, supports_anonymous_free, FreeRotation, ANONYMOUS_CONNECTION,
    SOURCE_PUBLIC_CATALOG,
};
use crate::policy::{candidate_allowed, DataCollection, ProviderPolicy, ProviderSort};

fn provider_dialect(provider: &str) -> Dialect {
    rrouter_auth::registry::get(provider).map_or(Dialect::OpenAiChat, |spec| spec.default_dialect)
}

fn stored_dialect(name: &str) -> Option<Dialect> {
    match name {
        "openai" | "openai_chat" => Some(Dialect::OpenAiChat),
        "anthropic" | "anthropic_messages" => Some(Dialect::AnthropicMessages),
        _ => None,
    }
}

#[derive(Default)]
struct RuntimeProviders {
    dialects: HashMap<String, Dialect>,
    codes: HashMap<String, String>,
    custom: std::collections::HashSet<String>,
}

impl RuntimeProviders {
    fn from_profiles(profiles: &[rrouter_store::ProviderProfile]) -> Self {
        let mut out = Self::default();
        for profile in profiles {
            out.codes
                .insert(profile.code.clone(), profile.provider.clone());
            if profile.display.is_some() {
                out.custom.insert(profile.provider.clone());
                if let Some(dialect) = profile.dialect.as_deref().and_then(stored_dialect) {
                    out.dialects.insert(profile.provider.clone(), dialect);
                }
            }
        }
        out
    }

    fn id(&self, segment: &str) -> Option<String> {
        if is_registered_provider(segment) || self.custom.contains(segment) {
            return Some(segment.to_string());
        }
        self.codes.get(segment).cloned()
    }

    fn dialect(&self, provider: &str) -> Dialect {
        self.dialects
            .get(provider)
            .copied()
            .unwrap_or_else(|| provider_dialect(provider))
    }
}

fn is_registered_provider(id: &str) -> bool {
    rrouter_auth::registry::get(id).is_some()
}

const COMBO_PREFIX: &str = "combo:";

const FREE_REF: &str = "free";
const FREE_PREFIX: &str = "free:";
const FREE_MODEL_PREFIX: &str = "free/";

pub const MAX_RESOLUTION_DEPTH: usize = 8;

const DEFAULT_FREE_ATTEMPTS: usize = 8;

const MAX_FREE_ATTEMPTS: u64 = 64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum FreePrefer {
    #[default]
    Spread,
    Cheapest,
}

#[derive(Debug, Clone)]
struct FreeKnobs {
    enabled: bool,
    prefer: FreePrefer,
    max_attempts: usize,
    per_account_rpm: Option<u32>,
    models: Vec<String>,
    disabled_models: HashSet<String>,
    unusable_models: HashSet<String>,
    probes: HashMap<String, (bool, u32)>,
}

impl Default for FreeKnobs {
    fn default() -> Self {
        Self {
            enabled: false,
            prefer: FreePrefer::Spread,
            max_attempts: DEFAULT_FREE_ATTEMPTS,
            per_account_rpm: None,
            models: Vec::new(),
            disabled_models: HashSet::new(),
            unusable_models: HashSet::new(),
            probes: HashMap::new(),
        }
    }
}

impl FreeKnobs {
    fn from_routing(routing: Option<&serde_json::Value>, default_enabled: bool) -> Self {
        let mut knobs = Self {
            enabled: default_enabled,
            ..Self::default()
        };
        let Some(routing) = routing else {
            return knobs;
        };
        if let Some(enabled) = routing.get("enabled").and_then(serde_json::Value::as_bool) {
            knobs.enabled = enabled;
        }
        if let Some(prefer) = routing.get("prefer").and_then(serde_json::Value::as_str) {
            knobs.prefer = match prefer {
                "cheapest" => FreePrefer::Cheapest,
                _ => FreePrefer::Spread,
            };
        }
        if let Some(max) = routing
            .get("max_attempts")
            .and_then(serde_json::Value::as_u64)
        {
            knobs.max_attempts = max.clamp(1, MAX_FREE_ATTEMPTS) as usize;
        }
        knobs.per_account_rpm = routing
            .get("per_account_rpm")
            .and_then(serde_json::Value::as_u64)
            .and_then(|rpm| u32::try_from(rpm).ok())
            .filter(|rpm| *rpm > 0);
        knobs.models = routing
            .get("models")
            .and_then(serde_json::Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(disabled) = routing
            .get("disabled_models")
            .and_then(serde_json::Value::as_array)
        {
            for item in disabled.iter().filter_map(serde_json::Value::as_str) {
                let item = item.trim();
                if !item.is_empty() {
                    knobs.disabled_models.insert(item.to_string());
                }
            }
        }
        if let Some(unusable) = routing
            .get("unusable_models")
            .and_then(serde_json::Value::as_array)
        {
            for item in unusable.iter().filter_map(serde_json::Value::as_str) {
                let item = item.trim();
                if !item.is_empty() {
                    knobs.unusable_models.insert(item.to_string());
                }
            }
        }
        if let Some(probes) = routing.get("probes").and_then(serde_json::Value::as_object) {
            for (key, value) in probes {
                if let Some(ok) = value.get("ok").and_then(serde_json::Value::as_bool) {
                    let latency = value
                        .get("latency_ms")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|ms| u32::try_from(ms).ok())
                        .unwrap_or(u32::MAX);
                    knobs.probes.insert(key.clone(), (ok, latency));
                }
            }
        }
        knobs
    }

    fn is_disabled(&self, provider: &str, model: &str) -> bool {
        self.disabled_models
            .contains(&format!("{provider}/{model}"))
            || self.disabled_models.contains(model)
    }

    fn is_unusable(&self, provider: &str, model: &str) -> bool {
        self.unusable_models
            .contains(&format!("{provider}/{model}"))
            || self.unusable_models.contains(model)
    }

    fn probe_rank(&self, provider: &str, model: &str) -> (u8, u32) {
        match self.probes.get(&format!("{provider}/{model}")) {
            Some((true, latency)) => (0, *latency),
            None => (1, u32::MAX),
            Some((false, latency)) => (2, *latency),
        }
    }
}

#[derive(Debug, Clone)]
struct FreeTarget {
    provider: String,
    model: String,
    public_catalog: bool,
}

struct FreePlan {
    targets: Vec<FreeTarget>,
    knobs: FreeKnobs,
}

#[derive(Debug, Clone)]
struct ResolvedTarget {
    provider: String,
    model: String,
    explicit: bool,
    free: bool,
    public_catalog: bool,
}

struct ResolutionState {
    route: Vec<RouteStep>,
    dispatched: String,
    free_knobs: Option<FreeKnobs>,
    free_targets: Vec<FreeTarget>,
    top_combo_start: Option<usize>,
    top_combo_assigned: bool,
    visited: Vec<String>,
    skipped_members: Vec<String>,
    unresolved_members: usize,
}

fn is_free_ref(entry: &str) -> bool {
    entry == FREE_REF || entry.starts_with(FREE_PREFIX) || entry.starts_with(FREE_MODEL_PREFIX)
}

fn has_explicit_routing_prefix(entry: &str) -> bool {
    entry.starts_with(FREE_PREFIX)
        || entry.starts_with(FREE_MODEL_PREFIX)
        || entry.starts_with(COMBO_PREFIX)
}

pub fn validate_route_graph(
    start: &str,
    aliases: &[rrouter_store::ModelAlias],
    combos: &[rrouter_store::Combo],
) -> Result<()> {
    let mut visited = Vec::new();
    validate_route_node(start, aliases, combos, 0, &mut visited)
}

fn validate_route_node(
    entry: &str,
    aliases: &[rrouter_store::ModelAlias],
    combos: &[rrouter_store::Combo],
    depth: usize,
    visited: &mut Vec<String>,
) -> Result<()> {
    if is_free_ref(entry) {
        return Ok(());
    }
    if let Some(alias) = aliases.iter().find(|a| a.alias == entry) {
        if visited.iter().any(|seen| seen == &alias.alias) {
            return Ok(());
        }
        if depth >= MAX_RESOLUTION_DEPTH {
            let mut path = visited.clone();
            path.push(alias.alias.clone());
            return Err(Error::BadRequest(format!(
                "route resolution exceeded maximum depth of {MAX_RESOLUTION_DEPTH} hops: {}",
                path.join(" -> ")
            )));
        }
        visited.push(alias.alias.clone());
        let result = validate_route_node(&alias.target, aliases, combos, depth + 1, visited);
        visited.pop();
        return result;
    }
    let combo_name = entry.strip_prefix(COMBO_PREFIX).unwrap_or(entry);
    if let Some(combo) = combos.iter().find(|c| c.name == combo_name) {
        if visited.iter().any(|seen| seen == &combo.name) {
            return Ok(());
        }
        if depth >= MAX_RESOLUTION_DEPTH {
            let mut path = visited.clone();
            path.push(combo.name.clone());
            return Err(Error::BadRequest(format!(
                "route resolution exceeded maximum depth of {MAX_RESOLUTION_DEPTH} hops: {}",
                path.join(" -> ")
            )));
        }
        visited.push(combo.name.clone());
        for member in &combo.models {
            if let Err(err) = validate_route_node(member, aliases, combos, depth + 1, visited) {
                visited.pop();
                return Err(err);
            }
        }
        if combo.strategy == rrouter_store::ComboStrategy::Smart {
            if let Some(router) = combo.router_model.as_deref() {
                if let Err(err) = validate_route_node(router, aliases, combos, depth + 1, visited) {
                    visited.pop();
                    return Err(err);
                }
            }
        }
        visited.pop();
    }
    Ok(())
}

const NO_ROUTE_HELP: &str = "; check the spelling, list the models this key can use with \
                             GET /v1/models, or connect the model's provider in the dashboard";

fn no_route(model: &str, detail: impl Into<String>) -> Error {
    Error::NoRoute {
        model: model.to_string(),
        detail: detail.into(),
    }
}

fn model_matches(provider: &str, model_id: &str, wanted: &str) -> bool {
    model_id == wanted
        || wanted
            .strip_prefix(provider)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| rest == model_id)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Strategy {
    #[default]
    Priority,
    Weighted,
    LeastLatency,
    LeastBusy,
    UsageBased,
    Cheapest,
}

impl Strategy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "priority" => Some(Self::Priority),
            "weighted" => Some(Self::Weighted),
            "least_latency" => Some(Self::LeastLatency),
            "least_busy" => Some(Self::LeastBusy),
            "usage_based" => Some(Self::UsageBased),
            "cheapest" => Some(Self::Cheapest),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Priority => "priority",
            Self::Weighted => "weighted",
            Self::LeastLatency => "least_latency",
            Self::LeastBusy => "least_busy",
            Self::UsageBased => "usage_based",
            Self::Cheapest => "cheapest",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanaryRule {
    pub model: String,
    pub provider: String,
    pub percent: u8,
}

impl CanaryRule {
    pub fn as_wire(&self) -> String {
        format!("{}={}:{}", self.model, self.provider, self.percent)
    }
}

impl std::fmt::Display for CanaryRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_wire())
    }
}

pub fn canary_seed(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn canary_selected(rule: &CanaryRule, seed: u64) -> bool {
    if rule.percent == 0 {
        return false;
    }
    let mut material = Vec::with_capacity(rule.model.len() + rule.provider.len() + 9);
    material.extend_from_slice(rule.model.as_bytes());
    material.push(0);
    material.extend_from_slice(rule.provider.as_bytes());
    material.push(0);
    material.extend_from_slice(&seed.to_le_bytes());
    (canary_seed(&material) % 100) < u64::from(rule.percent)
}

fn canary_first(candidates: &mut [Candidate], provider: &str) {
    let mut start = 0;
    while start < candidates.len() {
        let priority = candidates[start].priority;
        let mut end = start;
        while end < candidates.len() && candidates[end].priority == priority {
            end += 1;
        }
        let group = &mut candidates[start..end];
        group.sort_by_key(|candidate| candidate.provider != provider);
        start = end;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PlanRequest<'a> {
    pub model: &'a str,
    pub stream: bool,
    pub affinity: Option<u64>,
    pub strategy: Strategy,
    pub policy: Option<&'a ProviderPolicy>,
    pub allowed_models: Option<&'a [String]>,
    pub team_id: Option<Uuid>,
    pub canary: Option<&'a CanaryRule>,
    pub canary_seed: u64,
    pub combo_start: Option<usize>,
    pub default_group: Option<&'a str>,
}

impl<'a> PlanRequest<'a> {
    pub fn new(model: &'a str) -> Self {
        Self {
            model,
            stream: false,
            affinity: None,
            strategy: Strategy::default(),
            policy: None,
            allowed_models: None,
            team_id: None,
            canary: None,
            canary_seed: 0,
            combo_start: None,
            default_group: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextFit<'a> {
    pub prompt_tokens: u64,
    pub max_tokens: Option<u64>,
    pub models: &'a [String],
}

pub const CONTEXT_LENGTH_EXCEEDED: &str = "context_length_exceeded";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextLengthExceeded {
    pub prompt_tokens: u64,
    pub max_tokens: u64,
    pub required: u64,
    pub largest_window: u32,
    pub largest_model: String,
}

impl ContextLengthExceeded {
    pub fn error(&self) -> Error {
        Error::BadRequest(self.to_string())
    }
}

impl std::fmt::Display for ContextLengthExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{CONTEXT_LENGTH_EXCEEDED}: the prompt is about {} tokens plus {} requested output              tokens ({} tokens total), which no eligible candidate can fit; the largest known              window is {} tokens ({})",
            self.prompt_tokens, self.max_tokens, self.required, self.largest_window,
            self.largest_model
        )
    }
}

pub fn request_models(body: &serde_json::Value) -> Result<Vec<String>> {
    let Some(value) = body.get("models") else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err(Error::BadRequest(
            "models must be an array of model ids".to_string(),
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(Error::BadRequest(
                "models must contain only model ids".to_string(),
            ));
        };
        let text = text.trim();
        if !text.is_empty() && !out.iter().any(|seen: &String| seen == text) {
            out.push(text.to_string());
        }
    }
    Ok(out)
}

pub fn requested_max_tokens(body: &serde_json::Value) -> Option<u64> {
    ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .iter()
        .find_map(|key| body.get(*key).and_then(serde_json::Value::as_u64))
        .filter(|tokens| *tokens > 0)
}

pub fn estimate_prompt_tokens(body: &serde_json::Value) -> u64 {
    ["system", "messages", "tools", "tool_choice", "prompt"]
        .iter()
        .filter_map(|key| body.get(*key))
        .map(json_chars)
        .sum::<u64>()
        .div_ceil(4)
}

fn json_chars(value: &serde_json::Value) -> u64 {
    match value {
        serde_json::Value::String(text) => text.chars().count() as u64,
        serde_json::Value::Array(items) => items.iter().map(json_chars).sum(),
        serde_json::Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| key.chars().count() as u64 + json_chars(value))
            .sum(),
        serde_json::Value::Number(number) => number.to_string().len() as u64,
        serde_json::Value::Bool(_) => 1,
        serde_json::Value::Null => 0,
    }
}

pub async fn context_windows(store: &Store) -> Result<HashMap<(String, String), u32>> {
    let mut out = HashMap::new();
    for row in store.list_models().await? {
        if let Some(window) = row.context.filter(|window| *window > 0) {
            out.insert((row.provider, row.model), window);
        }
    }
    Ok(out)
}

pub fn retain_by_context(
    plan: &mut Plan,
    windows: &HashMap<(String, String), u32>,
    prompt_tokens: u64,
    max_tokens: u64,
) -> std::result::Result<(), ContextLengthExceeded> {
    let required = prompt_tokens + max_tokens;
    if required == 0 || windows.is_empty() {
        return Ok(());
    }
    let mut largest: Option<(u32, String)> = None;
    let mut keep: Vec<Candidate> = Vec::with_capacity(plan.candidates.len());
    for candidate in plan.candidates.drain(..) {
        match windows.get(&(candidate.provider.clone(), candidate.model.clone())) {
            Some(window) if u64::from(*window) < required => {
                if largest.as_ref().is_none_or(|(best, _)| *window > *best) {
                    largest = Some((
                        *window,
                        format!("{}/{}", candidate.provider, candidate.model),
                    ));
                }
            }
            _ => keep.push(candidate),
        }
    }
    plan.candidates = keep;
    if !plan.candidates.is_empty() {
        return Ok(());
    }
    let (largest_window, largest_model) = largest.unwrap_or_default();
    Err(ContextLengthExceeded {
        prompt_tokens,
        max_tokens,
        required,
        largest_window,
        largest_model,
    })
}

const CONFIG_ENTRIES_MAX: usize = 2048;

type Costs = HashMap<(String, String), Arc<Vec<rrouter_store::ModelCost>>>;

type Caps = HashMap<(String, String), Option<Arc<serde_json::Value>>>;

#[derive(Default)]
struct ConfigCache {
    snapshot: Mutex<Option<Arc<ConfigSnapshot>>>,
    loads: AtomicU64,
    hits: AtomicU64,
}

impl ConfigCache {
    fn current(&self) -> Option<Arc<ConfigSnapshot>> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn store(&self, snapshot: Arc<ConfigSnapshot>) {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(snapshot);
    }
}

pub struct ConfigSnapshot {
    generation: u64,
    aliases: Vec<rrouter_store::ModelAlias>,
    disabled: Vec<String>,
    account_quotas: Vec<AccountQuota>,
    providers: RuntimeProviders,
    connections: RwLock<HashMap<Option<Uuid>, Arc<Vec<Connection>>>>,
    combos: RwLock<HashMap<String, Option<Arc<rrouter_store::Combo>>>>,
    groups: RwLock<Option<Arc<Vec<rrouter_store::LayoutGroup>>>>,
    active_accounts: RwLock<Option<Arc<HashMap<String, usize>>>>,
    costs: RwLock<Costs>,
    caps: RwLock<Caps>,
    quota_states: Mutex<Option<(Instant, Arc<Vec<AccountQuotaState>>)>>,
}

fn cost_key(model: &str, providers: &[&str]) -> (String, String) {
    (model.to_string(), providers.join("\u{0}"))
}

fn insert_bounded<K: std::hash::Hash + Eq, V>(map: &mut HashMap<K, V>, key: K, value: V) {
    if map.len() >= CONFIG_ENTRIES_MAX && !map.contains_key(&key) {
        return;
    }
    map.insert(key, value);
}

impl ConfigSnapshot {
    fn new(
        generation: u64,
        aliases: Vec<rrouter_store::ModelAlias>,
        disabled: Vec<String>,
        account_quotas: Vec<AccountQuota>,
        profiles: &[rrouter_store::ProviderProfile],
    ) -> Self {
        Self {
            generation,
            aliases,
            disabled,
            account_quotas,
            providers: RuntimeProviders::from_profiles(profiles),
            connections: RwLock::new(HashMap::new()),
            combos: RwLock::new(HashMap::new()),
            groups: RwLock::new(None),
            active_accounts: RwLock::new(None),
            costs: RwLock::new(HashMap::new()),
            caps: RwLock::new(HashMap::new()),
            quota_states: Mutex::new(None),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn aliases(&self) -> &[rrouter_store::ModelAlias] {
        &self.aliases
    }

    pub fn alias_target(&self, alias: &str) -> Option<&str> {
        self.aliases
            .iter()
            .find(|row| row.alias == alias)
            .map(|row| row.target.as_str())
    }

    pub fn disabled(&self) -> &[String] {
        &self.disabled
    }

    pub fn account_quotas(&self) -> &[AccountQuota] {
        &self.account_quotas
    }

    async fn quota_states(
        &self,
        store: &Store,
        loads: &AtomicU64,
    ) -> Result<Arc<Vec<AccountQuotaState>>> {
        if self.account_quotas.is_empty() {
            return Ok(Arc::new(Vec::new()));
        }
        {
            let guard = self
                .quota_states
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some((loaded_at, states)) = guard.as_ref() {
                if loaded_at.elapsed() < QUOTA_USAGE_MAX_AGE {
                    return Ok(Arc::clone(states));
                }
            }
        }
        let loaded = Arc::new(store.account_quota_states_for(&self.account_quotas).await?);
        loads.fetch_add(1, Ordering::Relaxed);
        *self
            .quota_states
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some((Instant::now(), Arc::clone(&loaded)));
        Ok(loaded)
    }

    pub async fn connections(
        &self,
        store: &Store,
        team: Option<Uuid>,
    ) -> Result<Arc<Vec<Connection>>> {
        if let Some(cached) = self
            .connections
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&team)
        {
            return Ok(Arc::clone(cached));
        }
        let loaded = Arc::new(
            store
                .list_connections_scoped(ConnectionScope::for_team(team), None)
                .await?,
        );
        insert_bounded(
            &mut self
                .connections
                .write()
                .unwrap_or_else(|poison| poison.into_inner()),
            team,
            Arc::clone(&loaded),
        );
        Ok(loaded)
    }

    pub async fn active_accounts(&self, store: &Store) -> Arc<HashMap<String, usize>> {
        if let Some(counts) = self
            .active_accounts
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
        {
            return counts;
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for conn in store.list_connections(None).await.unwrap_or_default() {
            if conn.is_active {
                *counts.entry(conn.provider).or_insert(0) += 1;
            }
        }
        let loaded = Arc::new(counts);
        *self
            .active_accounts
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::clone(&loaded));
        loaded
    }

    pub async fn model_groups(
        &self,
        store: &Store,
    ) -> Result<Arc<Vec<rrouter_store::LayoutGroup>>> {
        if let Some(groups) = self
            .groups
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
        {
            return Ok(groups);
        }
        let loaded = Arc::new(
            store
                .default_model_preset()
                .await?
                .map(|preset| preset.layout.groups)
                .unwrap_or_default(),
        );
        *self
            .groups
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    pub async fn combo(
        &self,
        store: &Store,
        name: &str,
    ) -> Result<Option<Arc<rrouter_store::Combo>>> {
        if let Some(cached) = self
            .combos
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(name)
        {
            return Ok(cached.clone());
        }
        let loaded = store.get_combo(name).await?.map(Arc::new);
        insert_bounded(
            &mut self
                .combos
                .write()
                .unwrap_or_else(|poison| poison.into_inner()),
            name.to_string(),
            loaded.clone(),
        );
        Ok(loaded)
    }

    pub async fn costs(
        &self,
        store: &Store,
        model: &str,
        providers: &[&str],
    ) -> Result<Arc<Vec<rrouter_store::ModelCost>>> {
        let key = cost_key(model, providers);
        if let Some(cached) = self
            .costs
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
        {
            return Ok(Arc::clone(cached));
        }
        let loaded = Arc::new(store.model_costs(model, providers).await?);
        insert_bounded(
            &mut self
                .costs
                .write()
                .unwrap_or_else(|poison| poison.into_inner()),
            key,
            Arc::clone(&loaded),
        );
        Ok(loaded)
    }

    pub async fn caps(
        &self,
        store: &Store,
        provider: &str,
        model: &str,
    ) -> Result<Option<Arc<serde_json::Value>>> {
        let key = (provider.to_string(), model.to_string());
        if let Some(cached) = self
            .caps
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&key)
        {
            return Ok(cached.clone());
        }
        let loaded = store.model_caps(provider, model).await?.map(Arc::new);
        insert_bounded(
            &mut self
                .caps
                .write()
                .unwrap_or_else(|poison| poison.into_inner()),
            key,
            loaded.clone(),
        );
        Ok(loaded)
    }
}

pub const DEFAULT_LEASE_TTL_SECS: u64 = 300;

pub const DEFAULT_LEASE_MAX_ENTRIES: usize = 4096;

pub const DEFAULT_HEADROOM_HYSTERESIS_DELTA: f64 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeaseConfig {
    pub ttl_secs: u64,
    pub max_entries: usize,
    pub headroom_hysteresis_delta: f64,
}

impl Default for LeaseConfig {
    fn default() -> Self {
        Self {
            ttl_secs: DEFAULT_LEASE_TTL_SECS,
            max_entries: DEFAULT_LEASE_MAX_ENTRIES,
            headroom_hysteresis_delta: DEFAULT_HEADROOM_HYSTERESIS_DELTA,
        }
    }
}

impl LeaseConfig {
    pub fn sanitized(self) -> Self {
        let headroom_hysteresis_delta = if self.headroom_hysteresis_delta.is_finite() {
            self.headroom_hysteresis_delta.clamp(0.0, 1.0)
        } else {
            DEFAULT_HEADROOM_HYSTERESIS_DELTA
        };
        Self {
            ttl_secs: self.ttl_secs,
            max_entries: self.max_entries.max(1),
            headroom_hysteresis_delta,
        }
    }
}

struct AtomicLeaseConfig {
    ttl_secs: AtomicU64,
    max_entries: AtomicUsize,
    headroom_hysteresis_bits: AtomicU64,
}

impl AtomicLeaseConfig {
    fn new(config: LeaseConfig) -> Self {
        let config = config.sanitized();
        Self {
            ttl_secs: AtomicU64::new(config.ttl_secs),
            max_entries: AtomicUsize::new(config.max_entries),
            headroom_hysteresis_bits: AtomicU64::new(config.headroom_hysteresis_delta.to_bits()),
        }
    }

    fn load(&self) -> LeaseConfig {
        LeaseConfig {
            ttl_secs: self.ttl_secs.load(Ordering::Relaxed),
            max_entries: self.max_entries.load(Ordering::Relaxed),
            headroom_hysteresis_delta: f64::from_bits(
                self.headroom_hysteresis_bits.load(Ordering::Relaxed),
            ),
        }
    }

    fn store(&self, config: LeaseConfig) {
        let config = config.sanitized();
        self.ttl_secs.store(config.ttl_secs, Ordering::Relaxed);
        self.max_entries
            .store(config.max_entries, Ordering::Relaxed);
        self.headroom_hysteresis_bits.store(
            config.headroom_hysteresis_delta.to_bits(),
            Ordering::Relaxed,
        );
    }
}

struct LeaseEntry<V> {
    value: V,
    inserted_at: Instant,
    expires_at: Instant,
}

struct LeaseTable<K, V> {
    entries: RwLock<HashMap<K, LeaseEntry<V>>>,
}

impl<K, V> Default for LeaseTable<K, V> {
    fn default() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }
}

impl<K: Eq + Hash + Clone, V: Copy> LeaseTable<K, V> {
    fn get(&self, key: &K) -> Option<V> {
        let now = Instant::now();
        let entries = self.entries.read().unwrap_or_else(|p| p.into_inner());
        entries
            .get(key)
            .filter(|entry| now < entry.expires_at)
            .map(|entry| entry.value)
    }

    fn insert_with_ttl(&self, key: K, value: V, ttl: Duration, max_entries: usize) {
        if ttl.is_zero() || max_entries == 0 {
            return;
        }
        let now = Instant::now();
        let expires_at = now.checked_add(ttl).unwrap_or(now);
        let mut entries = self.entries.write().unwrap_or_else(|p| p.into_inner());
        if entries.len() >= max_entries && !entries.contains_key(&key) {
            entries.retain(|_, entry| now < entry.expires_at);
            while entries.len() >= max_entries {
                let oldest = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.inserted_at)
                    .map(|(oldest_key, _)| oldest_key.clone());
                match oldest {
                    Some(oldest_key) => {
                        entries.remove(&oldest_key);
                    }
                    None => break,
                }
            }
        }
        entries.insert(
            key,
            LeaseEntry {
                value,
                inserted_at: now,
                expires_at,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.read().unwrap_or_else(|p| p.into_inner()).len()
    }
}

fn lease_scope(model: &str, team_id: Option<Uuid>) -> String {
    match team_id {
        Some(team) => format!("{team}:{model}"),
        None => model.to_string(),
    }
}

type ProviderListCache =
    RwLock<HashMap<String, (u64, Option<Arc<rrouter_store::ProviderModelList>>)>>;

pub struct Planner {
    cursor: AtomicU64,
    free: FreeRotation,
    busy: Arc<Busy>,
    windows: Arc<WindowsCache>,
    config: Arc<ConfigCache>,
    plan_calls: AtomicU64,
    quota_loads: AtomicU64,
    lease_config: AtomicLeaseConfig,
    leases: LeaseTable<(u64, String), Uuid>,
    combo_leases: LeaseTable<(u64, String), usize>,
    list_generation: AtomicU64,
    provider_lists: ProviderListCache,
}

#[derive(Debug, Default)]
struct Busy {
    counts: Mutex<HashMap<Uuid, u32>>,
}

impl Busy {
    fn enter(self: &Arc<Self>, connection: Uuid) -> BusyGuard {
        let mut counts = self.counts.lock().unwrap_or_else(|p| p.into_inner());
        *counts.entry(connection).or_insert(0) += 1;
        BusyGuard {
            busy: Arc::clone(self),
            connection,
        }
    }

    fn snapshot(&self) -> HashMap<Uuid, u32> {
        self.counts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

pub struct BusyGuard {
    busy: Arc<Busy>,
    connection: Uuid,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let mut counts = self.busy.counts.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = counts.get_mut(&self.connection) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.connection);
            }
        }
    }
}

type Windows = Arc<HashMap<(String, String), u32>>;

type CachedWindows = Option<(u64, Instant, Windows)>;

#[derive(Debug, Default)]
struct WindowsCache {
    generation: AtomicU64,
    loads: AtomicU64,
    cached: Mutex<CachedWindows>,
}

impl Default for Planner {
    fn default() -> Self {
        Self::new()
    }
}

impl Planner {
    pub fn new() -> Self {
        Self {
            cursor: AtomicU64::new(0),
            free: FreeRotation::new(),
            busy: Arc::new(Busy::default()),
            windows: Arc::new(WindowsCache::default()),
            config: Arc::new(ConfigCache::default()),
            plan_calls: AtomicU64::new(0),
            quota_loads: AtomicU64::new(0),
            lease_config: AtomicLeaseConfig::new(LeaseConfig::default()),
            leases: LeaseTable::default(),
            combo_leases: LeaseTable::default(),
            list_generation: AtomicU64::new(0),
            provider_lists: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_free_rotation(free: FreeRotation) -> Self {
        Self {
            cursor: AtomicU64::new(0),
            free,
            busy: Arc::new(Busy::default()),
            windows: Arc::new(WindowsCache::default()),
            config: Arc::new(ConfigCache::default()),
            plan_calls: AtomicU64::new(0),
            quota_loads: AtomicU64::new(0),
            lease_config: AtomicLeaseConfig::new(LeaseConfig::default()),
            leases: LeaseTable::default(),
            combo_leases: LeaseTable::default(),
            list_generation: AtomicU64::new(0),
            provider_lists: RwLock::new(HashMap::new()),
        }
    }

    pub fn set_lease_config(&self, config: LeaseConfig) {
        self.lease_config.store(config);
    }

    pub fn lease_config(&self) -> LeaseConfig {
        self.lease_config.load()
    }

    pub fn record_lease(
        &self,
        affinity: u64,
        model: &str,
        team_id: Option<Uuid>,
        connection: Uuid,
    ) {
        if is_anonymous_connection(connection) {
            return;
        }
        let cfg = self.lease_config.load();
        if cfg.ttl_secs == 0 {
            return;
        }
        self.leases.insert_with_ttl(
            (affinity, lease_scope(model, team_id)),
            connection,
            Duration::from_secs(cfg.ttl_secs),
            cfg.max_entries,
        );
    }

    pub fn lookup_lease(&self, affinity: u64, model: &str, team_id: Option<Uuid>) -> Option<Uuid> {
        let cfg = self.lease_config.load();
        if cfg.ttl_secs == 0 {
            return None;
        }
        self.leases.get(&(affinity, lease_scope(model, team_id)))
    }

    pub fn record_combo_lease(&self, affinity: u64, combo_name: &str, index: usize) {
        let cfg = self.lease_config.load();
        if cfg.ttl_secs == 0 {
            return;
        }
        self.combo_leases.insert_with_ttl(
            (affinity, combo_name.to_string()),
            index,
            Duration::from_secs(cfg.ttl_secs),
            cfg.max_entries,
        );
    }

    pub fn lookup_combo_lease(&self, affinity: u64, combo_name: &str) -> Option<usize> {
        let cfg = self.lease_config.load();
        if cfg.ttl_secs == 0 {
            return None;
        }
        self.combo_leases.get(&(affinity, combo_name.to_string()))
    }

    pub fn enter_busy(&self, connection: Uuid) -> BusyGuard {
        self.busy.enter(connection)
    }

    async fn provider_list(
        &self,
        store: &Store,
        provider: &str,
    ) -> Option<Arc<rrouter_store::ProviderModelList>> {
        let generation = self.list_generation.load(Ordering::Acquire);
        if let Some((cached, list)) = self
            .provider_lists
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(provider)
            .cloned()
        {
            if cached == generation {
                return list;
            }
        }
        let loaded = match store.provider_model_list(provider).await {
            Ok(list) => list.map(Arc::new),
            Err(_) => return None,
        };
        insert_bounded(
            &mut self
                .provider_lists
                .write()
                .unwrap_or_else(|poison| poison.into_inner()),
            provider.to_string(),
            (generation, loaded.clone()),
        );
        loaded
    }

    async fn member_listings(
        &self,
        catalog: &Catalog,
        store: &Store,
        config: &ConfigSnapshot,
        lookup: &(dyn Fn(&str) -> Option<String> + Sync),
        members: &[String],
    ) -> Vec<MemberListing> {
        let groups = config.model_groups(store).await.unwrap_or_default();
        let accounts = config.active_accounts(store).await;
        let mut out = Vec::with_capacity(members.len());
        for member in members {
            let Some((provider, model)) = member_provider_model(lookup, &groups, member) else {
                out.push(MemberListing {
                    provider: None,
                    model: None,
                    state: MemberListingState::Unknown,
                });
                continue;
            };
            let active = accounts.get(&provider).copied().unwrap_or(0);
            let state = if active == 1 {
                let list = self.provider_list(store, &provider).await;
                member_listing_state(list.as_deref(), catalog, &provider, &model)
            } else {
                MemberListingState::Unknown
            };
            out.push(MemberListing {
                provider: Some(provider),
                model: Some(model),
                state,
            });
        }
        out
    }

    pub async fn combo_listings(
        &self,
        catalog: &Catalog,
        store: &Store,
        lookup: &(dyn Fn(&str) -> Option<String> + Sync),
        members: &[String],
    ) -> Option<Vec<MemberListing>> {
        let config = self.config(store).await.ok()?;
        Some(
            self.member_listings(catalog, store, &config, lookup, members)
                .await,
        )
    }

    pub fn invalidate_models(&self) {
        self.list_generation.fetch_add(1, Ordering::Release);
        self.windows.generation.fetch_add(1, Ordering::Relaxed);
        let mut cached = self
            .windows
            .cached
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *cached = None;
    }

    pub fn windows_loads(&self) -> u64 {
        self.windows.loads.load(Ordering::Relaxed)
    }

    async fn cached_context_windows(&self, store: &Store) -> Result<Windows> {
        let generation = self.windows.generation.load(Ordering::Relaxed);
        {
            let cached = self
                .windows
                .cached
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some((at, loaded_at, windows)) = cached.as_ref() {
                if *at == generation && loaded_at.elapsed() < WINDOWS_MAX_AGE {
                    return Ok(Arc::clone(windows));
                }
            }
        }
        let loaded = Arc::new(context_windows(store).await?);
        self.windows.loads.fetch_add(1, Ordering::Relaxed);
        let mut cached = self
            .windows
            .cached
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *cached = Some((generation, Instant::now(), Arc::clone(&loaded)));
        Ok(loaded)
    }

    pub fn free_rotation(&self) -> &FreeRotation {
        &self.free
    }

    pub fn config_loads(&self) -> u64 {
        self.config.loads.load(Ordering::Relaxed)
    }

    pub fn config_hits(&self) -> u64 {
        self.config.hits.load(Ordering::Relaxed)
    }

    pub fn plan_calls(&self) -> u64 {
        self.plan_calls.load(Ordering::Relaxed)
    }

    pub fn quota_loads(&self) -> u64 {
        self.quota_loads.load(Ordering::Relaxed)
    }

    pub async fn config(&self, store: &Store) -> Result<Arc<ConfigSnapshot>> {
        let generation = store.config_generation();
        if let Some(current) = self.config.current() {
            if current.generation == generation {
                self.config.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(current);
            }
        }
        let loaded = Arc::new(ConfigSnapshot::new(
            generation,
            store.list_aliases().await?,
            store.disabled_models().await?,
            store.account_quotas().await?,
            &store.list_provider_profiles().await?,
        ));
        self.config.store(Arc::clone(&loaded));
        self.config.loads.fetch_add(1, Ordering::Relaxed);
        Ok(loaded)
    }

    pub async fn plan(
        &self,
        catalog: &Catalog,
        store: &Store,
        req: PlanRequest<'_>,
    ) -> Result<Plan> {
        self.plan_with_capacity(catalog, store, req, None, 0.0)
            .await
    }

    pub async fn plan_with_capacity(
        &self,
        catalog: &Catalog,
        store: &Store,
        req: PlanRequest<'_>,
        capacity: Option<&CapacityHints>,
        reserve_percent: f64,
    ) -> Result<Plan> {
        self.plan_calls.fetch_add(1, Ordering::Relaxed);
        let model = req.model;
        let stream = req.stream;
        let affinity = req.affinity;
        let strategy = req.strategy;
        let team = req.team_id;
        let config = self.config(store).await?;
        let connections = config.connections(store, team).await?;
        let aliases = config.aliases();
        let disabled = config.disabled();
        let providers = &config.providers;

        if let Some(team) = team {
            if connections.is_empty() {
                return Err(Error::NoRoute {
                    model: model.to_string(),
                    detail: format!(
                        "team {team} owns no provider accounts; a team-scoped key is routed \
                         only to that team's connections and shared instance-wide accounts \
                         are not eligible"
                    ),
                });
            }
        }

        let mut state = ResolutionState {
            route: Vec::new(),
            dispatched: model.to_string(),
            free_knobs: None,
            free_targets: Vec::new(),
            top_combo_start: req.combo_start,
            top_combo_assigned: false,
            visited: Vec::new(),
            skipped_members: Vec::new(),
            unresolved_members: 0,
        };
        let targets = self
            .resolve_ref(
                catalog,
                store,
                &config,
                &connections,
                model,
                aliases,
                providers,
                req.default_group,
                0,
                &mut state,
            )
            .await?;
        let route = state.route;
        let dispatched = state.dispatched;
        if targets.is_empty() {
            if !state.skipped_members.is_empty() {
                let listed: Vec<String> = state
                    .skipped_members
                    .iter()
                    .map(|member| format!("{member} (no longer in the provider's model list)"))
                    .collect();
                let unresolved = match state.unresolved_members {
                    0 => String::new(),
                    1 => " and one other member could not be resolved; the name is wrong, or no \
                         connected provider offers it"
                        .to_string(),
                    count => format!(
                        " and {count} other members could not be resolved; those names are wrong, \
                         or no connected provider offers them"
                    ),
                };
                return Err(Error::NoRoute {
                    model: model.to_string(),
                    detail: format!(
                        "no member of this combo can be used: {}{unresolved}; no request was sent. \
                         Refresh the provider's models, or edit the combo and choose another model",
                        listed.join(", ")
                    ),
                });
            }
            let trail = route_summary(&route);
            return Err(Error::NoRoute {
                model: model.to_string(),
                detail: match trail {
                    Some(trail) => format!(
                        "no connected provider offers a model with this name and no alias or \
                         combo resolves it (resolved through {trail}){NO_ROUTE_HELP}"
                    ),
                    None => format!(
                        "no connected provider offers a model with this name and no alias or \
                         combo resolves it{NO_ROUTE_HELP}"
                    ),
                },
            });
        }

        let active: Vec<&Connection> = connections.iter().filter(|c| c.is_active).collect();

        let mut expanded: Vec<ResolvedTarget> = Vec::with_capacity(targets.len());
        for target in targets {
            if target.explicit || target.free || catalog.is_known(&target.model) {
                expanded.push(target);
                continue;
            }
            let mut seen_providers: Vec<&str> = Vec::with_capacity(active.len());
            for conn in &active {
                if !seen_providers.contains(&conn.provider.as_str()) {
                    seen_providers.push(conn.provider.as_str());
                }
            }
            expanded.extend(seen_providers.into_iter().map(|p| ResolvedTarget {
                provider: p.to_string(),
                model: target.model.clone(),
                explicit: false,
                free: false,
                public_catalog: false,
            }));
        }
        let targets = expanded;
        let disabled: std::collections::HashSet<&str> =
            disabled.iter().map(String::as_str).collect();

        let mut seen_pairs: Vec<(&str, &str, bool, bool)> = Vec::with_capacity(targets.len());
        for target in &targets {
            if let Some(existing) = seen_pairs.iter_mut().find(|(p, m, f, _)| {
                *p == target.provider.as_str() && *m == target.model.as_str() && *f == target.free
            }) {
                existing.3 |= target.public_catalog;
            } else {
                seen_pairs.push((
                    target.provider.as_str(),
                    target.model.as_str(),
                    target.free,
                    target.public_catalog,
                ));
            }
        }

        let mut excluded: Vec<String> = Vec::new();
        let mut admitted: Vec<(&str, &str, bool, bool)> = Vec::with_capacity(seen_pairs.len());
        for (provider, model_id, is_free, is_public_catalog) in seen_pairs {
            if let Some(reason) =
                policy_reason(store, &config, req.policy, provider, model_id).await
            {
                excluded.push(reason);
                continue;
            }
            if let Some(allowed) = req.allowed_models {
                if !candidate_allowed(allowed, provider, model_id) {
                    excluded.push(format!(
                        "{provider}/{model_id} is outside the key's allowed_models"
                    ));
                    continue;
                }
            }
            admitted.push((provider, model_id, is_free, is_public_catalog));
        }
        if admitted.is_empty() {
            if req.allowed_models.is_some() {
                return Err(Error::Forbidden {
                    code: "model_not_allowed",
                    message: format!(
                        "model {model} is not allowed by this key's allowed_models after \
                         provider expansion ({})",
                        summarize(&excluded)
                    ),
                });
            }
            return Err(Error::NoRoute {
                model: model.to_string(),
                detail: if excluded.is_empty() {
                    format!("no connected provider offers a model with this name{NO_ROUTE_HELP}")
                } else {
                    format!(
                        "every provider that could serve it was excluded by request policy \
                         ({}); check the key's allowed models and the request's provider policy",
                        summarize(&excluded)
                    )
                },
            });
        }
        let seen_pairs = admitted;

        let seen_pairs = if seen_pairs
            .iter()
            .any(|(provider, _, is_free, _)| !*is_free && *provider == "opencode-go")
        {
            let free_rows = store.list_free_models().await?;
            let mut filtered = Vec::with_capacity(seen_pairs.len());
            let mut zen_only_rejected: Vec<String> = Vec::new();
            for (provider, model_id, is_free, is_public_catalog) in seen_pairs {
                if !is_free && provider == "opencode-go" {
                    let is_zen_free = free_rows.iter().any(|row| {
                        row.provider == "opencode"
                            && row.model == model_id
                            && row.free
                            && row.source == SOURCE_PUBLIC_CATALOG
                    });
                    let is_go_free = free_rows.iter().any(|row| {
                        row.provider == "opencode-go" && row.model == model_id && row.free
                    });
                    if is_zen_free && !is_go_free {
                        zen_only_rejected.push(format!(
                            "{model_id} is a free OpenCode model served on opencode \
                             (/inference/openai/v1), not opencode-go; use free/{model_id} or \
                             opencode/{model_id}"
                        ));
                        continue;
                    }
                }
                filtered.push((provider, model_id, is_free, is_public_catalog));
            }
            if filtered.is_empty() && !zen_only_rejected.is_empty() {
                return Err(Error::NoRoute {
                    model: model.to_string(),
                    detail: summarize(&zen_only_rejected),
                });
            }
            filtered
        } else {
            seen_pairs
        };

        let latencies = match strategy {
            Strategy::LeastLatency => store.connection_latencies().await?,
            _ => HashMap::new(),
        };
        let usage = match strategy {
            Strategy::UsageBased => {
                let since = now_unix() - USAGE_WINDOW_SECS;
                store
                    .account_usage_by_connection(Some(since))
                    .await?
                    .into_iter()
                    .map(|(connection, usage)| (connection, usage.tokens))
                    .collect()
            }
            _ => HashMap::new(),
        };
        let busy = self.busy.snapshot();
        let mut candidates = Vec::with_capacity(active.len());
        let mut free_keys: HashSet<(String, String, Uuid)> = HashSet::new();
        let offset = affinity.unwrap_or_else(|| self.next_offset());
        let target_count = seen_pairs.len();
        let all_free = !seen_pairs.is_empty() && seen_pairs.iter().all(|(_, _, f, _)| *f);
        let default_rpm = state
            .free_knobs
            .as_ref()
            .and_then(|knobs| knobs.per_account_rpm);
        for &(provider, model_id, free_accounts, public_catalog) in &seen_pairs {
            if disabled.contains(model_id) {
                continue;
            }
            let is_public_free = free_accounts && public_catalog;
            let mut matching: Vec<&Connection> = active
                .iter()
                .copied()
                .filter(|c| c.provider == provider && (!free_accounts || c.credentials.free_mode))
                .collect();
            let mut normal_public: Vec<&Connection> = if is_public_free {
                active
                    .iter()
                    .copied()
                    .filter(|c| c.provider == provider && !c.credentials.free_mode)
                    .collect()
            } else {
                Vec::new()
            };
            if matching.is_empty() && normal_public.is_empty() {
                if is_public_free && supports_anonymous_free(provider) {
                    free_keys.insert((
                        provider.to_string(),
                        model_id.to_string(),
                        ANONYMOUS_CONNECTION,
                    ));
                    candidates.push(Candidate {
                        provider: provider.to_string(),
                        model: model_id.to_string(),
                        connection: ANONYMOUS_CONNECTION,
                        priority: i32::MAX,
                        dialect: providers.dialect(provider),
                    });
                }
                continue;
            }
            let order_group = |list: &mut Vec<&Connection>| {
                list.sort_by_key(|c| c.priority);
                let mut group_start = 0;
                while group_start < list.len() {
                    let priority = list[group_start].priority;
                    let mut group_end = group_start;
                    while group_end < list.len() && list[group_end].priority == priority {
                        group_end += 1;
                    }
                    let group = &mut list[group_start..group_end];
                    if free_accounts {
                        free_order(group, &self.free, default_rpm);
                    } else {
                        match strategy {
                            Strategy::Priority | Strategy::Cheapest => match affinity {
                                Some(key) => rendezvous_order(group, key, false),
                                None => rotate(group, offset),
                            },
                            Strategy::Weighted => match affinity {
                                Some(key) => rendezvous_order(group, key, true),
                                None => weighted_order(group, offset),
                            },
                            Strategy::LeastLatency => latency_order(group, &latencies),
                            Strategy::LeastBusy => busy_order(group, &busy),
                            Strategy::UsageBased => usage_order(group, &usage),
                        }
                    }
                    group_start = group_end;
                }
            };
            order_group(&mut matching);
            order_group(&mut normal_public);
            for conn in matching.into_iter().chain(normal_public) {
                if free_accounts {
                    free_keys.insert((provider.to_string(), model_id.to_string(), conn.id));
                }
                candidates.push(Candidate {
                    provider: provider.to_string(),
                    model: model_id.to_string(),
                    connection: conn.id,
                    priority: conn.priority,
                    dialect: providers.dialect(provider),
                });
            }
        }

        let price_first = if all_free {
            state
                .free_knobs
                .as_ref()
                .is_some_and(|knobs| knobs.prefer == FreePrefer::Cheapest)
        } else {
            strategy == Strategy::Cheapest
        };
        if price_first {
            candidates = cheapest_order(store, &config, candidates).await;
        }

        if candidates.is_empty() {
            let policy_note = if excluded.is_empty() {
                String::new()
            } else {
                format!("; excluded by request policy: {}", summarize(&excluded))
            };
            let via = route_summary(&route).map(|trail| format!(" (resolved through {trail})"));
            let via = via.as_deref().unwrap_or("");
            let detail = if all_free && !state.free_targets.is_empty() {
                let resolved: Vec<String> = state
                    .free_targets
                    .iter()
                    .map(|target| format!("{}/{}", target.provider, target.model))
                    .collect();
                format!(
                    "free mode resolved {} discovered free model(s) but none has an active \
                     free-mode account left ({}); activate a free-mode account for those \
                     providers or run discovery again{policy_note}",
                    resolved.len(),
                    summarize(&resolved)
                )
            } else if let Some(team) = team {
                let resolved: Vec<String> = seen_pairs
                    .iter()
                    .map(|(provider, model_id, _, _)| format!("{provider}/{model_id}"))
                    .collect();
                format!(
                    "team {team} has no eligible connection for {model}: resolved to {} \
                     (a team-scoped key is routed only to that team's accounts, never to \
                     shared instance-wide ones){policy_note}{via}",
                    summarize(&resolved)
                )
            } else if excluded.is_empty() {
                format!(
                    "{target_count} provider/model target(s) matched but none has an active \
                     connection; connect or re-enable an account for it in the dashboard{via}",
                )
            } else {
                format!(
                    "{target_count} provider/model target(s) matched, none with an active \
                     connection; excluded by request policy: {}; check the key's allowed models \
                     and the request's provider policy{via}",
                    summarize(&excluded)
                )
            };
            return Err(Error::NoRoute {
                model: model.to_string(),
                detail,
            });
        }

        let mut utilization: HashMap<Uuid, f64> = HashMap::new();
        if !config.account_quotas().is_empty() {
            let quotas = config.quota_states(store, &self.quota_loads).await?;
            let now = now_unix();
            let mut exhausted: Vec<Uuid> = Vec::new();
            let mut wait: Option<u64> = None;
            for state in quotas.iter() {
                utilization.insert(state.quota.connection_id, quota_utilization(state));
                if !state.exhausted {
                    continue;
                }
                exhausted.push(state.quota.connection_id);
                let reset = state
                    .resets_at
                    .map(|reset| (reset - now).max(1) as u64)
                    .unwrap_or(60);
                wait = Some(wait.map_or(reset, |seen| seen.min(reset)));
            }
            if !exhausted.is_empty() {
                let planned = candidates.len();
                candidates.retain(|c| !exhausted.contains(&c.connection));
                if candidates.is_empty() && planned > 0 {
                    let wait = wait.unwrap_or(60);
                    return Err(Error::Limited {
                        code: "quota_exhausted",
                        message: format!(
                            "every account for {model} is over its quota; the first resets in {wait}s",
                        ),
                        retry_after_secs: wait,
                    });
                }
            }
        }
        if let Some(hints) = capacity.filter(|hints| !hints.is_empty()) {
            let reserve = reserve_percent.clamp(0.0, 100.0);
            if reserve > 0.0 {
                let healthy = candidates
                    .iter()
                    .filter(|candidate| {
                        hints
                            .used_percent(candidate.connection)
                            .is_none_or(|used| used < reserve)
                    })
                    .count();
                if healthy > 0 && healthy < candidates.len() {
                    candidates.retain(|candidate| {
                        hints
                            .used_percent(candidate.connection)
                            .is_none_or(|used| used < reserve)
                    });
                }
                for (connection, hint) in hints.iter() {
                    let slot = utilization.entry(connection).or_insert(0.0);
                    *slot = slot.max(hint.used_percent / 100.0);
                }
            }
        }
        let leased = if all_free {
            match &state.free_knobs {
                Some(knobs) if knobs.prefer == FreePrefer::Spread => None,
                Some(knobs) => affinity
                    .and_then(|aff| self.lookup_lease(aff, &dispatched, team))
                    .filter(|id| {
                        let rpm = connections
                            .iter()
                            .find(|c| c.id == *id)
                            .and_then(|c| c.credentials.free_rpm)
                            .or(knobs.per_account_rpm);
                        self.free.admit(*id, rpm)
                    }),
                None => affinity.and_then(|aff| self.lookup_lease(aff, &dispatched, team)),
            }
        } else {
            affinity.and_then(|aff| self.lookup_lease(aff, &dispatched, team))
        };
        if let Some(leased_id) = leased {
            promote_leased(&mut candidates, leased_id);
        }
        if !utilization.is_empty() {
            let reserve_threshold =
                (reserve_percent > 0.0).then(|| reserve_percent.clamp(0.0, 100.0) / 100.0);
            let hysteresis = self.lease_config.load().headroom_hysteresis_delta;
            headroom_order(
                &mut candidates,
                &utilization,
                leased,
                reserve_threshold,
                hysteresis,
            );
        }

        if let Some(rule) = req.canary {
            if rule.model == model && canary_selected(rule, req.canary_seed) {
                canary_first(&mut candidates, &rule.provider);
            }
        }

        if let Some(policy) = req.policy {
            if let Some(sort) = policy.sort {
                candidates = sort_candidates(store, &config, candidates, sort).await;
            }
            if !policy.order.is_empty() {
                candidates.sort_by_key(|c| (c.priority, policy.order_position(&c.provider)));
            }
            if policy.allow_fallbacks == Some(false) {
                truncate_fallbacks(policy, &mut candidates);
            }
        }

        if let Some(knobs) = &state.free_knobs {
            let mut free_seen = 0usize;
            candidates.retain(|candidate| {
                let is_free = free_keys.contains(&(
                    candidate.provider.clone(),
                    candidate.model.clone(),
                    candidate.connection,
                ));
                if !is_free {
                    return true;
                }
                if free_seen < knobs.max_attempts {
                    free_seen += 1;
                    true
                } else {
                    false
                }
            });
            if let Some(head) = candidates.first() {
                let head_is_free = free_keys.contains(&(
                    head.provider.clone(),
                    head.model.clone(),
                    head.connection,
                ));
                if head_is_free && !is_anonymous_connection(head.connection) {
                    self.free.note(head.connection);
                }
            }
        }

        Ok(Plan {
            model: dispatched,
            candidates,
            stream,
            route,
        })
    }

    pub async fn plan_fitted(
        &self,
        catalog: &Catalog,
        store: &Store,
        req: PlanRequest<'_>,
        fit: ContextFit<'_>,
        capacity: Option<&CapacityHints>,
        reserve_percent: f64,
    ) -> Result<Plan> {
        let max_tokens = fit.max_tokens.unwrap_or(0);
        let windows = if fit.prompt_tokens + max_tokens == 0 {
            Arc::new(HashMap::new())
        } else {
            self.cached_context_windows(store).await?
        };
        let mut chain: Vec<&str> = Vec::with_capacity(fit.models.len() + 1);
        chain.push(req.model);
        for model in fit.models {
            if !chain.contains(&model.as_str()) {
                chain.push(model.as_str());
            }
        }
        let mut context_failure: Option<ContextLengthExceeded> = None;
        let mut primary_error: Option<Error> = None;
        for (index, model) in chain.iter().enumerate() {
            let mut attempt = req;
            attempt.model = *model;
            match self
                .plan_with_capacity(catalog, store, attempt, capacity, reserve_percent)
                .await
            {
                Ok(mut plan) => {
                    match retain_by_context(&mut plan, &windows, fit.prompt_tokens, max_tokens) {
                        Ok(()) => {
                            if index > 0 {
                                plan.route.push(RouteStep::Fallback {
                                    from: chain[index - 1].to_string(),
                                    to: (*model).to_string(),
                                    reason: "context window",
                                });
                            }
                            return Ok(plan);
                        }
                        Err(failure) => context_failure = Some(failure),
                    }
                }
                Err(err @ Error::NoRoute { .. }) => {
                    if index == 0 {
                        primary_error = Some(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
        match context_failure {
            Some(failure) => Err(failure.error()),
            None => Err(primary_error.unwrap_or_else(|| Error::NoRoute {
                model: req.model.to_string(),
                detail: "no model in the request's fallback chain could be planned".to_string(),
            })),
        }
    }

    fn next_offset(&self) -> u64 {
        self.cursor.fetch_add(1, Ordering::Relaxed)
    }

    async fn free_targets(
        &self,
        store: &Store,
        connections: &[Connection],
        model: &str,
        providers: &RuntimeProviders,
    ) -> Result<Option<FreePlan>> {
        let (raw_provider, raw_model) = if model == FREE_REF {
            (None, None)
        } else if let Some(rest) = model.strip_prefix(FREE_PREFIX) {
            match rest.split_once('/') {
                Some((provider, model_id)) => (Some(provider), Some(model_id)),
                None => (Some(rest), None),
            }
        } else if let Some(rest) = model.strip_prefix(FREE_MODEL_PREFIX) {
            (None, Some(rest))
        } else {
            return Ok(None);
        };
        let model_filter = match raw_model {
            Some("") => {
                return Err(no_route(
                    model,
                    "the ref names no model; use `free/<model id>` or \
                     `free:<provider>/<model id>`",
                ));
            }
            Some(model_id) => Some(model_id),
            None => None,
        };

        let config = store.free_mode_config().await?;
        let has_free_accounts = connections
            .iter()
            .any(|connection| connection.credentials.free_mode);
        let has_imported_doc = config
            .as_ref()
            .and_then(|cfg| cfg.document.get("version"))
            .is_some();
        let default_enabled = has_free_accounts || has_imported_doc;
        let knobs = FreeKnobs::from_routing(
            config.as_ref().map(|config| &config.routing),
            default_enabled,
        );
        if !knobs.enabled {
            return Err(no_route(
                model,
                "free-mode routing is switched off; turn it on in Free mode (PATCH /api/free-mode \
                 {\"enabled\": true}) or set `routing.enabled: true` in an imported document",
            ));
        }

        let free_accounts: HashSet<&str> = connections
            .iter()
            .filter(|connection| connection.is_active && connection.credentials.free_mode)
            .map(|connection| connection.provider.as_str())
            .collect();
        let normal_accounts: HashSet<&str> = connections
            .iter()
            .filter(|connection| connection.is_active && !connection.credentials.free_mode)
            .map(|connection| connection.provider.as_str())
            .collect();

        let rows = store.list_free_models().await?;
        let free_rows: Vec<rrouter_store::FreeModel> = rows
            .into_iter()
            .filter(|row| row.free && !knobs.is_unusable(&row.provider, &row.model))
            .collect();

        let row_can_route = |row: &rrouter_store::FreeModel| -> bool {
            if free_accounts.contains(row.provider.as_str()) {
                return true;
            }
            if row.source == SOURCE_PUBLIC_CATALOG {
                return normal_accounts.contains(row.provider.as_str())
                    || supports_anonymous_free(&row.provider);
            }
            false
        };

        let wanted_provider = match raw_provider {
            Some("") => {
                return Err(no_route(
                    model,
                    "`free:` names no provider; use `free` for the whole pool, `free:<provider>` \
                     for one provider, or `free/<model>` for one model",
                ));
            }
            Some(raw) => {
                let Some(provider) = providers.id(raw) else {
                    return Err(no_route(
                        model,
                        format!(
                            "`free:{raw}`: {raw} is not a provider this instance knows; use a \
                             provider id or short code (`GET /api/providers`) after `free:`"
                        ),
                    ));
                };
                let has_public_route = free_rows.iter().any(|row| {
                    row.provider == provider
                        && row.source == SOURCE_PUBLIC_CATALOG
                        && (normal_accounts.contains(provider.as_str())
                            || supports_anonymous_free(&provider))
                });
                if !free_accounts.contains(provider.as_str()) && !has_public_route {
                    return Err(no_route(
                        model,
                        format!(
                            "`free:{raw}` resolves to {provider}, which has no active free-mode \
                             account; import or activate one (`POST /api/free-mode/import`) and \
                             run discovery"
                        ),
                    ));
                }
                Some(provider)
            }
            None => None,
        };

        if free_rows.is_empty() {
            return Err(no_route(
                model,
                "free mode has discovered no free models yet; import a document and run \
                 discovery (`POST /api/free-mode/discover`) so the free refs have a pool to \
                 route over",
            ));
        }

        if let Some(wanted) = model_filter {
            if !free_rows
                .iter()
                .any(|row| model_matches(&row.provider, &row.model, wanted))
            {
                return Err(no_route(
                    model,
                    format!(
                        "{wanted} is not in the free pool (no discovery row marks it free); run \
                         discovery (`POST /api/free-mode/discover`) or add it to the imported \
                         document"
                    ),
                ));
            }
        }

        let narrowed = raw_provider.is_none() && model_filter.is_none();
        let knob_matches = knobs
            .models
            .iter()
            .any(|allowed| free_rows.iter().any(|row| &row.model == allowed));

        let mut targets: Vec<FreeTarget> = free_rows
            .iter()
            .filter(|row| row_can_route(row))
            .filter(|row| {
                wanted_provider
                    .as_deref()
                    .is_none_or(|wanted| row.provider == wanted)
            })
            .filter(|row| {
                model_filter.is_none_or(|wanted| model_matches(&row.provider, &row.model, wanted))
            })
            .filter(|row| !knobs.is_disabled(&row.provider, &row.model))
            .filter(|row| {
                !narrowed
                    || knobs.models.is_empty()
                    || knobs.models.iter().any(|allowed| allowed == &row.model)
            })
            .map(|row| FreeTarget {
                provider: row.provider.clone(),
                model: row.model.clone(),
                public_catalog: row.source == SOURCE_PUBLIC_CATALOG,
            })
            .collect();

        if targets.is_empty() {
            let detail = if let Some(wanted) = model_filter {
                let mut sources: Vec<String> = Vec::new();
                for row in &free_rows {
                    if model_matches(&row.provider, &row.model, wanted)
                        && wanted_provider
                            .as_deref()
                            .is_none_or(|wanted| row.provider == wanted)
                        && !sources.iter().any(|provider| provider == &row.provider)
                    {
                        sources.push(row.provider.clone());
                    }
                }
                if sources.is_empty() {
                    match wanted_provider {
                        Some(provider) => format!(
                            "{provider} has no discovered free model {wanted}; run discovery \
                             for it (`POST /api/free-mode/discover` with \
                             {{\"providers\":[\"{provider}\"]}})"
                        ),
                        None => format!(
                            "{wanted} is not in the free pool (no discovery row marks it \
                             free); run discovery (`POST /api/free-mode/discover`) or add it \
                             to the imported document"
                        ),
                    }
                } else {
                    format!(
                        "{wanted} is free on {} but no free-mode account on those providers \
                         is active; activate one (or import an account) and run discovery \
                         again",
                        summarize(&sources)
                    )
                }
            } else if let Some(provider) = wanted_provider {
                format!(
                    "{provider} has no discovered free model; run discovery for it \
                     (`POST /api/free-mode/discover` with {{\"providers\":[\"{provider}\"]}})"
                )
            } else if narrowed && !knobs.models.is_empty() && !knob_matches {
                let mut available: Vec<String> = Vec::new();
                for row in &free_rows {
                    if !available.iter().any(|model| model == &row.model) {
                        available.push(row.model.clone());
                    }
                }
                format!(
                    "`routing.models` ({}) matches none of the discovered free models ({}); \
                     correct that knob in the imported document, or empty it to route the \
                     whole pool",
                    summarize(&knobs.models),
                    summarize(&available)
                )
            } else {
                let mut idle: Vec<String> = Vec::new();
                for row in &free_rows {
                    if !row_can_route(row) && !idle.iter().any(|provider| provider == &row.provider)
                    {
                        idle.push(row.provider.clone());
                    }
                }
                if idle.is_empty() {
                    "every discovered free model is currently switched off in Free mode; enable \
                     at least one model in Free mode"
                        .to_string()
                } else {
                    format!(
                        "discovered free models exist ({}) but no free-mode account on those \
                         providers is active; activate one and run discovery again",
                        summarize(&idle)
                    )
                }
            };
            return Err(no_route(model, detail));
        }

        let turn = self.free.turn();
        if knobs.probes.is_empty() {
            rotate(&mut targets, turn);
        } else {
            let mut working: Vec<FreeTarget> = Vec::new();
            let mut unprobed: Vec<FreeTarget> = Vec::new();
            let mut failed: Vec<FreeTarget> = Vec::new();
            for target in targets {
                match knobs.probe_rank(&target.provider, &target.model).0 {
                    0 => working.push(target),
                    1 => unprobed.push(target),
                    _ => failed.push(target),
                }
            }
            working.sort_by_key(|target| knobs.probe_rank(&target.provider, &target.model).1);
            rotate(&mut unprobed, turn);
            targets = working.into_iter().chain(unprobed).chain(failed).collect();
        }
        Ok(Some(FreePlan { targets, knobs }))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_ref<'a>(
        &'a self,
        catalog: &'a Catalog,
        store: &'a Store,
        config: &'a ConfigSnapshot,
        connections: &'a [Connection],
        entry: &'a str,
        aliases: &'a [rrouter_store::ModelAlias],
        providers: &'a RuntimeProviders,
        default_group: Option<&'a str>,
        depth: usize,
        state: &'a mut ResolutionState,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ResolvedTarget>>> + Send + 'a>> {
        Box::pin(async move {
            if is_free_ref(entry) {
                let Some(plan) = self
                    .free_targets(store, connections, entry, providers)
                    .await?
                else {
                    return Err(no_route(
                        entry,
                        format!("free reference {entry} could not be resolved"),
                    ));
                };
                state.route.push(RouteStep::FreePool {
                    reference: entry.to_string(),
                    models: plan
                        .targets
                        .iter()
                        .map(|target| format!("{}/{}", target.provider, target.model))
                        .collect(),
                });
                if state.free_knobs.is_none() {
                    state.free_knobs = Some(plan.knobs);
                }
                let out = plan
                    .targets
                    .iter()
                    .map(|target| ResolvedTarget {
                        provider: target.provider.clone(),
                        model: target.model.clone(),
                        explicit: true,
                        free: true,
                        public_catalog: target.public_catalog,
                    })
                    .collect();
                state.free_targets.extend(plan.targets);
                return Ok(out);
            }

            if let Some(alias) = aliases.iter().find(|a| a.alias == entry) {
                if !state.visited.iter().any(|seen| seen == &alias.alias) {
                    if depth >= MAX_RESOLUTION_DEPTH {
                        let mut path = state.visited.clone();
                        path.push(alias.alias.clone());
                        return Err(Error::BadRequest(format!(
                            "route resolution exceeded maximum depth of {MAX_RESOLUTION_DEPTH} hops: {}",
                            path.join(" -> ")
                        )));
                    }
                    state.route.push(RouteStep::Alias {
                        name: alias.alias.clone(),
                        target: alias.target.clone(),
                    });
                    state.visited.push(alias.alias.clone());
                    let result = self
                        .resolve_ref(
                            catalog,
                            store,
                            config,
                            connections,
                            &alias.target,
                            aliases,
                            providers,
                            default_group,
                            depth + 1,
                            state,
                        )
                        .await;
                    state.visited.pop();
                    return result;
                }
            }

            let combo_name = entry.strip_prefix(COMBO_PREFIX).unwrap_or(entry);
            let combo = config.combo(store, combo_name).await?;
            let revisited_combo = combo
                .as_ref()
                .is_some_and(|combo| state.visited.iter().any(|seen| seen == &combo.name));
            if let Some(combo) = combo.filter(|_| !revisited_combo) {
                if depth >= MAX_RESOLUTION_DEPTH {
                    let mut path = state.visited.clone();
                    path.push(combo.name.clone());
                    return Err(Error::BadRequest(format!(
                        "route resolution exceeded maximum depth of {MAX_RESOLUTION_DEPTH} hops: {}",
                        path.join(" -> ")
                    )));
                }
                let is_top_combo = !state.top_combo_assigned;
                if is_top_combo {
                    state.top_combo_assigned = true;
                    state.dispatched.clone_from(&combo.name);
                }
                state.route.push(RouteStep::Combo {
                    name: combo.name.clone(),
                    strategy: combo.strategy.as_str(),
                    models: combo.models.clone(),
                });
                let listings = self
                    .member_listings(
                        catalog,
                        store,
                        config,
                        &|segment: &str| config.providers.id(segment),
                        &combo.models,
                    )
                    .await;
                let mut models = combo.models.clone();
                let start = if is_top_combo {
                    state.top_combo_start.take()
                } else {
                    None
                };
                let rotate_by = if models.is_empty() {
                    0
                } else {
                    start.unwrap_or(0) % models.len()
                };
                if !models.is_empty() {
                    models.rotate_left(rotate_by);
                }
                state.visited.push(combo.name.clone());
                let mut out = Vec::with_capacity(models.len());
                for (offset, member) in models.iter().enumerate() {
                    let index = (offset + rotate_by) % models.len().max(1);
                    if let Some(listing) = listings.get(index) {
                        if listing.state == MemberListingState::Missing {
                            let reference = match (&listing.provider, &listing.model) {
                                (Some(provider), Some(model)) => format!("{provider}/{model}"),
                                _ => member.clone(),
                            };
                            state.skipped_members.push(reference);
                            tracing::debug!(
                                combo = %combo.name,
                                member = %member,
                                provider = listing.provider.as_deref().unwrap_or_default(),
                                "combo member skipped: the provider no longer lists it"
                            );
                            continue;
                        }
                    }
                    let skipped_before = state.skipped_members.len();
                    match self
                        .resolve_ref(
                            catalog,
                            store,
                            config,
                            connections,
                            member,
                            aliases,
                            providers,
                            default_group,
                            depth + 1,
                            state,
                        )
                        .await
                    {
                        Ok(resolved) => {
                            if resolved.is_empty() && state.skipped_members.len() == skipped_before
                            {
                                state.unresolved_members += 1;
                            }
                            out.extend(resolved);
                        }
                        Err(err) => {
                            state.visited.pop();
                            return Err(err);
                        }
                    }
                }
                state.visited.pop();
                return Ok(out);
            }
            if entry.starts_with(COMBO_PREFIX) && !revisited_combo {
                return Err(Error::NotFound(format!("combo {}", combo_name)));
            }

            let expanded = self
                .expand_entry_resolved(catalog, store, entry, providers, default_group)
                .await?;
            Ok(expanded
                .into_iter()
                .map(|(provider, model, explicit)| ResolvedTarget {
                    provider,
                    model,
                    explicit,
                    free: false,
                    public_catalog: false,
                })
                .collect())
        })
    }

    async fn expand_entry_resolved(
        &self,
        catalog: &Catalog,
        store: &Store,
        entry: &str,
        providers: &RuntimeProviders,
        default_group: Option<&str>,
    ) -> Result<Vec<(String, String, bool)>> {
        if let Some((head, rest)) = entry.split_once('/') {
            if !rest.is_empty() && providers.id(head).is_none() {
                if let Some((segment, id)) = rest.split_once('/') {
                    if let Some(provider) = providers.id(segment) {
                        if !id.is_empty() {
                            if let Some(preset) = store.default_model_preset().await? {
                                if let Some((group, matched_by_name)) =
                                    preset.layout.resolve_group_prefix(head)
                                {
                                    if matched_by_name {
                                        log_legacy_group_prefix_once(
                                            head,
                                            group.effective_slug().unwrap_or(&group.name),
                                        );
                                    }
                                    return Ok(vec![(provider, id.to_string(), true)]);
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(default_group_ref) = default_group {
            if let Some(preset) = store.default_model_preset().await? {
                if let Some((group, matched_by_name)) =
                    preset.layout.resolve_group_prefix(default_group_ref)
                {
                    if matched_by_name {
                        log_legacy_group_prefix_once(
                            default_group_ref,
                            group.effective_slug().unwrap_or(&group.name),
                        );
                    }
                    let mut members: Vec<(u32, &str)> = preset
                        .layout
                        .items
                        .iter()
                        .filter(|item| {
                            item.id == entry
                                && item.provider != "rrouter"
                                && item.group.as_deref() == Some(group.id.as_str())
                        })
                        .map(|item| (item.position, item.provider.as_str()))
                        .collect();
                    members.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                    let mut out: Vec<(String, String, bool)> = Vec::with_capacity(members.len());
                    for (_, provider) in members {
                        if !out.iter().any(|(existing, _, _)| existing == provider) {
                            out.push((provider.to_string(), entry.to_string(), true));
                        }
                    }
                    if !out.is_empty() {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(self.expand_entry_with(catalog, entry, providers))
    }

    #[cfg(test)]
    fn expand_entry(&self, catalog: &Catalog, entry: &str) -> Vec<(String, String, bool)> {
        self.expand_entry_with(catalog, entry, &RuntimeProviders::default())
    }

    fn expand_entry_with(
        &self,
        catalog: &Catalog,
        entry: &str,
        providers: &RuntimeProviders,
    ) -> Vec<(String, String, bool)> {
        if let Some((head, rest)) = entry.split_once('/') {
            if !rest.is_empty() {
                if let Some(provider) = providers.id(head) {
                    return vec![(provider, rest.to_string(), true)];
                }
            }
        }

        let hits = catalog.resolve(entry);
        if !hits.is_empty() {
            return hits
                .into_iter()
                .map(|m| (m.provider, m.id, false))
                .collect();
        }

        if has_explicit_routing_prefix(entry) {
            return Vec::new();
        }

        ["openrouter", "ollama", "together", "groq", "cerebras"]
            .into_iter()
            .map(|provider| (provider.to_string(), entry.to_string(), false))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberListingState {
    Listed,
    Missing,
    CustomOnly,
    Unknown,
}

impl MemberListingState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Listed => "listed",
            Self::Missing => "missing",
            Self::CustomOnly => "custom_only",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberListing {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub state: MemberListingState,
}

pub fn member_provider_model(
    lookup: &(dyn Fn(&str) -> Option<String> + Sync),
    groups: &[rrouter_store::LayoutGroup],
    member: &str,
) -> Option<(String, String)> {
    let (head, rest) = member.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    if let Some(provider) = lookup(head) {
        return Some((provider, rest.to_string()));
    }
    let (segment, id) = rest.split_once('/')?;
    if id.is_empty() {
        return None;
    }
    let grouped = groups.iter().any(|group| {
        group.provider.is_none() && (group.slug.as_deref() == Some(head) || group.name == head)
    });
    if !grouped {
        return None;
    }
    lookup(segment).map(|provider| (provider, id.to_string()))
}

fn same_model(left: &str, right: &str) -> bool {
    left == right
        || crate::catalog::core_of(left) == right
        || crate::catalog::core_of(right) == left
}

pub fn member_listing_state(
    list: Option<&rrouter_store::ProviderModelList>,
    catalog: &Catalog,
    provider: &str,
    model: &str,
) -> MemberListingState {
    let Some(list) = list else {
        return MemberListingState::Unknown;
    };
    if !list.complete || list.upstream == 0 {
        return MemberListingState::Unknown;
    }
    let upstream_listed = list.models.iter().any(|listed| {
        !list.custom.iter().any(|custom| custom == listed) && same_model(listed, model)
    });
    let shipped = catalog
        .resolve(model)
        .iter()
        .any(|info| info.provider == provider);
    if upstream_listed || shipped {
        return MemberListingState::Listed;
    }
    if list.custom.iter().any(|custom| same_model(custom, model)) {
        return MemberListingState::CustomOnly;
    }
    MemberListingState::Missing
}

fn route_summary(route: &[RouteStep]) -> Option<String> {
    (!route.is_empty()).then(|| {
        route
            .iter()
            .map(RouteStep::summary)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

fn log_legacy_group_prefix_once(legacy_prefix: &str, slug: &str) {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<HashSet<(String, String)>>> =
        std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    let key = (legacy_prefix.to_string(), slug.to_string());
    if seen.lock().is_ok_and(|mut set| set.insert(key)) {
        tracing::debug!(
            legacy_prefix = %legacy_prefix,
            group_slug = %slug,
            "resolved legacy group-name prefix to stable slug"
        );
    }
}

async fn policy_reason(
    store: &Store,
    config: &ConfigSnapshot,
    policy: Option<&ProviderPolicy>,
    provider: &str,
    model: &str,
) -> Option<String> {
    let policy = policy?;
    let caps = capabilities(provider);
    if policy.ignore.iter().any(|p| p == provider) {
        return Some(format!("{provider} is in the request's ignore list"));
    }
    if !policy.only.is_empty() && !policy.only.iter().any(|p| p == provider) {
        return Some(format!("{provider} is not in the request's only list"));
    }
    if policy.data_collection == Some(DataCollection::Deny) && !caps.data_collection_deny {
        return Some(format!(
            "{provider} cannot guarantee a data-collection-deny policy"
        ));
    }
    if policy.zdr && !caps.zdr {
        return Some(format!("{provider} does not offer zero data retention"));
    }
    if !policy.quantizations.is_empty()
        && !policy
            .quantizations
            .iter()
            .any(|q| caps.quantizations.contains(&q.as_str()))
    {
        return Some(format!(
            "{provider} publishes none of the requested quantizations"
        ));
    }
    if policy.require_parameters && !caps.sampling_params {
        return Some(format!("{provider} does not honour sampling parameters"));
    }
    if let Some(max) = policy.max_price_per_million {
        return match target_uncached_price(store, config, provider, model).await {
            Some(price) if price <= max => None,
            Some(price) => Some(format!(
                "{provider}/{model} costs {price:.4} per million, above the request's {max:.4}"
            )),
            None => Some(format!(
                "{provider}/{model} has no published price, so a {max:.4} ceiling cannot be proven"
            )),
        };
    }
    None
}

fn quota_utilization(state: &AccountQuotaState) -> f64 {
    let ratio = |used: u64, limit: u64| {
        if limit == 0 {
            0.0
        } else {
            used as f64 / limit as f64
        }
    };
    ratio(state.usage.requests, state.quota.max_requests)
        .max(ratio(state.usage.tokens, state.quota.max_tokens))
        .max(ratio(state.usage.cost_micros, state.quota.max_cost_micros))
}

const USAGE_WINDOW_SECS: i64 = 3_600;

const WINDOWS_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(60);
const QUOTA_USAGE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(1);

fn busy_order(group: &mut [&Connection], busy: &HashMap<Uuid, u32>) {
    group.sort_by_key(|connection| {
        (
            busy.get(&connection.id).copied().unwrap_or(0),
            connection.id,
        )
    });
}

fn usage_order(group: &mut [&Connection], usage: &HashMap<Uuid, u64>) {
    group.sort_by_key(|connection| {
        (
            usage.get(&connection.id).copied().unwrap_or(0),
            connection.id,
        )
    });
}

fn promote_leased(candidates: &mut [Candidate], leased: Uuid) {
    let Some(min_priority) = candidates.iter().map(|c| c.priority).min() else {
        return;
    };
    let mut start = 0;
    while start < candidates.len() {
        let priority = candidates[start].priority;
        let mut end = start + 1;
        while end < candidates.len() && candidates[end].priority == priority {
            end += 1;
        }
        if priority == min_priority {
            if let Some(pos) = candidates[start..end]
                .iter()
                .position(|c| c.connection == leased)
            {
                candidates[start..=start + pos].rotate_right(1);
                return;
            }
        }
        start = end;
    }
}

fn headroom_order(
    candidates: &mut [Candidate],
    headroom: &HashMap<Uuid, f64>,
    leased: Option<Uuid>,
    reserve_threshold: Option<f64>,
    hysteresis: f64,
) {
    let utilization = |c: &Candidate| headroom.get(&c.connection).copied().unwrap_or(0.0);
    let min_priority = candidates.iter().map(|c| c.priority).min();
    let hysteresis = if hysteresis.is_finite() {
        hysteresis.clamp(0.0, 1.0)
    } else {
        DEFAULT_HEADROOM_HYSTERESIS_DELTA
    };
    let mut start = 0;
    while start < candidates.len() {
        let priority = candidates[start].priority;
        let mut end = start + 1;
        while end < candidates.len() && candidates[end].priority == priority {
            end += 1;
        }
        let group = &mut candidates[start..end];
        let keep_leased = leased
            .filter(|_| Some(priority) == min_priority)
            .and_then(|leased_id| group.iter().position(|c| c.connection == leased_id))
            .filter(|&pos| {
                let leased_util = utilization(&group[pos]);
                let min_util = group.iter().map(&utilization).fold(f64::INFINITY, f64::min);
                let over_reserve =
                    reserve_threshold.is_some_and(|threshold| leased_util >= threshold);
                let over_hysteresis = (leased_util - min_util) > hysteresis;
                !over_reserve && !over_hysteresis
            });
        if let Some(pos) = keep_leased {
            if pos > 0 {
                group[0..=pos].rotate_right(1);
            }
            group[1..].sort_by(|a, b| utilization(a).total_cmp(&utilization(b)));
        } else {
            group.sort_by(|a, b| utilization(a).total_cmp(&utilization(b)));
        }
        start = end;
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn rendezvous_hash(offset: u64, id: Uuid) -> u64 {
    let (hi, lo) = id.as_u64_pair();
    let mixed = splitmix64(offset ^ splitmix64(hi)) ^ splitmix64(lo.wrapping_add(offset));
    splitmix64(mixed)
}

fn rendezvous_weight_score(offset: u64, id: Uuid, weight: u32) -> f64 {
    let h = rendezvous_hash(offset, id);
    let unit = ((h >> 11) as f64 + 0.5) / ((1u64 << 53) as f64);
    let weight = f64::from(weight.max(1));
    unit.ln() / weight
}

fn rendezvous_order(group: &mut [&Connection], offset: u64, weighted: bool) {
    if group.len() < 2 {
        return;
    }
    if weighted {
        group.sort_by(|a, b| {
            let sa = rendezvous_weight_score(offset, a.id, a.weight);
            let sb = rendezvous_weight_score(offset, b.id, b.weight);
            sb.total_cmp(&sa).then_with(|| a.id.cmp(&b.id))
        });
    } else {
        group.sort_by(|a, b| {
            let ha = rendezvous_hash(offset, a.id);
            let hb = rendezvous_hash(offset, b.id);
            hb.cmp(&ha).then_with(|| a.id.cmp(&b.id))
        });
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

fn truncate_fallbacks(policy: &ProviderPolicy, candidates: &mut Vec<Candidate>) {
    let Some(first) = candidates.first().map(|c| c.priority) else {
        return;
    };
    candidates.retain(|c| c.priority == first);
    if let Some(preferred) = policy.order.first() {
        if candidates.iter().any(|c| &c.provider == preferred) {
            candidates.retain(|c| &c.provider == preferred);
        }
    }
}

fn summarize(reasons: &[String]) -> String {
    const MAX: usize = 4;
    let shown: Vec<&str> = reasons.iter().take(MAX).map(String::as_str).collect();
    if reasons.len() > MAX {
        format!("{} and {} more", shown.join("; "), reasons.len() - MAX)
    } else if shown.is_empty() {
        "no provider/model target matched this model".to_string()
    } else {
        shown.join("; ")
    }
}

fn rotate<T>(items: &mut [T], offset: u64) {
    let len = items.len();
    if len < 2 {
        return;
    }
    let shift = (offset % len as u64) as usize;
    items.rotate_left(shift);
}

fn free_order(group: &mut [&Connection], rotation: &FreeRotation, default_rpm: Option<u32>) {
    let ranks: HashMap<Uuid, (bool, Option<Instant>)> = group
        .iter()
        .map(|connection| {
            let rpm = connection.credentials.free_rpm.or(default_rpm);
            let capped = !rotation.admit(connection.id, rpm);
            (connection.id, (capped, rotation.last_used(connection.id)))
        })
        .collect();
    group.sort_by_key(|connection| {
        let (capped, used) = ranks[&connection.id];
        (capped, used, connection.id)
    });
}

fn weighted_order(group: &mut [&Connection], offset: u64) {
    let len = group.len();
    if len < 2 {
        return;
    }
    let gcd = group.iter().map(|c| c.weight).fold(0u32, gcd_u32).max(1);
    let weights: Vec<i64> = group
        .iter()
        .map(|c| i64::from(c.weight.max(1) / gcd))
        .collect();
    let total: i64 = weights.iter().sum();
    if total <= 0 {
        return;
    }
    let mut current = vec![0i64; len];
    let advance = |current: &mut [i64]| -> usize {
        let mut best = 0;
        for (i, weight) in weights.iter().enumerate() {
            current[i] += weight;
            if current[i] > current[best] {
                best = i;
            }
        }
        current[best] -= total;
        best
    };
    let start = (offset % total as u64) as usize;
    for _ in 0..start {
        advance(&mut current);
    }
    let mut order: Vec<usize> = Vec::with_capacity(len);
    let mut seen = vec![false; len];
    while order.len() < len {
        let idx = advance(&mut current);
        if !seen[idx] {
            seen[idx] = true;
            order.push(idx);
        }
    }
    reorder(group, &order);
}

fn gcd_u32(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd_u32(b, a % b)
    }
}

fn latency_order(group: &mut [&Connection], latencies: &HashMap<Uuid, f64>) {
    group.sort_by(|a, b| {
        match (latencies.get(&a.id), latencies.get(&b.id)) {
            (Some(la), Some(lb)) => la.total_cmp(lb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| b.weight.cmp(&a.weight))
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
    });
}

async fn cheapest_order(
    store: &Store,
    config: &ConfigSnapshot,
    candidates: Vec<Candidate>,
) -> Vec<Candidate> {
    let prices: Vec<Option<f64>> = {
        let mut seen: HashMap<(&str, &str), Option<f64>> = HashMap::with_capacity(candidates.len());
        let mut aligned = Vec::with_capacity(candidates.len());
        for candidate in &candidates {
            let key = (candidate.provider.as_str(), candidate.model.as_str());
            let price = match seen.get(&key) {
                Some(price) => *price,
                None => {
                    let price = target_price(
                        store,
                        config,
                        candidate.provider.as_str(),
                        candidate.model.as_str(),
                    )
                    .await;
                    seen.insert(key, price);
                    price
                }
            };
            aligned.push(price);
        }
        aligned
    };

    let mut priced: Vec<(Option<f64>, Candidate)> = prices.into_iter().zip(candidates).collect();
    priced.sort_by(|(price_a, a), (price_b, b)| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| price_order(*price_a, *price_b))
    });
    priced.into_iter().map(|(_, candidate)| candidate).collect()
}

async fn sort_candidates(
    store: &Store,
    config: &ConfigSnapshot,
    candidates: Vec<Candidate>,
    sort: ProviderSort,
) -> Vec<Candidate> {
    let metrics: Vec<Option<f64>> = match sort {
        ProviderSort::Price => {
            let mut seen: HashMap<(&str, &str), Option<f64>> =
                HashMap::with_capacity(candidates.len());
            let mut aligned = Vec::with_capacity(candidates.len());
            for candidate in &candidates {
                let key = (candidate.provider.as_str(), candidate.model.as_str());
                let price = match seen.get(&key) {
                    Some(price) => *price,
                    None => {
                        let price = target_price(store, config, key.0, key.1).await;
                        seen.insert(key, price);
                        price
                    }
                };
                aligned.push(price);
            }
            aligned
        }
        ProviderSort::Latency => {
            let latencies = store.connection_latencies().await.unwrap_or_default();
            candidates
                .iter()
                .map(|candidate| latencies.get(&candidate.connection).copied())
                .collect()
        }
        ProviderSort::Throughput => {
            let throughput = throughput_metrics(store).await;
            candidates
                .iter()
                .map(|candidate| {
                    throughput
                        .get(&(candidate.provider.clone(), candidate.model.clone()))
                        .map(|tokens_per_sec| -tokens_per_sec)
                })
                .collect()
        }
    };
    let mut rows: Vec<(Option<f64>, Candidate)> = metrics.into_iter().zip(candidates).collect();
    rows.sort_by(|(left_metric, left), (right_metric, right)| {
        left.priority
            .cmp(&right.priority)
            .then_with(|| price_order(*left_metric, *right_metric))
    });
    rows.into_iter().map(|(_, candidate)| candidate).collect()
}

async fn throughput_metrics(store: &Store) -> HashMap<(String, String), f64> {
    let since = now_unix() - 3600;
    let Ok(buckets) = store.usage_series_by_model(since, 3600).await else {
        return HashMap::new();
    };
    let mut totals: HashMap<(String, String), (u64, u64, u64)> = HashMap::new();
    for bucket in buckets {
        let entry = totals
            .entry((bucket.provider, bucket.model))
            .or_insert((0, 0, 0));
        entry.0 += bucket.requests;
        entry.1 += bucket.output_tokens;
        entry.2 += u64::from(bucket.avg_latency_ms) * bucket.requests;
    }
    totals
        .into_iter()
        .filter_map(|(key, (requests, output, elapsed_ms))| {
            (requests > 0 && elapsed_ms > 0 && output > 0)
                .then(|| (key, output as f64 * 1000.0 / elapsed_ms as f64))
        })
        .collect()
}

fn price_order(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

async fn target_price(
    store: &Store,
    config: &ConfigSnapshot,
    provider: &str,
    model: &str,
) -> Option<f64> {
    target_price_with(store, config, provider, model, published_price).await
}

async fn target_uncached_price(
    store: &Store,
    config: &ConfigSnapshot,
    provider: &str,
    model: &str,
) -> Option<f64> {
    target_price_with(store, config, provider, model, uncached_published_price).await
}

async fn target_price_with(
    store: &Store,
    config: &ConfigSnapshot,
    provider: &str,
    model: &str,
    extract: fn(&serde_json::Value) -> Option<f64>,
) -> Option<f64> {
    let vendor = crate::catalog::models_dev_provider(provider);
    let bare = model
        .strip_prefix(provider)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(model);
    let rows = match config.costs(store, bare, &[provider, vendor]).await {
        Ok(rows) if rows.is_empty() && bare != model => config
            .costs(store, model, &[provider, vendor])
            .await
            .map(|rows| rows.as_ref().clone())
            .unwrap_or_default(),
        Ok(rows) => rows.as_ref().clone(),
        Err(e) => {
            tracing::debug!(error = %e, provider, model, "price lookup failed; treating as unpriced");
            return None;
        }
    };
    let mut best: Option<((u8, u8), f64)> = None;
    for row in &rows {
        let Some(price) = extract(&row.cost) else {
            continue;
        };
        let key = (u8::from(row.provider == provider), source_rank(&row.source));
        let better = match best.as_ref() {
            Some((best_key, _)) => key > *best_key,
            None => true,
        };
        if better {
            best = Some((key, price));
        }
    }
    best.map(|(_, price)| price)
}

fn uncached_published_price(value: &serde_json::Value) -> Option<f64> {
    if !value.is_object() {
        return None;
    }
    let rate = |key: &str| value.get(key).and_then(serde_json::Value::as_f64);
    let (input, output) = (rate("input"), rate("output"));
    if input.is_none()
        && output.is_none()
        && rate("cache_read").is_none()
        && rate("cache_write").is_none()
    {
        return None;
    }
    Some(input.unwrap_or(0.0) + output.unwrap_or(0.0))
}

fn published_price(value: &serde_json::Value) -> Option<f64> {
    if !value.is_object() {
        return None;
    }
    let rate = |key: &str| value.get(key).and_then(serde_json::Value::as_f64);
    let input = rate("input");
    let output = rate("output");
    let cache_read = rate("cache_read");
    let cache_write = rate("cache_write");
    if input.is_none() && output.is_none() && cache_read.is_none() && cache_write.is_none() {
        return None;
    }
    let base_input = input.or(cache_read).or(cache_write).unwrap_or(0.0);
    let effective_input = if cache_read.is_none() && cache_write.is_none() {
        base_input
    } else {
        0.5 * base_input
            + 0.4 * cache_read.unwrap_or(base_input)
            + 0.1 * cache_write.unwrap_or(base_input)
    };
    Some(effective_input + output.unwrap_or(0.0))
}

fn source_rank(source: &str) -> u8 {
    match source {
        "custom" => 3,
        "upstream" => 2,
        "synced" => 1,
        _ => 0,
    }
}

fn reorder<T: Copy>(items: &mut [T], order: &[usize]) {
    let mut slots: Vec<Option<T>> = items.iter().copied().map(Some).collect();
    for (dst, &src) in order.iter().enumerate() {
        items[dst] = slots[src].take().expect("every index appears once");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_store::Credentials;

    async fn store_with(accounts: &[(&str, i32, u32)]) -> Store {
        let store = Store::open_in_memory().expect("store");
        for (provider, priority, weight) in accounts {
            let conn = store
                .create_connection(
                    provider,
                    "api_key",
                    Credentials {
                        api_key: Some("test-key".to_string()),
                        ..Credentials::default()
                    },
                    None,
                )
                .await
                .expect("connection");
            store
                .set_connection_priority(conn.id, *priority)
                .await
                .expect("priority");
            store
                .set_connection_weight(conn.id, *weight)
                .await
                .expect("weight");
        }
        store
    }

    fn catalog() -> Catalog {
        Catalog::builtin()
    }

    fn providers(plan: &Plan) -> Vec<&str> {
        plan.candidates
            .iter()
            .map(|c| c.provider.as_str())
            .collect()
    }

    async fn exhaust(store: &Store, connection: Uuid, max_requests: u64, requests: usize) {
        store
            .set_account_quota(&rrouter_store::AccountQuota {
                connection_id: connection,
                window: rrouter_store::BudgetWindow::Total,
                max_requests,
                max_tokens: 0,
                max_cost_micros: 0,
            })
            .await
            .expect("quota");
        let ts = now_unix();
        for _ in 0..requests {
            store
                .record_usage(&rrouter_store::UsageRecord {
                    id: None,
                    ts,
                    request_id: Some(Uuid::new_v4()),
                    trace_id: None,
                    provider: "claude".to_string(),
                    model: "claude-sonnet-4-5".to_string(),
                    connection_id: Some(connection),
                    endpoint: None,
                    key_id: None,
                    cost_micros: 0,
                    input_tokens: 1,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    latency_ms: 1,
                    ttft_ms: 0,
                    upstream_ms: 0,
                    status: 200,
                    streamed: false,
                    error: None,
                    requested_model: None,
                    finish_reason: None,
                    reasoning_effort: None,
                    reasoning_tokens: 0,
                    session_id: None,
                    end_user: None,
                    tag: None,
                    fallback_reason: None,
                    unrouted_reason: None,
                    resolved_ref: None,
                    route_trail: None,
                })
                .await
                .expect("usage");
        }
    }

    #[tokio::test]
    async fn headroom_order_prefers_the_less_consumed_account() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let (busy, idle) = (conns[0].id, conns[1].id);
        exhaust(&store, busy, 10, 9).await;
        exhaust(&store, idle, 10, 0).await;

        let plan = Planner::new()
            .plan(
                &catalog(),
                &store,
                PlanRequest::new("claude/claude-sonnet-4-5"),
            )
            .await
            .expect("plan");
        assert_eq!(plan.candidates.len(), 2);
        assert_eq!(plan.candidates[0].connection, idle, "90% spent yields");
        assert_eq!(plan.candidates[1].connection, busy);
    }

    fn hint(used: f64) -> crate::candidate::CapacityHint {
        crate::candidate::CapacityHint {
            used_percent: used,
            resets_at: None,
        }
    }

    async fn capacity_plan(store: &Store, hints: &CapacityHints, reserve: f64) -> Plan {
        Planner::new()
            .plan_with_capacity(
                &catalog(),
                store,
                PlanRequest::new("claude/claude-sonnet-4-5"),
                Some(hints),
                reserve,
            )
            .await
            .expect("plan")
    }

    #[tokio::test]
    async fn subscription_reserve_filters_a_nearly_full_account() {
        let store = store_with(&[("claude", 0, 100), ("claude", 1, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let busy = conns[0].id;
        let healthy = conns[1].id;
        let mut hints = CapacityHints::new();
        hints.insert(busy, hint(95.0));
        hints.insert(healthy, hint(20.0));

        let plan = capacity_plan(&store, &hints, 90.0).await;
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].connection, healthy);
        assert_eq!(
            plan.candidates[0].priority, 1,
            "the healthy lower-priority account wins"
        );
    }

    #[tokio::test]
    async fn all_accounts_over_reserve_stay_routable_healthiest_first() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let mut hints = CapacityHints::new();
        hints.insert(conns[0].id, hint(99.0));
        hints.insert(conns[1].id, hint(95.0));

        let plan = capacity_plan(&store, &hints, 90.0).await;
        assert_eq!(plan.candidates.len(), 2, "all-over is still serviceable");
        assert_eq!(plan.candidates[0].connection, conns[1].id);
        assert_eq!(plan.candidates[1].connection, conns[0].id);
    }

    #[tokio::test]
    async fn a_zero_reserve_disables_the_filter_and_ordering() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let mut hints = CapacityHints::new();
        hints.insert(conns[0].id, hint(99.0));
        hints.insert(conns[1].id, hint(10.0));

        let plan = capacity_plan(&store, &hints, 0.0).await;
        assert_eq!(plan.candidates.len(), 2);
        assert_eq!(plan.candidates[0].connection, conns[0].id);
        assert_eq!(plan.candidates[1].connection, conns[1].id);
    }

    #[tokio::test]
    async fn no_capacity_hints_keeps_the_original_plan() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let request = || PlanRequest::new("claude/claude-sonnet-4-5");
        let plain = Planner::new()
            .plan(&catalog(), &store, request())
            .await
            .expect("plain");
        let with_empty = Planner::new()
            .plan_with_capacity(
                &catalog(),
                &store,
                request(),
                Some(&CapacityHints::new()),
                90.0,
            )
            .await
            .expect("empty hints");
        assert_eq!(plain, with_empty);
    }

    #[tokio::test]
    async fn no_quota_rows_keeps_existing_order() {
        let store = store_with(&[("openai", 0, 100), ("openai", 1, 100), ("github", 0, 100)]).await;
        let plan = Planner::new()
            .plan(&catalog(), &store, PlanRequest::new("gpt-4.1"))
            .await
            .expect("plan");
        let order: Vec<(String, i32)> = plan
            .candidates
            .iter()
            .map(|c| (c.provider.clone(), c.priority))
            .collect();
        assert_eq!(
            order,
            vec![
                ("openai".to_string(), 0),
                ("openai".to_string(), 1),
                ("github".to_string(), 0),
            ],
            "catalog order, priority within a provider: no global re-sort"
        );
    }

    #[tokio::test]
    async fn all_exhausted_still_returns_quota_exhausted_429() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        for conn in store.list_connections(None).await.expect("connections") {
            exhaust(&store, conn.id, 1, 1).await;
        }
        let err = Planner::new()
            .plan(
                &catalog(),
                &store,
                PlanRequest::new("claude/claude-sonnet-4-5"),
            )
            .await
            .expect_err("every account is spent");
        match err {
            Error::Limited {
                code,
                retry_after_secs,
                ..
            } => {
                assert_eq!(code, "quota_exhausted");
                assert!(retry_after_secs >= 1, "the wait is a hint, not zero");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn plain_request_keeps_the_legacy_plan() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100), ("claude", 0, 100)]).await;
        let plan = Planner::new()
            .plan(
                &catalog(),
                &store,
                PlanRequest::new("claude/claude-sonnet-4-5"),
            )
            .await
            .expect("plan");
        assert_eq!(plan.candidates.len(), 3);
        assert!(plan.candidates.iter().all(|c| c.priority == 0));
        assert_eq!(plan.model, "claude/claude-sonnet-4-5");
        assert!(!plan.stream);
    }

    #[tokio::test]
    async fn priority_dominates_the_strategy() {
        let store = store_with(&[("claude", 1, 1000), ("claude", 0, 1)]).await;
        let mut req = PlanRequest::new("claude/claude-sonnet-4-5");
        req.strategy = Strategy::Weighted;
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(plan.candidates.len(), 2);
        assert_eq!(plan.candidates[0].priority, 0);
        assert_eq!(plan.candidates[1].priority, 1);
    }

    #[tokio::test]
    async fn weighted_puts_the_heavier_account_first_three_times_in_four() {
        let store = store_with(&[("claude", 0, 300), ("claude", 0, 100)]).await;
        let heavy = store
            .list_connections(None)
            .await
            .expect("connections")
            .into_iter()
            .find(|c| c.weight == 300)
            .expect("heavy account")
            .id;
        let planner = Planner::new();
        let mut heavy_first = 0;
        for _ in 0..8 {
            let mut req = PlanRequest::new("claude/claude-sonnet-4-5");
            req.strategy = Strategy::Weighted;
            let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
            assert_eq!(plan.candidates.len(), 2);
            if plan.candidates[0].connection == heavy {
                heavy_first += 1;
            }
        }
        assert_eq!(heavy_first, 6);
    }

    #[tokio::test]
    async fn least_latency_prefers_the_faster_account() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        store
            .record_connection_latency(conns[0].id, 900)
            .await
            .expect("latency");
        store
            .record_connection_latency(conns[1].id, 40)
            .await
            .expect("latency");
        let mut req = PlanRequest::new("claude/claude-sonnet-4-5");
        req.strategy = Strategy::LeastLatency;
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(plan.candidates[0].connection, conns[1].id);
        assert_eq!(plan.candidates[1].connection, conns[0].id);
    }

    #[tokio::test]
    async fn request_order_reorders_a_priority_group() {
        let store = store_with(&[("github", 0, 100), ("openai", 0, 100)]).await;
        let planner = Planner::new();
        let baseline = planner
            .plan(&catalog(), &store, PlanRequest::new("gpt-4.1"))
            .await
            .expect("plan");
        assert_eq!(providers(&baseline), ["openai", "github"]);

        let policy = ProviderPolicy {
            order: vec!["github".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
        assert_eq!(providers(&plan), ["github", "openai"]);
    }

    #[tokio::test]
    async fn allowlist_is_evaluated_on_expanded_providers() {
        let store = store_with(&[("openai", 0, 100), ("github", 0, 100)]).await;
        let allowed = vec!["openai/gpt-4.1".to_string()];
        let mut req = PlanRequest::new("gpt-4.1");
        req.allowed_models = Some(&allowed);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"]);
    }

    #[tokio::test]
    async fn combo_cannot_escape_the_key_allowlist() {
        let store = store_with(&[("openai", 0, 100)]).await;
        store
            .upsert_combo("claude/cheap", &["openai/gpt-4.1".to_string()])
            .await
            .expect("combo");
        let allowed = vec!["claude/*".to_string()];
        let mut req = PlanRequest::new("claude/cheap");
        req.allowed_models = Some(&allowed);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("combo must be refused");
        assert!(
            matches!(
                err,
                Error::Forbidden {
                    code: "model_not_allowed",
                    ..
                }
            ),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn bare_allowlist_entry_covers_the_model_on_any_provider() {
        let store = store_with(&[("openai", 0, 100), ("github", 0, 100)]).await;
        let allowed = vec!["gpt-4.1".to_string()];
        let mut req = PlanRequest::new("gpt-4.1");
        req.allowed_models = Some(&allowed);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai", "github"]);
    }

    #[tokio::test]
    async fn ignore_removes_every_candidate_of_a_provider() {
        let store = store_with(&[("openai", 0, 100), ("github", 0, 100)]).await;
        let policy = ProviderPolicy {
            ignore: vec!["github".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"]);
    }

    #[tokio::test]
    async fn policy_can_empty_the_plan_with_reasons() {
        let store = store_with(&[("openai", 0, 100)]).await;
        let policy = ProviderPolicy {
            only: vec!["anthropic".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("no provider is allowed");
        match err {
            Error::NoRoute { detail, .. } => {
                assert!(detail.contains("only list"), "detail was {detail}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn policy_reasons_survive_the_no_account_failure() {
        let store = store_with(&[("openai", 0, 100)]).await;
        let policy = ProviderPolicy {
            ignore: vec!["openai".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("the only connected provider is ignored");
        match err {
            Error::NoRoute { detail, .. } => {
                assert!(
                    detail.contains("excluded by request policy") && detail.contains("ignore list"),
                    "detail was {detail}"
                );
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn zdr_excludes_providers_without_it() {
        let store = store_with(&[("openai", 0, 100), ("github", 0, 100)]).await;
        let policy = ProviderPolicy {
            zdr: true,
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"]);
    }

    #[tokio::test]
    async fn quantization_filter_keeps_the_self_hosted_account() {
        let store = store_with(&[("ollama", 0, 100)]).await;
        let policy = ProviderPolicy {
            quantizations: vec!["int4".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("llama3.3");
        req.policy = Some(&policy);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["ollama"]);
    }

    #[tokio::test]
    async fn quantization_filter_excludes_providers_that_publish_none() {
        let store = store_with(&[("openai", 0, 100), ("github", 0, 100)]).await;
        let policy = ProviderPolicy {
            quantizations: vec!["int4".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("no hosted provider publishes int4");
        match err {
            Error::NoRoute { detail, .. } => {
                assert!(detail.contains("quantizations"), "detail was {detail}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn allow_fallbacks_false_stays_in_the_first_priority_group() {
        let store = store_with(&[("openai", 0, 100), ("github", 1, 100)]).await;
        let planner = Planner::new();
        let baseline = planner
            .plan(&catalog(), &store, PlanRequest::new("gpt-4.1"))
            .await
            .expect("plan");
        assert_eq!(providers(&baseline), ["openai", "github"]);

        let policy = ProviderPolicy {
            allow_fallbacks: Some(false),
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("gpt-4.1");
        req.policy = Some(&policy);
        let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
        assert_eq!(providers(&plan), ["openai"]);
    }

    #[test]
    fn every_registered_provider_splits_its_ref_explicitly() {
        let planner = Planner::new();
        for spec in rrouter_auth::registry::all() {
            let entry = format!("{}/some-model", spec.id);
            assert_eq!(
                planner.expand_entry(&catalog(), &entry),
                vec![(spec.id.to_string(), "some-model".to_string(), true)],
                "{}",
                spec.id
            );
        }
    }

    #[tokio::test]
    async fn manifest_provider_refs_resolve_to_exactly_that_provider() {
        let store = store_with(&[
            ("cohere", 0, 100),
            ("jina", 0, 100),
            ("azure", 0, 100),
            ("fireworks", 0, 100),
            ("openai", 0, 100),
            ("claude", 0, 100),
        ])
        .await;
        let planner = Planner::new();
        for (provider, model) in [
            ("cohere", "rerank-v3.5"),
            ("jina", "jina-reranker-v2-base-multilingual"),
            ("azure", "gpt-4o-deployment"),
            (
                "fireworks",
                "accounts/fireworks/models/llama-v3p3-70b-instruct",
            ),
        ] {
            let plan = planner
                .plan(
                    &catalog(),
                    &store,
                    PlanRequest::new(&format!("{provider}/{model}")),
                )
                .await
                .expect("plan");
            assert_eq!(providers(&plan), [provider], "{provider}");
            assert!(
                plan.candidates.iter().all(|c| c.model == model),
                "{provider} kept a prefixed model id"
            );
        }
    }

    #[tokio::test]
    async fn unknown_provider_prefix_keeps_bare_id_fanout() {
        let store = store_with(&[("openrouter", 0, 100), ("ollama", 0, 100)]).await;
        let plan = Planner::new()
            .plan(
                &catalog(),
                &store,
                PlanRequest::new("notaprovider/some-model"),
            )
            .await
            .expect("plan");
        let mut got = providers(&plan);
        got.sort_unstable();
        assert_eq!(got, ["ollama", "openrouter"]);
        assert!(plan
            .candidates
            .iter()
            .all(|c| c.model == "notaprovider/some-model"));
    }

    #[tokio::test]
    async fn core_provider_refs_are_unchanged() {
        const CORE: &[&str] = &[
            "claude",
            "codex",
            "github",
            "openai",
            "anthropic",
            "opencode",
            "opencode-go",
            "deepseek",
            "gemini",
            "groq",
            "openrouter",
            "ollama",
            "xai",
            "mistral",
            "together",
            "cerebras",
        ];
        let accounts: Vec<(&str, i32, u32)> = CORE.iter().map(|p| (*p, 0, 100)).collect();
        let store = store_with(&accounts).await;
        let planner = Planner::new();
        for provider in CORE {
            let plan = planner
                .plan(
                    &catalog(),
                    &store,
                    PlanRequest::new(&format!("{provider}/some-model")),
                )
                .await
                .expect("plan");
            assert_eq!(providers(&plan), [*provider], "{provider}");
            assert_eq!(plan.candidates[0].model, "some-model", "{provider}");
        }
    }

    async fn team(store: &Store, name: &str) -> Uuid {
        store
            .create_team(name, 0, 0, rrouter_store::BudgetWindow::Total)
            .await
            .expect("team")
            .id
    }

    async fn owned(store: &Store, provider: &str, team: Option<Uuid>) -> rrouter_store::Connection {
        store
            .create_connection_owned(
                provider,
                "api_key",
                Credentials {
                    api_key: Some("test-key".to_string()),
                    ..Credentials::default()
                },
                None,
                team,
                None,
            )
            .await
            .expect("connection")
    }

    #[tokio::test]
    async fn a_terminated_account_leaves_every_models_plan_and_a_verification_does_not() {
        let store = Store::open_in_memory().expect("store");
        let banned = owned(&store, "openai", None).await;
        let pending = owned(&store, "openai", None).await;
        let planner = Planner::new();
        let both = planner
            .plan(&catalog(), &store, PlanRequest::new("openai/gpt-4.1"))
            .await
            .expect("plan");
        assert_eq!(both.candidates.len(), 2, "both accounts start eligible");

        store
            .terminate_connection(
                banned.id,
                rrouter_core::Refusal::Terminated.code(),
                Some("The service has been disabled in this account"),
                Some(403),
            )
            .await
            .expect("terminate");
        store
            .record_connection_refusal_reason(
                pending.id,
                rrouter_core::Refusal::Verification.code(),
                Some("upstream account needs verification: verify your account to continue"),
                Some(403),
            )
            .await
            .expect("record verification reason");

        for model in ["openai/gpt-4.1", "openai/gpt-5-mini"] {
            let plan = planner
                .plan(&catalog(), &store, PlanRequest::new(model))
                .await
                .expect("plan");
            assert_eq!(plan.candidates.len(), 1, "{model}");
            assert_eq!(
                plan.candidates[0].connection, pending.id,
                "the terminated account left {model}'s rotation"
            );
        }
    }

    #[tokio::test]
    async fn team_scope_plans_only_its_own_accounts() {
        let store = Store::open_in_memory().expect("store");
        let alpha = team(&store, "alpha").await;
        let beta = team(&store, "beta").await;
        let alpha_conn = owned(&store, "openai", Some(alpha)).await;
        let beta_conn = owned(&store, "openai", Some(beta)).await;
        let shared = owned(&store, "openai", None).await;
        let planner = Planner::new();

        for (scope, expected) in [(alpha, alpha_conn.id), (beta, beta_conn.id)] {
            let mut req = PlanRequest::new("openai/gpt-4.1");
            req.team_id = Some(scope);
            let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
            assert_eq!(plan.candidates.len(), 1, "team {scope}");
            assert_eq!(plan.candidates[0].connection, expected, "team {scope}");
        }

        let plan = planner
            .plan(&catalog(), &store, PlanRequest::new("openai/gpt-4.1"))
            .await
            .expect("plan");
        let mut ids: Vec<Uuid> = plan.candidates.iter().map(|c| c.connection).collect();
        ids.sort();
        let mut expected = vec![alpha_conn.id, beta_conn.id, shared.id];
        expected.sort();
        assert_eq!(ids, expected, "global keeps every account");
    }

    #[tokio::test]
    async fn team_scope_never_borrows_a_shared_account() {
        let store = Store::open_in_memory().expect("store");
        let alpha = team(&store, "alpha").await;
        let _shared = owned(&store, "openai", None).await;
        let mut req = PlanRequest::new("openai/gpt-4.1");
        req.team_id = Some(alpha);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("a team with no account cannot be served");
        match err {
            Error::NoRoute { detail, .. } => {
                assert!(detail.contains(&alpha.to_string()), "detail was {detail}");
                assert!(detail.contains("team"), "detail was {detail}");
                assert!(
                    detail.contains("shared"),
                    "detail must say shared accounts are ineligible: {detail}"
                );
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn team_without_the_provider_gets_a_scoped_no_route() {
        let store = Store::open_in_memory().expect("store");
        let alpha = team(&store, "alpha").await;
        let _alpha_claude = owned(&store, "claude", Some(alpha)).await;
        let _shared_openai = owned(&store, "openai", None).await;
        let mut req = PlanRequest::new("openai/gpt-4.1");
        req.team_id = Some(alpha);
        let err = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect_err("alpha owns no openai account");
        match err {
            Error::NoRoute { detail, .. } => {
                assert!(detail.contains(&alpha.to_string()), "detail was {detail}");
                assert!(
                    detail.contains("openai/gpt-4.1"),
                    "the resolved target must be named: {detail}"
                );
                assert!(detail.contains("team"), "detail was {detail}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn team_scope_does_not_widen_a_bare_model_to_other_tenants() {
        let store = Store::open_in_memory().expect("store");
        let alpha = team(&store, "alpha").await;
        let beta = team(&store, "beta").await;
        let _alpha_openai = owned(&store, "openai", Some(alpha)).await;
        let _beta_claude = owned(&store, "claude", Some(beta)).await;
        let _shared_groq = owned(&store, "groq", None).await;
        let mut req = PlanRequest::new("mystery-model");
        req.team_id = Some(alpha);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"]);
        assert!(plan.candidates.iter().all(|c| c.model == "mystery-model"));
    }

    fn canary_rule(percent: u8) -> CanaryRule {
        CanaryRule {
            model: "canary-model".to_string(),
            provider: "together".to_string(),
            percent,
        }
    }

    async fn canary_plan(store: &Store, rule: &CanaryRule, seed: u64) -> Plan {
        let mut req = PlanRequest::new("canary-model");
        req.canary = Some(rule);
        req.canary_seed = seed;
        Planner::new()
            .plan(&catalog(), store, req)
            .await
            .expect("plan")
    }

    #[tokio::test]
    async fn canary_split_is_deterministic_and_matches_the_percentage() {
        let store = store_with(&[("openai", 0, 100), ("together", 0, 100)]).await;
        let rule = canary_rule(10);
        let mut promoted = 0usize;
        const SAMPLES: u64 = 300;
        for seed in 0..SAMPLES {
            let first = canary_plan(&store, &rule, seed).await;
            let again = canary_plan(&store, &rule, seed).await;
            assert_eq!(
                first.candidates[0].provider, again.candidates[0].provider,
                "seed {seed} must be stable"
            );
            if first.candidates[0].provider == "together" {
                promoted += 1;
            }
        }
        let rate = promoted as f64 / SAMPLES as f64;
        assert!(
            (0.02..0.22).contains(&rate),
            "roughly one request in ten is promoted, got {rate}"
        );
    }

    #[tokio::test]
    async fn canary_percentage_boundaries_are_exact() {
        let store = store_with(&[("openai", 0, 100), ("together", 0, 100)]).await;
        let never = canary_rule(0);
        let always = canary_rule(100);
        for seed in [0u64, 1, 7, 99, u64::MAX] {
            assert_eq!(
                providers(&canary_plan(&store, &never, seed).await),
                ["openai", "together"],
                "0% never promotes (seed {seed})"
            );
            assert_eq!(
                providers(&canary_plan(&store, &always, seed).await),
                ["together", "openai"],
                "100% always promotes (seed {seed})"
            );
        }
    }

    #[tokio::test]
    async fn canary_never_promotes_across_a_priority_group() {
        let store = store_with(&[("openai", 0, 100), ("together", 1, 100)]).await;
        for seed in [0u64, 3, 42] {
            let plan = canary_plan(&store, &canary_rule(100), seed).await;
            assert_eq!(
                providers(&plan),
                ["openai", "together"],
                "the lower tier stays behind (seed {seed})"
            );
            assert_eq!(plan.candidates[0].priority, 0);
        }
    }

    #[tokio::test]
    async fn canary_respects_the_allowlist_and_policy() {
        let store = store_with(&[("openai", 0, 100), ("together", 0, 100)]).await;
        let rule = canary_rule(100);
        let allowed = vec!["openai/*".to_string()];
        let mut req = PlanRequest::new("canary-model");
        req.canary = Some(&rule);
        req.canary_seed = 42;
        req.allowed_models = Some(&allowed);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"], "the allowlist wins");

        let policy = ProviderPolicy {
            ignore: vec!["together".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("canary-model");
        req.canary = Some(&rule);
        req.canary_seed = 42;
        req.policy = Some(&policy);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["openai"], "the policy wins");
    }

    #[tokio::test]
    async fn canary_respects_team_scope() {
        let store = Store::open_in_memory().expect("store");
        let alpha = team(&store, "alpha").await;
        let beta = team(&store, "beta").await;
        let _alpha_openai = owned(&store, "openai", Some(alpha)).await;
        let _beta_together = owned(&store, "together", Some(beta)).await;

        let rule = canary_rule(100);
        let mut req = PlanRequest::new("canary-model");
        req.canary = Some(&rule);
        req.canary_seed = 42;
        req.team_id = Some(alpha);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(
            providers(&plan),
            ["openai"],
            "beta's account is not eligible"
        );

        let mut req = PlanRequest::new("canary-model");
        req.canary = Some(&rule);
        req.canary_seed = 42;
        req.team_id = Some(beta);
        let plan = Planner::new()
            .plan(&catalog(), &store, req)
            .await
            .expect("plan");
        assert_eq!(providers(&plan), ["together"]);
    }

    #[tokio::test]
    async fn canary_never_adds_a_candidate_and_ignores_other_models() {
        let store = store_with(&[("openai", 0, 100)]).await;
        let plan = canary_plan(&store, &canary_rule(100), 42).await;
        assert_eq!(providers(&plan), ["openai"]);

        let other = CanaryRule {
            model: "another-model".to_string(),
            provider: "together".to_string(),
            percent: 100,
        };
        let plan = canary_plan(&store, &other, 42).await;
        assert_eq!(providers(&plan), ["openai"]);
    }

    #[tokio::test]
    async fn shorthand_codes_resolve_to_their_provider() {
        let store = store_with(&[]).await;
        store
            .seed_provider_profile("opencode-go", "ocg")
            .await
            .expect("seed");
        let profiles = store.list_provider_profiles().await.expect("profiles");
        let providers = RuntimeProviders::from_profiles(&profiles);
        assert_eq!(
            Planner::new().expand_entry_with(&catalog(), "ocg/some-model", &providers),
            vec![("opencode-go".to_string(), "some-model".to_string(), true)]
        );
        assert_eq!(
            Planner::new().expand_entry_with(&catalog(), "openai/gpt-4.1", &providers),
            vec![("openai".to_string(), "gpt-4.1".to_string(), true)]
        );
    }

    #[tokio::test]
    async fn lease_pins_account_across_all_strategies_when_metrics_shift() {
        let store = store_with(&[("openai", 0, 100), ("openai", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let (first, second) = (conns[0].id, conns[1].id);
        let planner = Planner::new();
        let affinity = 0xdead_beef_u64;
        planner.record_lease(affinity, "openai/gpt-4.1", None, first);

        let _busy_a = planner.enter_busy(first);
        let _busy_b = planner.enter_busy(first);

        let ts = now_unix();
        store
            .record_usage(&rrouter_store::UsageRecord {
                ts,
                request_id: Some(Uuid::new_v4()),
                provider: "openai".to_string(),
                model: "gpt-4.1".to_string(),
                connection_id: Some(first),
                latency_ms: 9_000,
                output_tokens: 50_000,
                status: 200,
                ..rrouter_store::UsageRecord::default()
            })
            .await
            .expect("usage first");
        store
            .record_usage(&rrouter_store::UsageRecord {
                ts,
                request_id: Some(Uuid::new_v4()),
                provider: "openai".to_string(),
                model: "gpt-4.1".to_string(),
                connection_id: Some(second),
                latency_ms: 5,
                output_tokens: 1,
                status: 200,
                ..rrouter_store::UsageRecord::default()
            })
            .await
            .expect("usage second");
        store.set_connection_weight(first, 1).await.expect("w1");
        store.set_connection_weight(second, 99).await.expect("w2");

        for strategy in [
            Strategy::Priority,
            Strategy::Weighted,
            Strategy::LeastLatency,
            Strategy::LeastBusy,
            Strategy::UsageBased,
            Strategy::Cheapest,
        ] {
            let mut req = PlanRequest::new("openai/gpt-4.1");
            req.affinity = Some(affinity);
            req.strategy = strategy;
            let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
            assert_eq!(
                plan.candidates[0].connection, first,
                "{strategy:?} must keep leased account first"
            );
        }

        let free_store = Store::open_in_memory().expect("free store");
        let mut free_ids = Vec::new();
        for idx in 0..2 {
            let conn = free_store
                .create_connection(
                    "openai",
                    "api_key",
                    Credentials {
                        api_key: Some(format!("free-{idx}")),
                        free_mode: true,
                        ..Credentials::default()
                    },
                    None,
                )
                .await
                .expect("free conn");
            free_ids.push(conn.id);
        }
        free_store
            .upsert_free_model(&rrouter_store::FreeModel {
                provider: "openai".to_string(),
                model: "gpt-4.1-mini".to_string(),
                free: true,
                price: None,
                source: "manual".to_string(),
                connection_id: None,
                discovered_at: now_unix(),
            })
            .await
            .expect("free model");
        let free_planner = Planner::new();
        let leased_free = free_ids[1];
        let other_free = free_ids[0];
        free_planner.free_rotation().note(leased_free);
        free_planner.record_lease(affinity, "free", None, leased_free);
        let mut spread_req = PlanRequest::new("free");
        spread_req.affinity = Some(affinity);
        let spread_plan = free_planner
            .plan(&catalog(), &free_store, spread_req)
            .await
            .expect("free spread plan");
        assert_eq!(
            spread_plan.candidates[0].connection, other_free,
            "FreeMode prefer=spread must rotate instead of pinning to the leased account"
        );

        free_store
            .save_free_mode_config(
                &serde_json::json!({ "version": 1 }),
                &serde_json::json!({ "enabled": true, "prefer": "cheapest", "per_account_rpm": 2 }),
            )
            .await
            .expect("free cheapest config");
        let cheapest_planner = Planner::new();
        cheapest_planner.free_rotation().note(leased_free);
        cheapest_planner.record_lease(affinity, "free", None, leased_free);
        let mut cheapest_req = PlanRequest::new("free");
        cheapest_req.affinity = Some(affinity);
        let cheapest_plan = cheapest_planner
            .plan(&catalog(), &free_store, cheapest_req)
            .await
            .expect("free cheapest plan");
        assert_eq!(
            cheapest_plan.candidates[0].connection, leased_free,
            "FreeMode prefer=cheapest must keep leased account first when under RPM cap"
        );
        let mut capped_req = PlanRequest::new("free");
        capped_req.affinity = Some(affinity);
        let capped_plan = cheapest_planner
            .plan(&catalog(), &free_store, capped_req)
            .await
            .expect("free capped plan");
        assert_eq!(
            capped_plan.candidates[0].connection, other_free,
            "FreeMode prefer=cheapest must yield when leased account hits RPM cap"
        );
    }

    #[tokio::test]
    async fn headroom_order_keeps_leased_within_hysteresis_and_yields_past_hysteresis_or_reserve() {
        let store = store_with(&[("claude", 0, 100), ("claude", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let (leased_id, peer_id) = (conns[0].id, conns[1].id);
        let planner = Planner::new();
        planner.set_lease_config(LeaseConfig {
            ttl_secs: 300,
            max_entries: 64,
            headroom_hysteresis_delta: 0.15,
        });
        let affinity = 777u64;
        planner.record_lease(affinity, "claude/claude-sonnet-4-5", None, leased_id);

        let mut req = PlanRequest::new("claude/claude-sonnet-4-5");
        req.affinity = Some(affinity);

        let mut within = CapacityHints::new();
        within.insert(leased_id, hint(30.0));
        within.insert(peer_id, hint(20.0));
        let plan = planner
            .plan_with_capacity(&catalog(), &store, req, Some(&within), 90.0)
            .await
            .expect("plan within hysteresis");
        assert_eq!(
            plan.candidates[0].connection, leased_id,
            "10% gap is within 15% hysteresis"
        );

        let mut beyond = CapacityHints::new();
        beyond.insert(leased_id, hint(50.0));
        beyond.insert(peer_id, hint(20.0));
        let plan = planner
            .plan_with_capacity(&catalog(), &store, req, Some(&beyond), 90.0)
            .await
            .expect("plan beyond hysteresis");
        assert_eq!(
            plan.candidates[0].connection, peer_id,
            "30% gap exceeds 15% hysteresis so leased yields"
        );

        let mut over_reserve = CapacityHints::new();
        over_reserve.insert(leased_id, hint(95.0));
        over_reserve.insert(peer_id, hint(92.0));
        let plan = planner
            .plan_with_capacity(&catalog(), &store, req, Some(&over_reserve), 90.0)
            .await
            .expect("plan over reserve");
        assert_eq!(
            plan.candidates[0].connection, peer_id,
            "crossing reserve forces leased account to yield"
        );
    }

    #[tokio::test]
    async fn weighted_rendezvous_hashing_preserves_unleased_sessions_when_account_removed() {
        let store = store_with(&[("openai", 0, 1), ("openai", 0, 2), ("openai", 0, 3)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let (a, b, removed) = (conns[0].id, conns[1].id, conns[2].id);
        let planner = Planner::new();

        let mut before: HashMap<u64, Uuid> = HashMap::new();
        for key in 0..200u64 {
            let mut req = PlanRequest::new("openai/gpt-4.1");
            req.affinity = Some(key);
            req.strategy = Strategy::Weighted;
            let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
            before.insert(key, plan.candidates[0].connection);
        }
        assert!(before.values().any(|&id| id == a));
        assert!(before.values().any(|&id| id == b));
        assert!(before.values().any(|&id| id == removed));

        store
            .set_connection_active(removed, false)
            .await
            .expect("disable");

        for (&key, &prev) in &before {
            let mut req = PlanRequest::new("openai/gpt-4.1");
            req.affinity = Some(key);
            req.strategy = Strategy::Weighted;
            let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
            let now = plan.candidates[0].connection;
            assert_ne!(now, removed);
            if prev != removed {
                assert_eq!(
                    now, prev,
                    "unleased session {key} on surviving account must not remap"
                );
            }
        }
    }

    #[test]
    fn lease_table_evicts_oldest_when_full_and_disables_when_ttl_zero() {
        let table: LeaseTable<(u64, String), Uuid> = LeaseTable::default();
        let ttl = Duration::from_secs(60);
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let third = Uuid::new_v4();

        table.insert_with_ttl((1, "m".to_string()), first, ttl, 2);
        std::thread::sleep(Duration::from_millis(2));
        table.insert_with_ttl((2, "m".to_string()), second, ttl, 2);
        std::thread::sleep(Duration::from_millis(2));
        table.insert_with_ttl((3, "m".to_string()), third, ttl, 2);

        assert_eq!(table.len(), 2);
        assert_eq!(table.get(&(1, "m".to_string())), None);
        assert_eq!(table.get(&(2, "m".to_string())), Some(second));
        assert_eq!(table.get(&(3, "m".to_string())), Some(third));

        let planner = Planner::new();
        planner.set_lease_config(LeaseConfig {
            ttl_secs: 0,
            max_entries: 64,
            headroom_hysteresis_delta: 0.15,
        });
        planner.record_lease(99, "openai/gpt-4.1", None, first);
        assert_eq!(planner.lookup_lease(99, "openai/gpt-4.1", None), None);
        planner.record_combo_lease(99, "smart", 1);
        assert_eq!(planner.lookup_combo_lease(99, "smart"), None);
    }

    #[tokio::test]
    async fn lease_never_bypasses_quota_canary_or_policy() {
        let store = store_with(&[("openai", 0, 100), ("together", 0, 100)]).await;
        let conns = store.list_connections(None).await.expect("connections");
        let (openai_id, together_id) = (conns[0].id, conns[1].id);
        let planner = Planner::new();
        let affinity = 55u64;
        planner.record_lease(affinity, "canary-model", None, openai_id);

        let rule = canary_rule(100);
        let mut req = PlanRequest::new("canary-model");
        req.affinity = Some(affinity);
        req.canary = Some(&rule);
        req.canary_seed = 42;
        let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
        assert_eq!(
            plan.candidates[0].connection, together_id,
            "canary retains precedence over lease"
        );

        let policy = ProviderPolicy {
            order: vec!["together".to_string(), "openai".to_string()],
            ..ProviderPolicy::default()
        };
        let mut req = PlanRequest::new("canary-model");
        req.affinity = Some(affinity);
        req.policy = Some(&policy);
        let plan = planner.plan(&catalog(), &store, req).await.expect("plan");
        assert_eq!(
            plan.candidates[0].connection, together_id,
            "provider policy order retains precedence over lease"
        );
    }
}
