use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection as Sql};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::teams::Team;

use crate::backend::{ConnGuard, DbRow, DbTx, DbValue, PgPool, StoreBackendKind};
use crate::crypto::Cipher;
use crate::db_params;
use crate::migrations;
use crate::pg_migrations;
use crate::read_pool::ReadPool;
use crate::writer::{Writer, WRITER_QUEUE};
use rrouter_auth::{CredentialStore, Credentials};

pub const API_KEY_PREFIX: &str = "sk-rr-";
const API_KEY_SECRET_HEX_LEN: usize = 32;
pub const MAX_API_KEY_NAME: usize = 100;
pub const MAX_CONNECTION_NAME: usize = 80;
pub const MAX_COMBO_ROUTER_MODEL: usize = 200;
pub const CREDENTIAL_CACHE_MAX: usize = 2048;
const PRUNE_CHUNK: i64 = 5000;
const PRUNE_PAUSE: Duration = Duration::from_millis(2);

#[derive(Debug, Clone)]
pub struct Connection {
    pub id: Uuid,
    pub provider: String,
    pub auth_type: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub priority: i32,
    pub weight: u32,
    pub is_active: bool,
    pub credentials: Credentials,
    pub backoff_level: u32,
    pub last_error: Option<String>,
    pub last_error_code: Option<u16>,
    pub last_error_at: Option<i64>,
    pub refusal: Option<String>,
    pub team_id: Option<Uuid>,
    pub owner_user_id: Option<Uuid>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionScope {
    Global,
    Team(Uuid),
}

impl ConnectionScope {
    pub fn for_team(team_id: Option<Uuid>) -> Self {
        match team_id {
            Some(team) => Self::Team(team),
            None => Self::Global,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyScope {
    #[default]
    Inference,
    Admin,
}

impl KeyScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "inference" => Some(Self::Inference),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyKind {
    #[default]
    User,
    Playground,
    Doctor,
}

impl KeyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Playground => "playground",
            Self::Doctor => "doctor",
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            "doctor" => Self::Doctor,
            _ => Self::Playground,
        }
    }

    pub fn is_system(self) -> bool {
        self != Self::User
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKey {
    pub id: Uuid,
    pub key_hash: String,
    pub name: Option<String>,
    pub is_active: bool,
    pub scope: KeyScope,
    pub created_at: i64,
    pub rpm: u32,
    pub tpm: u32,
    pub budget_tokens: u64,
    pub budget_micros: u64,
    pub allowed_models: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub budget_window: BudgetWindow,
    pub guardrails: Option<Guardrails>,
    pub team_id: Option<Uuid>,
    pub owner_user_id: Option<Uuid>,
    pub kind: KeyKind,
    pub last_used_at: i64,
    pub default_group: Option<String>,
}

impl ApiKey {
    pub fn is_live(&self, now: i64) -> bool {
        self.is_active && self.expires_at.is_none_or(|expires_at| now < expires_at)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guardrails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_prompt_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub scan_output: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub redact_pii: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Guardrails {
    pub const MAX_BLOCKED_TERMS: usize = 200;
    pub const MAX_TERM_CHARS: usize = 200;

    pub fn is_empty(&self) -> bool {
        self.max_prompt_chars.is_none()
            && self.blocked.is_empty()
            && !self.scan_output
            && !self.redact_pii
    }

    pub fn validate(&self) -> Result<()> {
        if self.blocked.len() > Self::MAX_BLOCKED_TERMS {
            return Err(Error::BadRequest(format!(
                "guardrails.blocked allows at most {} terms, got {}",
                Self::MAX_BLOCKED_TERMS,
                self.blocked.len()
            )));
        }
        for term in &self.blocked {
            if term.is_empty() {
                return Err(Error::BadRequest(
                    "guardrails.blocked terms must not be empty".into(),
                ));
            }
            if term.chars().count() > Self::MAX_TERM_CHARS {
                return Err(Error::BadRequest(format!(
                    "guardrails.blocked terms are limited to {} characters",
                    Self::MAX_TERM_CHARS
                )));
            }
        }
        Ok(())
    }

    pub fn scans_output(&self) -> bool {
        self.scan_output && !self.blocked.is_empty()
    }

    pub fn hit(&self, text: &str) -> Option<&str> {
        if self.blocked.is_empty() {
            return None;
        }
        let haystack = text.to_lowercase();
        self.blocked
            .iter()
            .find(|term| haystack.contains(&term.to_lowercase()))
            .map(String::as_str)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyPatch {
    pub is_active: Option<bool>,
    pub name: Option<Option<String>>,
    pub scope: Option<KeyScope>,
    pub rpm: Option<u32>,
    pub tpm: Option<u32>,
    pub budget_tokens: Option<u64>,
    pub budget_micros: Option<u64>,
    pub allowed_models: Option<Option<Vec<String>>>,
    pub expires_at: Option<Option<i64>>,
    pub budget_window: Option<BudgetWindow>,
    pub guardrails: Option<Option<Guardrails>>,
    pub owner_user_id: Option<Option<Uuid>>,
    pub default_group: Option<Option<String>>,
}

impl ApiKeyPatch {
    pub fn apply(&self, key: &mut ApiKey) {
        if let Some(v) = self.is_active {
            key.is_active = v;
        }
        if let Some(name) = &self.name {
            key.name = name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string);
        }
        if let Some(v) = self.scope {
            key.scope = v;
        }
        if let Some(v) = self.rpm {
            key.rpm = v;
        }
        if let Some(v) = self.tpm {
            key.tpm = v;
        }
        if let Some(v) = self.budget_tokens {
            key.budget_tokens = v;
        }
        if let Some(v) = self.budget_micros {
            key.budget_micros = v;
        }
        if let Some(v) = &self.allowed_models {
            key.allowed_models = v.clone();
        }
        if let Some(v) = self.expires_at {
            key.expires_at = v;
        }
        if let Some(v) = self.budget_window {
            key.budget_window = v;
        }
        if let Some(v) = &self.guardrails {
            key.guardrails = v.clone().filter(|g| !g.is_empty());
        }
        if let Some(v) = self.owner_user_id {
            key.owner_user_id = v;
        }
        if let Some(v) = &self.default_group {
            key.default_group = v
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BudgetWindow {
    #[default]
    Total,
    Daily,
    Weekly,
    Monthly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuota {
    pub connection_id: Uuid,
    pub window: BudgetWindow,
    pub max_requests: u64,
    pub max_tokens: u64,
    pub max_cost_micros: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountUsage {
    pub connection_id: Uuid,
    pub requests: u64,
    pub tokens: u64,
    pub cost_micros: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuotaState {
    pub quota: AccountQuota,
    pub usage: AccountUsage,
    pub exhausted: bool,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExhaustedAccounts {
    pub connections: std::collections::HashSet<Uuid>,
    pub retry_after_secs: Option<u64>,
}

impl BudgetWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Total => "total",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "total" => Some(Self::Total),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

pub fn window_start(window: BudgetWindow, now: i64) -> Option<i64> {
    const DAY: i64 = 86_400;
    let days = now.div_euclid(DAY);
    let first_day = match window {
        BudgetWindow::Total => return None,
        BudgetWindow::Daily => days,
        BudgetWindow::Weekly => days - (days + 3).rem_euclid(7),
        BudgetWindow::Monthly => {
            let (year, month, _) = civil_from_days(days);
            days_from_civil(year, month, 1)
        }
    };
    Some(first_day * DAY)
}

pub fn window_reset(window: BudgetWindow, start: i64) -> Option<i64> {
    const DAY: i64 = 86_400;
    match window {
        BudgetWindow::Total => None,
        BudgetWindow::Daily => Some(start + DAY),
        BudgetWindow::Weekly => Some(start + 7 * DAY),
        BudgetWindow::Monthly => {
            let (year, month, _) = civil_from_days(start.div_euclid(DAY));
            let next_month = if month == 12 {
                days_from_civil(year + 1, 1, 1)
            } else {
                days_from_civil(year, month + 1, 1)
            };
            Some(next_month * DAY)
        }
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAlias {
    pub alias: String,
    pub target: String,
}

pub const MAX_QUOTA_PING_MODEL: usize = 200;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaPingMode {
    Off,
    Reset,
    Schedule,
    Smart,
}

impl QuotaPingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Reset => "reset",
            Self::Schedule => "schedule",
            Self::Smart => "smart",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "off" => Some(Self::Off),
            "reset" => Some(Self::Reset),
            "schedule" => Some(Self::Schedule),
            "smart" => Some(Self::Smart),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Off)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaPing {
    pub connection_id: Uuid,
    pub mode: QuotaPingMode,
    pub anchor: String,
    pub timezone: String,
    pub window_hours: f64,
    pub slots_per_day: u32,
    pub ping_model: Option<String>,
    pub last_ping_at: Option<i64>,
    pub last_ping_reset_at: Option<i64>,
    pub last_ping_slot: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

impl QuotaPing {
    pub fn defaults(connection_id: Uuid) -> Self {
        Self {
            connection_id,
            mode: QuotaPingMode::Off,
            anchor: "09:30".into(),
            timezone: "UTC".into(),
            window_hours: 5.0,
            slots_per_day: 3,
            ping_model: None,
            last_ping_at: None,
            last_ping_reset_at: None,
            last_ping_slot: None,
            last_error: None,
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyModel {
    pub from: String,
    pub to: String,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplate {
    pub id: String,
    pub name: String,
    pub body: String,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateVersion {
    pub version: i64,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub caps: serde_json::Value,
    pub cost: Option<serde_json::Value>,
    pub source: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelCost {
    pub provider: String,
    pub cost: serde_json::Value,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FreeModel {
    pub provider: String,
    pub model: String,
    pub free: bool,
    pub price: Option<f64>,
    pub source: String,
    pub connection_id: Option<Uuid>,
    pub discovered_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FreeModeConfig {
    pub document: serde_json::Value,
    pub routing: serde_json::Value,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderProfile {
    pub provider: String,
    pub code: String,
    pub display: Option<String>,
    pub dialect: Option<String>,
    pub base_url: Option<String>,
    pub created_at: i64,
    pub currency: String,
    pub usd_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyCustomEndpoint {
    pub connection_id: Uuid,
    pub provider: String,
    pub name: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRecord {
    pub id: Option<i64>,
    pub ts: i64,
    pub request_id: Option<Uuid>,
    pub trace_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub connection_id: Option<Uuid>,
    pub endpoint: Option<String>,
    pub key_id: Option<Uuid>,
    pub cost_micros: u64,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
    pub cache_write_tokens: u32,
    pub latency_ms: u32,
    pub ttft_ms: u32,
    pub upstream_ms: u32,
    pub status: u16,
    pub streamed: bool,
    pub error: Option<String>,
    pub requested_model: Option<String>,
    pub finish_reason: Option<String>,
    pub reasoning_effort: Option<String>,
    pub reasoning_tokens: u32,
    pub session_id: Option<String>,
    pub end_user: Option<String>,
    pub tag: Option<String>,
    pub fallback_reason: Option<String>,
    pub unrouted_reason: Option<String>,
    pub resolved_ref: Option<String>,
    pub route_trail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    Success,
    Error,
}

impl StatusFilter {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageQuery {
    pub since: Option<i64>,
    pub before_ts: Option<i64>,
    pub before_id: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub bare_model: Option<String>,
    pub key_id: Option<Uuid>,
    pub status: Option<StatusFilter>,
    pub session_id: Option<String>,
    pub end_user: Option<String>,
    pub tag: Option<String>,
    pub limit: usize,
}

pub const MAX_ATTRIBUTION_ROWS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageDimension {
    Session,
    EndUser,
    Tag,
}

impl UsageDimension {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::EndUser => "end_user",
            Self::Tag => "tag",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "session" | "session_id" => Some(Self::Session),
            "user" | "end_user" | "end-user" => Some(Self::EndUser),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Session => "session_id",
            Self::EndUser => "end_user",
            Self::Tag => "tag",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAttributionQuery {
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub session_id: Option<String>,
    pub end_user: Option<String>,
    pub tag: Option<String>,
    pub group_by: UsageDimension,
    pub limit: usize,
}

impl Default for UsageAttributionQuery {
    fn default() -> Self {
        Self {
            since: None,
            until: None,
            session_id: None,
            end_user: None,
            tag: None,
            group_by: UsageDimension::Session,
            limit: MAX_ATTRIBUTION_ROWS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAttributionSummary {
    pub value: Option<String>,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Key,
    Team,
}

impl BudgetScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Team => "team",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetUtilisation {
    pub scope: BudgetScope,
    pub id: Uuid,
    pub team_id: Option<Uuid>,
    pub name: String,
    pub window: BudgetWindow,
    pub window_start: Option<i64>,
    pub resets_at: Option<i64>,
    pub tokens_used: u64,
    pub tokens_limit: u64,
    pub cost_micros_used: u64,
    pub cost_micros_limit: u64,
}

impl BudgetUtilisation {
    pub fn tokens_ratio(&self) -> Option<f64> {
        (self.tokens_limit > 0).then(|| self.tokens_used as f64 / self.tokens_limit as f64)
    }

    pub fn cost_ratio(&self) -> Option<f64> {
        (self.cost_micros_limit > 0)
            .then(|| self.cost_micros_used as f64 / self.cost_micros_limit as f64)
    }

    pub fn ratio(&self) -> Option<f64> {
        match (self.tokens_ratio(), self.cost_ratio()) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRecord {
    pub id: Option<i64>,
    pub request_id: Uuid,
    pub ts: i64,
    pub attempt: u32,
    pub provider: String,
    pub model: String,
    pub connection_id: Option<Uuid>,
    pub status: u16,
    pub error: Option<String>,
    pub latency_ms: u32,
    pub key_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub key: String,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub hits: u32,
}

pub const SEMANTIC_BODY_FORMAT_CANONICAL: &str = "canonical_v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheEntry {
    pub prompt_hash: String,
    pub embedding_model: String,
    pub provider: String,
    pub model: String,
    pub scope_key: String,
    pub constraint_hash: String,
    pub body_format: String,
    pub embedding: Vec<u8>,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticCacheScope<'a> {
    pub embedding_model: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub scope_key: &'a str,
    pub constraint_hash: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheHit {
    pub body: String,
    pub body_format: String,
}

pub type SemanticCacheRow = (i64, String, String, String, i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheCandidate {
    pub id: i64,
    pub embedding: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub request_headers: Option<String>,
    pub request_body: String,
    pub response_body: Option<String>,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub request_truncated: bool,
    pub response_truncated: bool,
    pub request_anatomy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionEvent {
    pub ts: i64,
    pub request_id: Option<Uuid>,
    pub key_id: Option<Uuid>,
    pub rtk_before: u64,
    pub rtk_after: u64,
    pub caveman: bool,
    pub context_before: u64,
    pub context_after: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompressionSummary {
    pub requests: u64,
    pub rtk_requests: u64,
    pub rtk_before: u64,
    pub rtk_after: u64,
    pub caveman_requests: u64,
    pub context_requests: u64,
    pub context_before: u64,
    pub context_after: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshotRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub session_key: String,
    pub client: String,
    pub dialect: String,
    pub model: String,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub messages_count: u64,
    pub results_tokens: u64,
    pub oversized_results_count: u64,
    pub oversized_results_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupRecord {
    pub request_id: Uuid,
    pub group_name: String,
    pub group_kind: String,
    pub declared_tools: u64,
    pub declared_tokens: u64,
    pub called_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshotRow {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub session_key: String,
    pub client: String,
    pub dialect: String,
    pub model: String,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub messages_count: u64,
    pub results_tokens: u64,
    pub oversized_results_count: u64,
    pub oversized_results_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupRow {
    pub request_id: Uuid,
    pub session_key: String,
    pub client: String,
    pub group_name: String,
    pub group_kind: String,
    pub declared_tools: u64,
    pub declared_tokens: u64,
    pub called_count: u64,
    pub provider: Option<String>,
    pub usage_model: Option<String>,
    pub cost_micros: u64,
    pub usage_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContextSnapshotSummary {
    pub requests: u64,
    pub sessions: u64,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub oversized_requests: u64,
    pub oversized_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextClientSummary {
    pub client: String,
    pub requests: u64,
    pub sessions: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupSummary {
    pub group_name: String,
    pub group_kind: String,
    pub requests: u64,
    pub sessions: u64,
    pub declared_tools: u64,
    pub total_tokens: u64,
    pub calls: u64,
    pub called_sessions: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextToolGroupPricing {
    pub group_name: String,
    pub provider: Option<String>,
    pub usage_model: Option<String>,
    pub declared_tokens: u64,
    pub fallback_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextClientUnused {
    pub client: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorStart {
    Started(DoctorRun),
    Running,
    Cooldown(i64),
    Skipped,
}

const DOCTOR_LEASE: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRun {
    pub id: Uuid,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub status: String,
    pub mode: String,
    pub model: Option<String>,
    pub error: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DoctorFinding {
    pub run_id: Uuid,
    pub fingerprint: String,
    pub source: String,
    pub severity: String,
    pub priority: u32,
    pub title: String,
    pub explanation: String,
    pub action: String,
    pub est_tokens_saved: Option<u64>,
    pub est_usd_cached: Option<f64>,
    pub est_usd_uncached: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorDismissal {
    pub fingerprint: String,
    pub dismissed_at: i64,
    pub dismissed_by: Option<String>,
    pub tokens_at_dismissal: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageModelBucket {
    pub start: i64,
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummary {
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummaryByConnection {
    pub connection_id: Option<Uuid>,
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnroutedReason {
    pub reason: String,
    pub requests: u64,
    pub last_ts: Option<i64>,
    pub sample_model: Option<String>,
    pub sample_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBucket {
    pub start: i64,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Default)]
struct CredentialCacheEntries {
    generation: u64,
    by_id: HashMap<Uuid, Credentials>,
}

#[derive(Default)]
struct CredentialCache {
    entries: RwLock<CredentialCacheEntries>,
    hits: AtomicU64,
    loads: AtomicU64,
}

impl CredentialCache {
    fn get(&self, id: Uuid, generation: u64) -> Option<Credentials> {
        let guard = self
            .entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.generation != generation {
            return None;
        }
        guard.by_id.get(&id).cloned()
    }

    fn insert(&self, id: Uuid, generation: u64, creds: Credentials) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.generation != generation {
            guard.by_id.clear();
            guard.generation = generation;
        }
        if guard.by_id.len() >= CREDENTIAL_CACHE_MAX && !guard.by_id.contains_key(&id) {
            return;
        }
        guard.by_id.insert(id, creds);
    }

    fn remove(&self, id: Uuid) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.by_id.remove(&id);
    }

    fn clear(&self) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.by_id.clear();
    }

    fn len(&self) -> usize {
        self.entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .by_id
            .len()
    }
}

#[derive(Clone)]
enum StoreInner {
    Sqlite {
        conn: Arc<Mutex<Sql>>,
        readers: Option<Arc<ReadPool>>,
    },
    Postgres {
        pool: Arc<PgPool>,
    },
}

#[derive(Clone)]
pub struct Store {
    inner: StoreInner,
    cipher: Arc<Cipher>,
    writer: Arc<Writer>,
    config_generation: Arc<AtomicU64>,
    credentials: Arc<CredentialCache>,
    read_queries: Arc<AtomicU64>,
    write_queries: Arc<AtomicU64>,
    semantic_puts: Arc<AtomicU64>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("backend", &self.backend_kind())
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn open(path: &Path, master_key: Option<String>) -> Result<Self> {
        Self::open_with_readers(path, master_key, default_read_pool_size())
    }

    pub fn open_with_readers(
        path: &Path,
        master_key: Option<String>,
        readers: usize,
    ) -> Result<Self> {
        let data_dir = data_dir_for(path)?;
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| Error::Store(format!("create data dir {}: {e}", data_dir.display())))?;
        let cipher = match master_key {
            Some(k) => Cipher::from_hex(&k)?,
            None => Cipher::load_or_create_file(&data_dir)?,
        };
        Self::open_with(path, cipher, readers)
    }

    pub fn open_postgres(
        url: &str,
        master_key: Option<String>,
        max_connections: usize,
    ) -> Result<Self> {
        let raw_key = master_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::Store(
                    "RROUTER_MASTER_KEY is required when using Postgres so every replica shares \
                     one credential encryption key"
                        .into(),
                )
            })?;
        let cipher = Cipher::from_hex(raw_key)?;
        let pool = PgPool::open(url, max_connections)?;
        {
            let mut client = pool.lease()?;
            client.with_client(pg_migrations::migrate)?;
        }
        let writer = Writer::start_postgres(Arc::clone(&pool), WRITER_QUEUE);
        Ok(Self {
            inner: StoreInner::Postgres { pool },
            cipher: Arc::new(cipher),
            writer,
            config_generation: Arc::new(AtomicU64::new(0)),
            credentials: Arc::new(CredentialCache::default()),
            read_queries: Arc::new(AtomicU64::new(0)),
            write_queries: Arc::new(AtomicU64::new(0)),
            semantic_puts: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        crate::read_pool::init_memstatus();
        let key =
            <aes_gcm::Aes256Gcm as aes_gcm::aead::KeyInit>::generate_key(&mut rand::rngs::OsRng);
        let cipher = Cipher::from_bytes(&key)?;
        let mut conn = Sql::open_in_memory().map_err(migrations::db_err)?;
        Self::configure(&conn)?;
        migrations::migrate(&mut conn)?;
        Ok(Self::assemble(conn, cipher, WRITER_QUEUE, None))
    }

    fn assemble(conn: Sql, cipher: Cipher, queue: usize, readers: Option<Arc<ReadPool>>) -> Self {
        let conn = Arc::new(Mutex::new(conn));
        let writer = Writer::start(conn.clone(), queue);
        Self {
            inner: StoreInner::Sqlite { conn, readers },
            cipher: Arc::new(cipher),
            writer,
            config_generation: Arc::new(AtomicU64::new(0)),
            credentials: Arc::new(CredentialCache::default()),
            read_queries: Arc::new(AtomicU64::new(0)),
            write_queries: Arc::new(AtomicU64::new(0)),
            semantic_puts: Arc::new(AtomicU64::new(0)),
        }
    }

    #[cfg(test)]
    pub(crate) fn open_in_memory_with_queue(queue: usize) -> Result<Self> {
        crate::read_pool::init_memstatus();
        let key =
            <aes_gcm::Aes256Gcm as aes_gcm::aead::KeyInit>::generate_key(&mut rand::rngs::OsRng);
        let cipher = Cipher::from_bytes(&key)?;
        let mut conn = Sql::open_in_memory().map_err(migrations::db_err)?;
        Self::configure(&conn)?;
        migrations::migrate(&mut conn)?;
        Ok(Self::assemble(conn, cipher, queue, None))
    }

    fn open_with(path: &Path, cipher: Cipher, readers: usize) -> Result<Self> {
        crate::read_pool::init_memstatus();
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Sql::open_with_flags(path, flags)
            .map_err(|e| Error::Store(format!("open database {}: {e}", path.display())))?;
        Self::configure(&conn)?;
        migrations::migrate(&mut conn)?;
        let readers = match readers {
            0 => None,
            size => Some(ReadPool::open(path, size)?),
        };
        Ok(Self::assemble(conn, cipher, WRITER_QUEUE, readers))
    }

    pub fn is_postgres(&self) -> bool {
        matches!(self.inner, StoreInner::Postgres { .. })
    }

    pub fn backend_kind(&self) -> StoreBackendKind {
        match self.inner {
            StoreInner::Sqlite { .. } => StoreBackendKind::Sqlite,
            StoreInner::Postgres { .. } => StoreBackendKind::Postgres,
        }
    }

    pub fn read_pool_size(&self) -> usize {
        match &self.inner {
            StoreInner::Sqlite { readers, .. } => readers.as_ref().map_or(0, |pool| pool.size()),
            StoreInner::Postgres { pool } => pool.size(),
        }
    }

    pub fn config_generation(&self) -> u64 {
        self.config_generation.load(Ordering::Acquire)
    }

    pub fn read_query_count(&self) -> u64 {
        self.read_queries.load(Ordering::Relaxed)
    }

    pub fn read_peak_in_flight(&self) -> usize {
        match &self.inner {
            StoreInner::Sqlite { readers, .. } => {
                readers.as_ref().map_or(0, |pool| pool.peak_in_flight())
            }
            StoreInner::Postgres { pool } => pool.peak_in_flight(),
        }
    }

    pub fn write_query_count(&self) -> u64 {
        self.write_queries.load(Ordering::Relaxed)
    }

    pub fn lock_writer_for_test(&self) -> impl Drop + '_ {
        self.conn()
    }

    pub(crate) fn bump_config(&self) {
        self.config_generation.fetch_add(1, Ordering::Release);
    }

    pub fn credential_cache_hits(&self) -> u64 {
        self.credentials.hits.load(Ordering::Relaxed)
    }

    pub fn credential_cache_loads(&self) -> u64 {
        self.credentials.loads.load(Ordering::Relaxed)
    }

    pub fn credential_cache_len(&self) -> usize {
        self.credentials.len()
    }

    pub(crate) fn invalidate_credential(&self, id: Uuid) {
        self.credentials.remove(id);
    }

    pub(crate) fn clear_credential_cache(&self) {
        self.credentials.clear();
    }

    pub async fn load_credentials(&self, id: Uuid) -> Result<Credentials> {
        let generation = self.config_generation();
        if let Some(cached) = self.credentials.get(id, generation) {
            self.credentials.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(cached);
        }
        self.credentials.loads.fetch_add(1, Ordering::Relaxed);
        let creds = self
            .get_connection(id)
            .await?
            .map(|c| c.credentials)
            .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;
        if self.config_generation() == generation {
            self.credentials.insert(id, generation, creds.clone());
        }
        Ok(creds)
    }

    fn configure(conn: &Sql) -> Result<()> {
        conn.set_prepared_statement_cache_capacity(crate::read_pool::STATEMENT_CACHE);
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(migrations::db_err)?;
        conn.execute_batch(crate::read_pool::CONNECTION_PRAGMAS)
            .map_err(migrations::db_err)
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Sql> {
        match &self.inner {
            StoreInner::Sqlite { conn, .. } => conn.lock().unwrap_or_else(|p| p.into_inner()),
            StoreInner::Postgres { .. } => {
                panic!("Store::conn() called on Postgres backend; use db_conn()")
            }
        }
    }

    pub(crate) fn db_conn(&self) -> Result<ConnGuard<'_>> {
        match &self.inner {
            StoreInner::Sqlite { conn, .. } => Ok(ConnGuard::Sqlite(
                conn.lock().unwrap_or_else(|p| p.into_inner()),
            )),
            StoreInner::Postgres { pool } => Ok(ConnGuard::Postgres(pool.lease()?)),
        }
    }

    pub(crate) fn read_conn(&self) -> Result<ConnGuard<'_>> {
        match &self.inner {
            StoreInner::Sqlite {
                readers: Some(pool),
                ..
            } => Ok(ConnGuard::SqliteRead(pool.lease())),
            StoreInner::Sqlite {
                conn,
                readers: None,
            } => Ok(ConnGuard::Sqlite(
                conn.lock().unwrap_or_else(|p| p.into_inner()),
            )),
            StoreInner::Postgres { pool } => Ok(ConnGuard::Postgres(pool.lease()?)),
        }
    }

    pub async fn get_kv_setting(&self, key: &str) -> Result<Option<String>> {
        let key_owned = key.to_string();
        db(self, move |s| {
            let mut conn = s.read_conn()?;
            conn.query_optional(
                "SELECT value FROM kv_settings WHERE key = ?1",
                crate::db_params![key_owned],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn set_kv_setting(&self, key: &str, value: &str) -> Result<()> {
        let key_owned = key.to_string();
        let value_owned = value.to_string();
        db(self, move |s| {
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO kv_settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                crate::db_params![key_owned, value_owned],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn drain(&self) -> Result<()> {
        self.writer.drain().await
    }

    pub fn try_queue_usage(&self, r: &UsageRecord) -> bool {
        self.writer.try_usage(r)
    }

    pub fn try_queue_attempt(&self, a: &AttemptRecord) -> bool {
        self.writer.try_attempt(a)
    }

    pub fn try_queue_connection_latency(&self, id: Uuid, latency_ms: u32) -> bool {
        self.writer.try_connection_latency(id, latency_ms, now())
    }

    pub fn writer_rejected(&self) -> u64 {
        self.writer.rejected()
    }

    pub async fn set_account_quota(&self, quota: &AccountQuota) -> Result<()> {
        let quota_owned = quota.clone();
        crate::store::db(self, move |s| -> Result<()> {
            let quota = &quota_owned;

            s.db_conn()?.execute(
                "INSERT INTO account_quotas \
                 (connection_id, window, max_requests, max_tokens, max_cost_micros, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(connection_id) DO UPDATE SET window = excluded.window, \
                 max_requests = excluded.max_requests, max_tokens = excluded.max_tokens, \
                 max_cost_micros = excluded.max_cost_micros, updated_at = excluded.updated_at",
                db_params![
                    quota.connection_id.to_string(),
                    quota.window.as_str(),
                    quota.max_requests.min(i64::MAX as u64) as i64,
                    quota.max_tokens.min(i64::MAX as u64) as i64,
                    quota.max_cost_micros.min(i64::MAX as u64) as i64,
                    now(),
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn clear_account_quota(&self, id: Uuid) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            s.db_conn()?.execute(
                "DELETE FROM account_quotas WHERE connection_id = ?1",
                db_params![id.to_string()],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn account_quotas(&self) -> Result<Vec<AccountQuota>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<AccountQuota>> {
            conn.query_all(
                "SELECT connection_id, window, max_requests, max_tokens, max_cost_micros \
                 FROM account_quotas ORDER BY connection_id",
                db_params![],
                |r| {
                    Ok(AccountQuota {
                        connection_id: Uuid::parse_str(&r.get::<String>(0)?).unwrap_or_default(),
                        window: BudgetWindow::from_stored(&r.get::<String>(1)?),
                        max_requests: r.get::<i64>(2)?.max(0) as u64,
                        max_tokens: r.get::<i64>(3)?.max(0) as u64,
                        max_cost_micros: r.get::<i64>(4)?.max(0) as u64,
                    })
                },
            )
        })
        .await
    }

    pub async fn account_usage_by_connection(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, AccountUsage>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, AccountUsage>> {
                let rows = conn.query_all(
                    "SELECT connection_id, count(*), \
                     CAST(COALESCE(sum(input_tokens + output_tokens + \
                     cache_read_tokens + cache_write_tokens), 0) AS BIGINT), \
                     CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                     WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| {
                        Ok((
                            r.get::<String>(0)?,
                            r.get::<i64>(1)?,
                            r.get::<i64>(2)?,
                            r.get::<i64>(3)?,
                        ))
                    },
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, requests, tokens, cost_micros) in rows {
                    let Ok(id) = Uuid::parse_str(&raw) else {
                        continue;
                    };
                    out.insert(
                        id,
                        AccountUsage {
                            connection_id: id,
                            requests: requests.max(0) as u64,
                            tokens: tokens.max(0) as u64,
                            cost_micros: cost_micros.max(0) as u64,
                        },
                    );
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn account_quota_states(&self) -> Result<Vec<AccountQuotaState>> {
        let quotas = self.account_quotas().await?;
        self.account_quota_states_for(&quotas).await
    }

    pub async fn account_quota_states_for(
        &self,
        quotas: &[AccountQuota],
    ) -> Result<Vec<AccountQuotaState>> {
        if quotas.is_empty() {
            return Ok(Vec::new());
        }
        let now = now();
        let mut spent: std::collections::HashMap<
            Option<i64>,
            std::collections::HashMap<Uuid, AccountUsage>,
        > = std::collections::HashMap::new();
        let mut states = Vec::with_capacity(quotas.len());
        for quota in quotas {
            let since = window_start(quota.window, now);
            if let std::collections::hash_map::Entry::Vacant(slot) = spent.entry(since) {
                slot.insert(self.account_usage_by_connection(since).await?);
            }
            let usage = spent
                .get(&since)
                .and_then(|m| m.get(&quota.connection_id))
                .cloned()
                .unwrap_or(AccountUsage {
                    connection_id: quota.connection_id,
                    ..AccountUsage::default()
                });
            let exhausted = (quota.max_requests > 0 && usage.requests >= quota.max_requests)
                || (quota.max_tokens > 0 && usage.tokens >= quota.max_tokens)
                || (quota.max_cost_micros > 0 && usage.cost_micros >= quota.max_cost_micros);
            let resets_at = since.and_then(|start| window_reset(quota.window, start));
            states.push(AccountQuotaState {
                quota: quota.clone(),
                usage,
                exhausted,
                resets_at,
            });
        }
        Ok(states)
    }

    pub async fn exhausted_accounts(&self) -> Result<ExhaustedAccounts> {
        let now = now();
        let mut out = ExhaustedAccounts::default();
        for state in self.account_quota_states().await? {
            if !state.exhausted {
                continue;
            }
            out.connections.insert(state.quota.connection_id);
            let wait = state
                .resets_at
                .map(|reset| (reset - now).max(1) as u64)
                .unwrap_or(60);
            out.retry_after_secs = Some(out.retry_after_secs.map_or(wait, |s| s.min(wait)));
        }
        Ok(out)
    }

    pub async fn create_connection(
        &self,
        provider: &str,
        auth_type: &str,
        credentials: Credentials,
        name: Option<&str>,
    ) -> Result<Connection> {
        self.create_connection_owned(provider, auth_type, credentials, name, None, None)
            .await
    }

    pub async fn create_connection_owned(
        &self,
        provider: &str,
        auth_type: &str,
        credentials: Credentials,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<Connection> {
        let provider_owned = provider.to_string();
        let auth_type_owned = auth_type.to_string();
        let name_owned = name.map(str::to_owned);
        crate::store::db_async(self, move |s| async move {
            let provider = provider_owned.as_str();
            let auth_type = auth_type_owned.as_str();
            let name = name_owned.as_deref();

            if let Some(team) = team_id {
                if s.team(team).await?.is_none() {
                    return Err(Error::NotFound(format!("team {team}")));
                }
            }
            let id = Uuid::new_v4();
            let blob = s.seal(&id, &credentials)?;
            let now = now();
            let email = credentials.account_label.clone();
            {
                s.db_conn()?.execute(
                    "INSERT INTO connections \
                     (id, provider, auth_type, name, email, priority, is_active, data, backoff_level, \
                      created_at, updated_at, team_id, owner_user_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 1, ?6, 0, ?7, ?7, ?8, ?9)",
                    db_params![
                        id.to_string(),
                        provider,
                        auth_type,
                        name,
                        email,
                        blob,
                        now,
                        team_id.map(|t| t.to_string()),
                        owner_user_id.map(|u| u.to_string())
                    ],
                )?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::Store("connection vanished after insert".to_string()))
        })
        .await
    }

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
        crate::store::db(self, move |s| -> Result<()> {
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

    pub async fn get_connection(&self, id: Uuid) -> Result<Option<Connection>> {
        crate::store::db_read_conn(self, move |s, conn| -> Result<Option<Connection>> {
            let blob = conn.query_optional(
                &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                db_params![id.to_string()],
                row_to_connection,
            )?;
            blob.map(|raw| s.decode(raw)).transpose()
        })
        .await
    }

    pub async fn list_connections(&self, provider: Option<&str>) -> Result<Vec<Connection>> {
        self.list_connections_scoped(ConnectionScope::Global, provider)
            .await
    }

    pub async fn list_connections_scoped(
        &self,
        scope: ConnectionScope,
        provider: Option<&str>,
    ) -> Result<Vec<Connection>> {
        let provider_owned = provider.map(str::to_owned);
        crate::store::db_read_conn(self, move |s, conn| -> Result<Vec<Connection>> {
            let provider = provider_owned.as_deref();

            let mut where_: Vec<String> = Vec::new();
            let mut args: Vec<DbValue> = Vec::new();
            if let Some(provider) = provider {
                args.push(DbValue::Text(provider.to_string()));
                where_.push(format!("provider = ?{}", args.len()));
            }
            if let ConnectionScope::Team(team) = scope {
                args.push(DbValue::Text(team.to_string()));
                where_.push(format!("team_id = ?{}", args.len()));
            }
            let filter = if where_.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", where_.join(" AND "))
            };
            let order = if provider.is_some() {
                " ORDER BY priority ASC, created_at ASC"
            } else {
                " ORDER BY provider ASC, priority ASC, created_at ASC"
            };
            let raws = conn.query_all(
                &format!("SELECT {CONN_COLUMNS} FROM connections{filter}{order}"),
                &args,
                row_to_connection,
            )?;
            raws.into_iter().map(|raw| s.decode(raw)).collect()
        })
        .await
    }

    pub async fn merge_credentials(&self, id: Uuid, patch: Credentials) -> Result<Connection> {
        crate::store::db_async(self, move |s| async move {
            {
                let mut conn = s.db_conn()?;
                let mut tx = conn.transaction()?;
                let raw = tx
                    .query_optional(
                        &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                        db_params![id.to_string()],
                        row_to_connection,
                    )?
                    .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;

                let mut merged = s.decode(raw)?.credentials;
                merge_into(&mut merged, patch);
                let blob = s.seal(&id, &merged)?;
                if let Some(label) = merged.account_label.clone() {
                    tx.execute(
                        "UPDATE connections SET email = ?2, updated_at = ?3 WHERE id = ?1",
                        db_params![id.to_string(), label, now()],
                    )?;
                }
                tx.execute(
                    "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                    db_params![id.to_string(), blob, now()],
                )?;
                tx.commit()?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))
        })
        .await
    }

    pub async fn update_connection_status(
        &self,
        id: Uuid,
        backoff_level: u32,
        last_error: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let last_error_owned = last_error.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let last_error = last_error_owned.as_deref();

            let now = now();
            let n = s.db_conn()?.execute(
                "UPDATE connections SET backoff_level = ?2, last_error = ?3, last_error_code = ?4, \
                 last_error_at = ?5, updated_at = ?5 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    backoff_level,
                    last_error,
                    code.map(i64::from),
                    now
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

    pub async fn terminate_connection(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let refusal_owned = refusal.to_string();
        let reason_owned = reason.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let refusal = refusal_owned.as_str();
            let reason = reason_owned.as_deref();

            let now = now();
            let n = s.db_conn()?.execute(
                "UPDATE connections SET is_active = 0, refusal = ?2, backoff_level = 0, \
                 last_error = ?3, last_error_code = ?4, last_error_at = ?5, updated_at = ?5 \
                 WHERE id = ?1",
                db_params![id.to_string(), refusal, reason, code.map(i64::from), now],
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

    pub async fn record_connection_refusal_reason(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let refusal_owned = refusal.to_string();
        let reason_owned = reason.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let refusal = refusal_owned.as_str();
            let reason = reason_owned.as_deref();

            let mut conn = s.db_conn()?;
            let reason = match reason.map(str::trim).filter(|text| !text.is_empty()) {
                Some(text) => format!("{refusal}: {text}"),
                None => refusal.to_string(),
            };
            let now = now();
            let n = conn.execute(
                "UPDATE connections SET last_error = ?2, last_error_code = ?3, last_error_at = ?4, \
                 updated_at = ?4 WHERE id = ?1 \
                 AND (last_error IS DISTINCT FROM ?2 OR last_error_code IS DISTINCT FROM ?3)",
                db_params![id.to_string(), reason.as_str(), code.map(i64::from), now],
            )?;
            if n > 0 {
                s.invalidate_credential(id);
                return Ok(());
            }
            let exists = conn
                .query_optional(
                    "SELECT 1 FROM connections WHERE id = ?1",
                    db_params![id.to_string()],
                    |_| Ok(()),
                )?
                .is_some();
            if !exists {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn set_connection_priority(&self, id: Uuid, priority: i32) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let n = s.db_conn()?.execute(
                "UPDATE connections SET priority = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), i64::from(priority), now()],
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

    pub async fn set_connection_name(&self, id: Uuid, name: Option<&str>) -> Result<()> {
        let name_owned = name.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let name = name_owned.as_deref();

            let name = name.map(str::trim).filter(|value| !value.is_empty());
            if let Some(name) = name {
                if name.chars().count() > MAX_CONNECTION_NAME {
                    return Err(Error::BadRequest(format!(
                        "a connection name is limited to {MAX_CONNECTION_NAME} characters"
                    )));
                }
            }
            let n = s.db_conn()?.execute(
                "UPDATE connections SET name = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), name, now()],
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

    pub async fn set_connection_free_mode(
        &self,
        id: Uuid,
        free_mode: bool,
        free_rpm: Option<u32>,
    ) -> Result<Connection> {
        crate::store::db_async(self, move |s| async move {
            {
                let mut conn = s.db_conn()?;
                let mut tx = conn.transaction()?;
                let raw = tx
                    .query_optional(
                        &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                        db_params![id.to_string()],
                        row_to_connection,
                    )?
                    .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;
                let mut merged = s.decode(raw)?.credentials;
                merged.free_mode = free_mode;
                merged.free_rpm = free_rpm;
                let blob = s.seal(&id, &merged)?;
                tx.execute(
                    "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                    db_params![id.to_string(), blob, now()],
                )?;
                tx.commit()?;
            }
            s.bump_config();
            s.invalidate_credential(id);
            s.get_connection(id)
                .await?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))
        })
        .await
    }

    pub async fn set_connection_weight(&self, id: Uuid, weight: u32) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let n = s.db_conn()?.execute(
                "UPDATE connections SET weight = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![id.to_string(), weight.clamp(MIN_WEIGHT, MAX_WEIGHT), now()],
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

    pub async fn record_connection_latency(&self, id: Uuid, latency_ms: u32) -> Result<()> {
        self.writer.connection_latency(id, latency_ms, now()).await
    }

    pub async fn connection_latencies(&self) -> Result<std::collections::HashMap<Uuid, f64>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, f64>> {
                let rows = conn.query_all(
                    "SELECT connection_id, ewma_latency_ms FROM connection_stats",
                    db_params![],
                    |r| Ok((r.get::<String>(0)?, r.get::<f64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, ewma) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, ewma);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn set_connection_active(&self, id: Uuid, active: bool) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let sql = if active {
                "UPDATE connections SET is_active = 1, refusal = NULL, updated_at = ?2 WHERE id = ?1"
            } else {
                "UPDATE connections SET is_active = 0, updated_at = ?2 WHERE id = ?1"
            };
            let n = s.db_conn()?.execute(sql, db_params![id.to_string(), now()])?;
            if n == 0 {
                return Err(Error::NotFound(format!("connection {id}")));
            }
            s.bump_config();
            s.invalidate_credential(id);
            Ok(())
        })
        .await
    }

    pub async fn delete_connection(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let n = tx.execute(
                "DELETE FROM connections WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            if n == 0 {
                return Ok(false);
            }
            for table in [
                "quota_ping_samples",
                "quota_pings",
                "account_quotas",
                "connection_stats",
            ] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE connection_id = ?1"),
                    db_params![id.to_string()],
                )?;
            }
            tx.commit()?;
            s.bump_config();
            s.invalidate_credential(id);
            Ok(true)
        })
        .await
    }

    fn seal(&self, id: &Uuid, creds: &Credentials) -> Result<Vec<u8>> {
        let plain = serde_json::to_vec(creds)?;
        self.cipher.seal(id.as_bytes(), &plain)
    }

    fn decode(&self, raw: RawConnection) -> Result<Connection> {
        let plain = self.cipher.open(raw.id.as_bytes(), &raw.data)?;
        let credentials: Credentials = serde_json::from_slice(&plain).map_err(|e| {
            Error::Store(format!(
                "credential blob for {} is not valid JSON: {e}",
                raw.id
            ))
        })?;
        Ok(Connection {
            id: raw.id,
            provider: raw.provider,
            auth_type: raw.auth_type,
            name: raw.name,
            email: raw.email,
            priority: raw.priority,
            weight: raw.weight,
            is_active: raw.is_active,
            credentials,
            backoff_level: raw.backoff_level,
            last_error: raw.last_error,
            last_error_code: raw.last_error_code,
            last_error_at: raw.last_error_at,
            refusal: raw.refusal,
            team_id: raw.team_id,
            owner_user_id: raw.owner_user_id,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
        })
    }

    const KEY_COLUMNS: &'static str =
        "id, key_hash, name, is_active, created_at, rpm, tpm, budget_tokens, allowed_models, \
         expires_at, budget_micros, budget_window, guardrails, scope, team_id, owner_user_id, kind, \
         last_used_at, default_group";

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
        crate::store::db(self, move |s| -> Result<(String, ApiKey)> {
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

    pub async fn ensure_system_api_key(
        &self,
        kind: KeyKind,
        name: &str,
    ) -> Result<(String, ApiKey, bool)> {
        let name_owned = name.to_string();
        crate::store::db(self, move |s| -> Result<(String, ApiKey, bool)> {
            let name = name_owned.as_str();

            if !kind.is_system() {
                return Err(Error::BadRequest(
                    "only a system key kind can be ensured".into(),
                ));
            }
            let mut conn = s.db_conn()?;
            let existing: Option<(ApiKey, Option<Vec<u8>>)> = conn.query_optional(
                &format!(
                    "SELECT {}, sealed_secret FROM api_keys WHERE kind = ?1",
                    Self::KEY_COLUMNS
                ),
                db_params![kind.as_str()],
                |r| Ok((row_to_api_key(r)?, r.get(19)?)),
            )?;
            if let Some((mut key, sealed)) = existing {
                let sealed = sealed.ok_or_else(|| {
                    Error::Store(format!("system key {} has no sealed secret", key.id))
                })?;
                let plain = s.cipher.open(key.id.as_bytes(), &sealed)?;
                let plaintext = String::from_utf8(plain)
                    .map_err(|e| Error::Store(format!("system key {} secret: {e}", key.id)))?;
                if hash_api_key(&plaintext) != key.key_hash {
                    return Err(Error::Store(format!(
                        "system key {} secret does not match its hash",
                        key.id
                    )));
                }
                if !key.is_active {
                    conn.execute(
                        "UPDATE api_keys SET is_active = 1 WHERE id = ?1",
                        db_params![key.id.to_string()],
                    )?;
                    key.is_active = true;
                }
                return Ok((plaintext, key, false));
            }
            let plaintext = mint_bearer_token();
            let key_hash = hash_api_key(&plaintext);
            let id = Uuid::new_v4();
            let sealed = s.cipher.seal(id.as_bytes(), plaintext.as_bytes())?;
            let created_at = now();
            conn.execute(
                "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, kind, sealed_secret) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
                db_params![
                    id.to_string(),
                    key_hash.as_str(),
                    name,
                    created_at,
                    kind.as_str(),
                    sealed
                ],
            )?;
            let key = conn.query_row(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )?;
            Ok((plaintext, key, true))
        })
        .await
    }

    pub async fn verify_api_key(&self, presented: &str) -> Result<Option<ApiKey>> {
        let presented_owned = presented.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<ApiKey>> {
            let presented = presented_owned.as_str();

            let presented = presented.trim();
            if presented.is_empty() {
                return Ok(None);
            }
            let hash = hash_api_key(presented);
            conn.query_optional(
                &format!(
                    "SELECT {} FROM api_keys WHERE key_hash = ?1",
                    Self::KEY_COLUMNS
                ),
                db_params![hash],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ApiKey>> {
            conn.query_all(
                &format!(
                    "SELECT {} FROM api_keys ORDER BY created_at ASC",
                    Self::KEY_COLUMNS
                ),
                db_params![],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn list_api_keys_in_team(&self, team_id: Uuid) -> Result<Vec<ApiKey>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ApiKey>> {
            conn.query_all(
                &format!(
                    "SELECT {} FROM api_keys WHERE team_id = ?1 ORDER BY created_at ASC",
                    Self::KEY_COLUMNS
                ),
                db_params![team_id.to_string()],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn touch_api_key_last_used(&self, id: Uuid, now: i64) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let n = s.db_conn()?.execute(
                "UPDATE api_keys SET last_used_at = ?2 \
                 WHERE id = ?1 AND (last_used_at = 0 OR last_used_at <= ?2 - 60)",
                db_params![id.to_string(), now],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn set_api_key_team(&self, id: Uuid, team_id: Option<Uuid>) -> Result<bool> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        crate::store::db(self, move |s| -> Result<bool> {
            let n = s.db_conn()?.execute(
                "UPDATE api_keys SET team_id = ?2 WHERE id = ?1",
                db_params![id.to_string(), team_id.map(|t| t.to_string())],
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn key_team(&self, id: Uuid) -> Result<Option<Uuid>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<Uuid>> {
            let raw: Option<Option<String>> = conn.query_optional(
                "SELECT team_id FROM api_keys WHERE id = ?1",
                db_params![id.to_string()],
                |r| r.get(0),
            )?;
            Ok(raw.flatten().and_then(|raw| Uuid::parse_str(&raw).ok()))
        })
        .await
    }

    pub async fn key_team_row(&self, key_id: Uuid) -> Result<Option<Team>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<Team>> {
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

    pub async fn key_teams(&self) -> Result<std::collections::HashMap<Uuid, Option<Uuid>>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, Option<Uuid>>> {
                let rows =
                    conn.query_all("SELECT id, team_id FROM api_keys", db_params![], |r| {
                        Ok((r.get::<String>(0)?, r.get::<Option<String>>(1)?))
                    })?;
                let mut out = std::collections::HashMap::new();
                for (id, team) in rows {
                    if let Ok(id) = Uuid::parse_str(&id) {
                        out.insert(id, team.and_then(|raw| Uuid::parse_str(&raw).ok()));
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn get_api_key(&self, id: Uuid) -> Result<Option<ApiKey>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<ApiKey>> {
            conn.query_optional(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )
        })
        .await
    }

    pub async fn update_api_key(&self, id: Uuid, patch: &ApiKeyPatch) -> Result<Option<ApiKey>> {
        let patch_owned = patch.clone();
        crate::store::db(self, move |s| -> Result<Option<ApiKey>> {
            let patch = &patch_owned;

            let mut conn = s.db_conn()?;
            let mut key: ApiKey = match conn.query_optional(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                db_params![id.to_string()],
                row_to_api_key,
            )? {
                Some(k) => k,
                None => return Ok(None),
            };
            if let Some(Some(policy)) = &patch.guardrails {
                policy.validate()?;
            }
            if let Some(Some(name)) = &patch.name {
                if name.trim().chars().count() > MAX_API_KEY_NAME {
                    return Err(Error::BadRequest(format!(
                        "a key name is limited to {MAX_API_KEY_NAME} characters"
                    )));
                }
            }
            patch.apply(&mut key);
            if key.kind.is_system() && key.scope == KeyScope::Admin {
                return Err(Error::BadRequest(format!(
                    "a {} key cannot have admin scope",
                    key.kind.as_str()
                )));
            }
            let allowed = match &key.allowed_models {
                Some(models) => Some(serde_json::to_string(models)?),
                None => None,
            };
            let guardrails = match &key.guardrails {
                Some(policy) => Some(serde_json::to_string(policy)?),
                None => None,
            };
            conn.execute(
                "UPDATE api_keys SET is_active = ?2, rpm = ?3, tpm = ?4, budget_tokens = ?5, \
                 allowed_models = ?6, expires_at = ?7, budget_micros = ?8, budget_window = ?9, \
                 guardrails = ?10, scope = ?11, name = ?12, owner_user_id = ?13, \
                 default_group = ?14 WHERE id = ?1",
                db_params![
                    id.to_string(),
                    key.is_active as i64,
                    key.rpm,
                    key.tpm,
                    sql_u64(key.budget_tokens),
                    allowed,
                    key.expires_at,
                    sql_u64(key.budget_micros),
                    key.budget_window.as_str(),
                    guardrails,
                    key.scope.as_str(),
                    key.name.as_deref(),
                    key.owner_user_id.map(|user| user.to_string()),
                    key.default_group.as_deref(),
                ],
            )?;
            Ok(Some(key))
        })
        .await
    }

    pub async fn delete_api_key(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM api_keys WHERE id = ?1",
                db_params![id.to_string()],
            )?;
            if n > 0 {
                conn.execute(
                    "DELETE FROM key_models WHERE key_id = ?1",
                    db_params![id.to_string()],
                )?;
            }
            Ok(n > 0)
        })
        .await
    }

    pub async fn key_models(&self, key_id: Uuid) -> Result<Vec<KeyModel>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<KeyModel>> {
            conn.query_all(
                "SELECT from_ref, to_ref FROM key_models WHERE key_id = ?1 ORDER BY from_ref ASC",
                db_params![key_id.to_string()],
                |r| {
                    Ok(KeyModel {
                        from: r.get(0)?,
                        to: r.get(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn key_model_target(&self, key_id: Uuid, from: &str) -> Result<Option<String>> {
        let from_owned = from.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<String>> {
            let from = from_owned.as_str();

            conn.query_optional(
                "SELECT to_ref FROM key_models WHERE key_id = ?1 AND from_ref = ?2",
                db_params![key_id.to_string(), from],
                |r| r.get(0),
            )
        })
        .await
    }

    pub async fn key_models_all(&self) -> Result<std::collections::HashMap<Uuid, Vec<KeyModel>>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, Vec<KeyModel>>> {
                let rows = conn.query_all(
                    "SELECT key_id, from_ref, to_ref FROM key_models ORDER BY key_id ASC, from_ref ASC",
                    db_params![],
                    |r| {
                        Ok((
                            r.get::<String>(0)?,
                            KeyModel {
                                from: r.get(1)?,
                                to: r.get(2)?,
                            },
                        ))
                    },
                )?;
                let mut out: std::collections::HashMap<Uuid, Vec<KeyModel>> =
                    std::collections::HashMap::new();
                for (raw, model) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.entry(id).or_default().push(model);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn replace_key_models(&self, key_id: Uuid, models: &[KeyModel]) -> Result<bool> {
        let models_owned = models.to_vec();
        crate::store::db(self, move |s| -> Result<bool> {
            let models = models_owned.as_slice();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let exists = tx
                .query_optional(
                    "SELECT 1 FROM api_keys WHERE id = ?1",
                    db_params![key_id.to_string()],
                    |_| Ok(()),
                )?
                .is_some();
            if !exists {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM key_models WHERE key_id = ?1",
                db_params![key_id.to_string()],
            )?;
            for m in models {
                tx.execute(
                    "INSERT INTO key_models (key_id, from_ref, to_ref) VALUES (?1, ?2, ?3)",
                    db_params![key_id.to_string(), m.from.as_str(), m.to.as_str()],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    pub async fn api_key_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<u64> {
            let total: i64 = conn.query_row(
                "SELECT CAST(COALESCE(sum(input_tokens + output_tokens + cache_read_tokens + \
                 cache_write_tokens), 0) AS BIGINT) FROM usage WHERE key_id = ?1 AND ts >= ?2",
                db_params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )?;
            Ok(total.max(0) as u64)
        })
        .await
    }

    pub async fn api_key_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT key_id, CAST(COALESCE(sum(input_tokens + output_tokens + cache_read_tokens + \
                     cache_write_tokens), 0) AS BIGINT) FROM usage WHERE key_id IS NOT NULL AND ts >= ?1 \
                     GROUP BY key_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, total) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, total.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn api_key_cost_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<u64> {
            let total: i64 = conn.query_row(
                "SELECT CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                 WHERE key_id = ?1 AND ts >= ?2",
                db_params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )?;
            Ok(total.max(0) as u64)
        })
        .await
    }

    pub async fn api_key_cost_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT key_id, CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                     WHERE key_id IS NOT NULL AND ts >= ?1 GROUP BY key_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, total) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, total.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn model_costs(&self, model: &str, providers: &[&str]) -> Result<Vec<ModelCost>> {
        let model_owned = model.to_string();
        let providers_owned: Vec<String> = providers.iter().map(|p| (*p).to_string()).collect();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ModelCost>> {
            if providers_owned.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = (2..providers_owned.len() + 2)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT provider, cost, source FROM models \
                 WHERE model = ?1 AND cost IS NOT NULL AND provider IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(providers_owned.len() + 1);
            params.push(DbValue::from(model_owned));
            for provider in providers_owned {
                params.push(DbValue::from(provider));
            }
            conn.query_all(&sql, &params, |r| {
                Ok(ModelCost {
                    provider: r.get(0)?,
                    cost: parse_cost_blob(r.get::<String>(1)?),
                    source: r.get(2)?,
                })
            })
        })
        .await
    }

    pub async fn count_api_keys(&self) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT count(*) FROM api_keys WHERE kind = 'user'",
                db_params![],
                |r| r.get(0),
            )?;
            Ok(usize::try_from(n).unwrap_or(usize::MAX))
        })
        .await
    }

    pub async fn upsert_alias(&self, alias: &str, target: &str) -> Result<()> {
        let Some(alias) = self.canonical_alias_name(alias).await? else {
            return Err(Error::BadRequest(format!(
                "alias name {alias:?} is empty once normalised"
            )));
        };
        let alias_owned = alias.to_string();
        let target_owned = target.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let alias = alias_owned.as_str();
            let target = target_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO model_aliases (alias, target) VALUES (?1, ?2) \
                 ON CONFLICT(alias) DO UPDATE SET target = excluded.target",
                db_params![alias, target],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    fn rename_alias(&self, from: &str, to: &str) -> Result<()> {
        let mut conn = self.db_conn()?;
        let taken: i64 = conn.query_row(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM model_aliases WHERE alias = ?1 AND alias != ?2) THEN 1 ELSE 0 END",
            db_params![to, from],
            |r| r.get(0),
        )?;
        if taken != 0 {
            return Err(Error::BadRequest(format!(
                "alias {to:?} already exists; delete it before re-posting {from:?}"
            )));
        }
        let existing_legacy: Option<String> = conn.query_optional(
            "SELECT legacy_names FROM model_aliases WHERE alias = ?1",
            db_params![from],
            |r| r.get(0),
        )?;
        let mut legacy: Vec<String> = existing_legacy
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        legacy.push(from.to_string());
        let legacy_json = serde_json::to_string(&legacy)?;
        conn.execute(
            "UPDATE model_aliases SET legacy_names = ?2, alias = ?3 WHERE alias = ?1",
            db_params![from, legacy_json, to],
        )?;
        self.bump_config();
        Ok(())
    }

    async fn canonical_alias_name(&self, alias: &str) -> Result<Option<String>> {
        let canonical = crate::canonical_ref(alias);
        if canonical.is_empty() {
            return Ok(None);
        }
        let Some(stored) = self.alias_stored_name(alias).await? else {
            return Ok(Some(canonical));
        };
        if stored != canonical {
            self.rename_alias(&stored, &canonical)?;
        }
        Ok(Some(canonical))
    }

    pub async fn alias_target(&self, alias: &str) -> Result<Option<String>> {
        let alias_owned = alias.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<String>> {
            let alias = alias_owned.as_str();

            let Some(stored) = alias_stored_name_on(conn, alias)? else {
                let legacy = legacy_named(conn, "model_aliases", "alias", alias)?;
                return match legacy.first() {
                    Some(name) => alias_target_on(conn, name),
                    None => Ok(None),
                };
            };
            alias_target_on(conn, &stored)
        })
        .await
    }

    async fn alias_stored_name(&self, alias: &str) -> Result<Option<String>> {
        let alias_owned = alias.to_string();
        crate::store::db(self, move |s| -> Result<Option<String>> {
            let mut conn = s.db_conn()?;
            alias_stored_name_on(&mut conn, alias_owned.as_str())
        })
        .await
    }

    pub async fn quota_pings(&self) -> Result<Vec<QuotaPing>> {
        crate::store::db(self, move |s| -> Result<Vec<QuotaPing>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings ORDER BY connection_id ASC",
                db_params![],
                row_to_quota_ping,
            )
        })
        .await
    }

    pub async fn quota_ping(&self, connection_id: Uuid) -> Result<Option<QuotaPing>> {
        crate::store::db(self, move |s| -> Result<Option<QuotaPing>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings WHERE connection_id = ?1",
                db_params![connection_id.to_string()],
                row_to_quota_ping,
            )
        })
        .await
    }

    pub async fn upsert_quota_ping(&self, ping: &QuotaPing) -> Result<QuotaPing> {
        let ping_owned = ping.clone();
        crate::store::db_async(self, move |s| async move {
            let ping = &ping_owned;

            let anchor = validate_anchor(&ping.anchor)?;
            let timezone = ping.timezone.trim();
            if timezone.is_empty() || timezone.chars().count() > 100 {
                return Err(Error::BadRequest(
                    "a timezone is required (at most 100 characters)".into(),
                ));
            }
            if !(0.5..=24.0).contains(&ping.window_hours) {
                return Err(Error::BadRequest(
                    "window_hours must be between 0.5 and 24".into(),
                ));
            }
            let max_slots = (24.0 / ping.window_hours).floor() as u32;
            if ping.slots_per_day == 0 || ping.slots_per_day > max_slots.max(1) {
                return Err(Error::BadRequest(format!(
                    "slots_per_day must be between 1 and {max_slots}"
                )));
            }
            let ping_model = ping
                .ping_model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty());
            if ping_model.is_some_and(|model| model.chars().count() > MAX_QUOTA_PING_MODEL) {
                return Err(Error::BadRequest(format!(
                    "ping_model is limited to {MAX_QUOTA_PING_MODEL} characters"
                )));
            }
            let stamp = now();
            {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "INSERT INTO quota_pings \
                     (connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                      ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                      updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                     ON CONFLICT(connection_id) DO UPDATE SET mode = excluded.mode, \
                     anchor = excluded.anchor, timezone = excluded.timezone, \
                     window_hours = excluded.window_hours, slots_per_day = excluded.slots_per_day, \
                     ping_model = excluded.ping_model, updated_at = excluded.updated_at",
                    db_params![
                        ping.connection_id.to_string(),
                        ping.mode.as_str(),
                        anchor,
                        timezone,
                        ping.window_hours,
                        ping.slots_per_day as i64,
                        ping_model,
                        ping.last_ping_at,
                        ping.last_ping_reset_at,
                        ping.last_ping_slot.as_deref(),
                        ping.last_error.as_deref(),
                        stamp
                    ],
                )?;
            }
            s.quota_ping(ping.connection_id)
                .await?
                .ok_or_else(|| Error::Store("quota ping vanished after upsert".into()))
        })
        .await
    }

    pub async fn record_quota_ping(
        &self,
        connection_id: Uuid,
        last_ping_at: Option<i64>,
        last_ping_reset_at: Option<i64>,
        last_ping_slot: Option<&str>,
        last_error: Option<&str>,
    ) -> Result<()> {
        let last_ping_slot_owned = last_ping_slot.map(str::to_owned);
        let last_error_owned = last_error.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let last_ping_slot = last_ping_slot_owned.as_deref();
            let last_error = last_error_owned.as_deref();

            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE quota_pings SET last_ping_at = COALESCE(?2, last_ping_at), \
                 last_ping_reset_at = COALESCE(?3, last_ping_reset_at), \
                 last_ping_slot = COALESCE(?4, last_ping_slot), last_error = ?5, \
                 updated_at = ?6 WHERE connection_id = ?1",
                db_params![
                    connection_id.to_string(),
                    last_ping_at,
                    last_ping_reset_at,
                    last_ping_slot,
                    last_error,
                    now()
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_quota_ping_schedule(&self, connection_id: Uuid) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE quota_pings SET last_ping_reset_at = NULL, last_ping_slot = NULL, \
                 last_error = NULL, updated_at = ?2 WHERE connection_id = ?1",
                db_params![connection_id.to_string(), now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn insert_quota_ping_sample(
        &self,
        connection_id: Uuid,
        window_id: &str,
        used_percent: f64,
        resets_at: Option<i64>,
        sampled_at: i64,
    ) -> Result<()> {
        let window_id_owned = window_id.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let window_id = window_id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO quota_ping_samples \
                 (connection_id, window_id, used_percent, resets_at, sampled_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                db_params![
                    connection_id.to_string(),
                    window_id,
                    used_percent,
                    resets_at,
                    sampled_at
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn quota_ping_history(
        &self,
        connection_id: Uuid,
        window_id: &str,
        since: i64,
    ) -> Result<Vec<(i64, f64)>> {
        let window_id_owned = window_id.to_string();
        crate::store::db(self, move |s| -> Result<Vec<(i64, f64)>> {
            let window_id = window_id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT (sampled_at / 86400) * 86400 AS day, max(used_percent) \
                 FROM quota_ping_samples \
                 WHERE connection_id = ?1 AND window_id = ?2 AND sampled_at >= ?3 \
                 GROUP BY day ORDER BY day ASC",
                db_params![connection_id.to_string(), window_id, since],
                |r| Ok((r.get::<i64>(0)?, r.get::<f64>(1)?)),
            )
        })
        .await
    }

    pub async fn prune_quota_ping_samples(&self, before: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM quota_ping_samples WHERE sampled_at < ?1",
                db_params![before],
            )
        })
        .await
    }

    pub async fn recent_request_counts(
        &self,
        since: i64,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT connection_id, count(*) FROM usage \
                     WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
                    db_params![since],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, count) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, count.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn list_aliases(&self) -> Result<Vec<ModelAlias>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ModelAlias>> {
            let rows = conn.query_all(
                "SELECT alias, target FROM model_aliases ORDER BY alias ASC",
                db_params![],
                |r| {
                    Ok(ModelAlias {
                        alias: r.get(0)?,
                        target: r.get(1)?,
                    })
                },
            )?;
            let mut out = Vec::new();
            for alias in rows {
                let canonical = crate::canonical_ref(&alias.alias);
                if canonical.is_empty() || out.iter().any(|a: &ModelAlias| a.alias == canonical) {
                    continue;
                }
                out.push(ModelAlias {
                    alias: canonical,
                    target: alias.target,
                });
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_alias(&self, alias: &str) -> Result<bool> {
        let alias_owned = alias.to_string();
        crate::store::db_async(self, move |s| async move {
            let alias = alias_owned.as_str();

            let Some(stored) = s.alias_stored_name(alias).await? else {
                let mut conn = s.db_conn()?;
                let legacy = legacy_named(&mut conn, "model_aliases", "alias", alias)?;
                let mut deleted = 0;
                for old in legacy {
                    deleted += conn.execute(
                        "DELETE FROM model_aliases WHERE alias = ?1",
                        db_params![old],
                    )?;
                }
                if deleted > 0 {
                    s.bump_config();
                }
                return Ok(deleted > 0);
            };
            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM model_aliases WHERE alias = ?1",
                db_params![stored],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn set_disabled(&self, model: &str, disabled: bool) -> Result<()> {
        let model_owned = model.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let model = model_owned.as_str();

            let mut conn = s.db_conn()?;
            if disabled {
                conn.execute(
                    "INSERT INTO disabled_models (model) VALUES (?1) ON CONFLICT(model) DO NOTHING",
                    db_params![model],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM disabled_models WHERE model = ?1",
                    db_params![model],
                )?;
            }
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn disabled_models(&self) -> Result<Vec<String>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<String>> {
            conn.query_all(
                "SELECT model FROM disabled_models ORDER BY model ASC",
                db_params![],
                |r| r.get::<String>(0),
            )
        })
        .await
    }

    pub async fn upsert_free_model(&self, row: &FreeModel) -> Result<()> {
        let row_owned = row.clone();
        crate::store::db(self, move |s| -> Result<()> {
            let row = &row_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
                 discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
                 price = excluded.price, source = excluded.source, \
                 connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
                db_params![
                    row.provider.as_str(),
                    row.model.as_str(),
                    i64::from(row.free),
                    row.price,
                    row.source.as_str(),
                    row.connection_id.map(|id| id.to_string()),
                    row.discovered_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_free_models(&self) -> Result<Vec<FreeModel>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<FreeModel>> {
            conn.query_all(
                "SELECT provider, model, free, price, source, connection_id, discovered_at \
                 FROM free_models ORDER BY provider ASC, model ASC",
                db_params![],
                |r| {
                    Ok(FreeModel {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        free: r.get::<i64>(2)? != 0,
                        price: r.get(3)?,
                        source: r.get(4)?,
                        connection_id: r
                            .get::<Option<String>>(5)?
                            .and_then(|raw| Uuid::parse_str(&raw).ok()),
                        discovered_at: r.get(6)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn delete_free_models(&self, provider: Option<&str>) -> Result<usize> {
        let provider_owned = provider.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<usize> {
            let provider = provider_owned.as_deref();

            let mut conn = s.db_conn()?;
            match provider {
                Some(provider) => conn.execute(
                    "DELETE FROM free_models WHERE provider = ?1",
                    db_params![provider],
                ),
                None => conn.execute("DELETE FROM free_models", db_params![]),
            }
        })
        .await
    }

    pub async fn sync_public_catalog(
        &self,
        provider: &str,
        live_models: &[FreeModel],
    ) -> Result<()> {
        let provider_owned = provider.to_string();
        let live_models_owned = live_models.to_vec();
        crate::store::db(self, move |s| -> Result<()> {
            let provider = provider_owned.as_str();
            let live_models = live_models_owned.as_slice();

            if live_models.is_empty() {
                return Ok(());
            }
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let live_ids: Vec<&str> = live_models.iter().map(|r| r.model.as_str()).collect();
            let placeholders = (2..live_ids.len() + 2)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            let mut params = Vec::with_capacity(live_ids.len() + 1);
            params.push(DbValue::from(provider));
            for id in live_ids {
                params.push(DbValue::from(id));
            }
            tx.execute(
                &format!(
                    "DELETE FROM free_models WHERE provider = ?1 \
                     AND source IN ('public-catalog', 'public-catalog-unusable') \
                     AND model NOT IN ({placeholders})"
                ),
                &params,
            )?;
            for row in live_models {
                tx.execute(
                    "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
                     discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                     ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
                     price = excluded.price, source = excluded.source, \
                     connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
                    db_params![
                        row.provider.as_str(),
                        row.model.as_str(),
                        i64::from(row.free),
                        row.price,
                        row.source.as_str(),
                        row.connection_id.map(|id| id.to_string()),
                        row.discovered_at,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn save_free_mode_config(
        &self,
        document: &serde_json::Value,
        routing: &serde_json::Value,
    ) -> Result<FreeModeConfig> {
        let document_owned = document.clone();
        let routing_owned = routing.clone();
        crate::store::db(self, move |s| -> Result<FreeModeConfig> {
            let document = &document_owned;
            let routing = &routing_owned;

            let document = serde_json::to_string(document)?;
            let routing = serde_json::to_string(routing)?;
            let now = now();
            {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, ?1, ?2, ?3) \
                     ON CONFLICT(id) DO UPDATE SET document = excluded.document, \
                     routing = excluded.routing, updated_at = excluded.updated_at",
                    db_params![document.as_str(), routing.as_str(), now],
                )?;
            }
            Ok(FreeModeConfig {
                document: serde_json::from_str(&document)?,
                routing: serde_json::from_str(&routing)?,
                updated_at: now,
            })
        })
        .await
    }

    pub async fn free_mode_config(&self) -> Result<Option<FreeModeConfig>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<FreeModeConfig>> {
            let row = conn.query_optional(
                "SELECT document, routing, updated_at FROM free_mode WHERE id = 1",
                db_params![],
                |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)),
            )?;
            let Some((document, routing, updated_at)) = row else {
                return Ok(None);
            };
            Ok(Some(FreeModeConfig {
                document: serde_json::from_str(&document)?,
                routing: serde_json::from_str(&routing)?,
                updated_at,
            }))
        })
        .await
    }

    pub async fn clear_free_mode(&self) -> Result<()> {
        let mut routing = self
            .free_mode_config()
            .await?
            .map(|config| config.routing)
            .unwrap_or_else(zero_config_routing);
        crate::store::db(self, move |s| -> Result<()> {
            let obj = match &mut routing {
                serde_json::Value::Object(obj) => obj,
                other => {
                    *other = serde_json::Value::Object(Default::default());
                    other.as_object_mut().expect("object initialized above")
                }
            };
            for key in [
                "catalogs",
                "probes",
                "last_checked_at",
                "_meta",
                "unusable_models",
            ] {
                obj.remove(key);
            }
            obj.insert("teardown".to_string(), serde_json::Value::Bool(true));

            let mut conn = s.db_conn()?;
            conn.execute("DELETE FROM free_models", db_params![])?;
            conn.execute(
                "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, 'null', ?1, ?2) \
                 ON CONFLICT(id) DO UPDATE SET document = 'null', routing = excluded.routing, \
                 updated_at = excluded.updated_at",
                db_params![routing.to_string(), now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_free_mode_teardown(&self) -> Result<()> {
        let Some(config) = self.free_mode_config().await? else {
            return Ok(());
        };
        let mut routing = config.routing;
        if let serde_json::Value::Object(obj) = &mut routing {
            obj.remove("teardown");
        }
        self.save_free_mode_config(&config.document, &routing)
            .await?;
        Ok(())
    }

    pub async fn upsert_model(&self, row: &ModelRow) -> Result<()> {
        let row_owned = row.clone();
        crate::store::db(self, move |s| -> Result<()> {
            let row = &row_owned;

            let caps = serde_json::to_string(&row.caps)?;
            let mut conn = s.db_conn()?;
            conn.execute(
                UPSERT_MODEL_SQL,
                db_params![
                    row.provider.as_str(),
                    row.model.as_str(),
                    row.display.as_deref(),
                    row.context,
                    row.max_output,
                    caps,
                    row.cost.as_ref().map(|c| c.to_string()),
                    row.source.as_str(),
                    now()
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn delete_model(&self, provider: &str, model: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        let model_owned = model.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let model = model_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM models WHERE provider = ?1 AND model = ?2 AND source = 'custom'",
                db_params![provider, model],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn list_models(&self) -> Result<Vec<ModelRow>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ModelRow>> {
            conn.query_all(
                "SELECT provider, model, display, context, max_output, caps, cost, source, updated_at \
                 FROM models ORDER BY provider ASC, model ASC",
                db_params![],
                |r| {
                    Ok(ModelRow {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        display: r.get(2)?,
                        context: r.get(3)?,
                        max_output: r.get(4)?,
                        caps: parse_caps(r.get::<String>(5)?),
                        cost: r
                            .get::<Option<String>>(6)?
                            .and_then(|raw| serde_json::from_str(&raw).ok()),
                        source: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn model_caps(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<Option<serde_json::Value>> {
        let provider_owned = provider.to_string();
        let model_owned = model.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<serde_json::Value>> {
            let provider = provider_owned.as_str();
            let model = model_owned.as_str();

            let raw = conn.query_optional(
                "SELECT caps FROM models WHERE provider = ?1 AND model = ?2",
                db_params![provider, model],
                |r| r.get::<String>(0),
            )?;
            Ok(raw.map(parse_caps))
        })
        .await
    }

    pub async fn clear_models_by_source(&self, source: &str) -> Result<usize> {
        let source_owned = source.to_string();
        crate::store::db(self, move |s| -> Result<usize> {
            let source = source_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute("DELETE FROM models WHERE source = ?1", db_params![source])?;
            s.bump_config();
            Ok(n)
        })
        .await
    }

    pub async fn prune_upstream_models(&self, provider: &str, keep: &[String]) -> Result<usize> {
        if keep.is_empty() {
            return Ok(0);
        }
        let provider_owned = provider.to_string();
        let keep_owned = keep.to_vec();
        crate::store::db(self, move |s| -> Result<usize> {
            let provider = provider_owned.as_str();
            let keep: std::collections::HashSet<&str> =
                keep_owned.iter().map(String::as_str).collect();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let existing: Vec<String> = tx.query_all(
                "SELECT model FROM models WHERE provider = ?1 AND source = 'upstream'",
                db_params![provider],
                |r| r.get::<String>(0),
            )?;
            let mut removed = 0usize;
            for model in existing {
                if keep.contains(model.as_str()) {
                    continue;
                }
                removed += tx.execute(
                    "DELETE FROM models WHERE provider = ?1 AND model = ?2 AND source = 'upstream'",
                    db_params![provider, model.as_str()],
                )?;
            }
            tx.commit()?;
            if removed > 0 {
                s.bump_config();
            }
            Ok(removed)
        })
        .await
    }

    pub async fn list_provider_profiles(&self) -> Result<Vec<ProviderProfile>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ProviderProfile>> {
            conn.query_all(
                "SELECT provider, code, display, dialect, base_url, created_at, currency, usd_rate \
                 FROM provider_profiles ORDER BY provider ASC",
                db_params![],
                |r| {
                    Ok(ProviderProfile {
                        provider: r.get(0)?,
                        code: r.get(1)?,
                        display: r.get(2)?,
                        dialect: r.get(3)?,
                        base_url: r.get(4)?,
                        created_at: r.get(5)?,
                        currency: r.get(6)?,
                        usd_rate: r.get(7)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn provider_profile(&self, provider: &str) -> Result<Option<ProviderProfile>> {
        let provider_owned = provider.to_string();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<ProviderProfile>> {
            let provider = provider_owned.as_str();

            conn.query_optional(
                "SELECT provider, code, display, dialect, base_url, created_at, currency, usd_rate \
                 FROM provider_profiles WHERE provider = ?1",
                db_params![provider],
                |r| {
                    Ok(ProviderProfile {
                        provider: r.get(0)?,
                        code: r.get(1)?,
                        display: r.get(2)?,
                        dialect: r.get(3)?,
                        base_url: r.get(4)?,
                        created_at: r.get(5)?,
                        currency: r.get(6)?,
                        usd_rate: r.get(7)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn set_provider_code(&self, provider: &str, code: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        let code_owned = code.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let code = code_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET code = ?1 WHERE provider = ?2",
                db_params![code, provider],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn set_provider_currency(
        &self,
        provider: &str,
        currency: &str,
        usd_rate: f64,
    ) -> Result<bool> {
        let provider_owned = provider.to_string();
        let currency_owned = currency.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let currency = currency_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET currency = ?1, usd_rate = ?2 WHERE provider = ?3",
                db_params![currency, usd_rate, provider],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn code_taken(&self, code: &str, except: Option<&str>) -> Result<bool> {
        let code_owned = code.to_string();
        let except_owned = except.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<bool> {
            let code = code_owned.as_str();
            let except = except_owned.as_deref();

            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM provider_profiles WHERE code = ?1 AND provider <> ?2",
                db_params![code, except.unwrap_or("")],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn create_custom_provider(&self, profile: &ProviderProfile) -> Result<()> {
        let profile_owned = profile.clone();
        crate::store::db(self, move |s| -> Result<()> {
            let profile = &profile_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO provider_profiles \
                 (provider, code, display, dialect, base_url, created_at, currency, usd_rate) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                db_params![
                    profile.provider.as_str(),
                    profile.code.as_str(),
                    profile.display.as_deref(),
                    profile.dialect.as_deref(),
                    profile.base_url.as_deref(),
                    profile.created_at,
                    profile.currency.as_str(),
                    profile.usd_rate
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn seed_provider_profile(&self, provider: &str, code: &str) -> Result<()> {
        let provider_owned = provider.to_string();
        let code_owned = code.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let provider = provider_owned.as_str();
            let code = code_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO provider_profiles (provider, code, created_at) \
                 VALUES (?1, ?2, ?3) ON CONFLICT(provider) DO NOTHING",
                db_params![provider, code, now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn update_custom_provider(&self, profile: &ProviderProfile) -> Result<bool> {
        let profile_owned = profile.clone();
        crate::store::db(self, move |s| -> Result<bool> {
            let profile = &profile_owned;

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "UPDATE provider_profiles SET code = ?1, display = ?2, dialect = ?3, base_url = ?4, \
                 currency = ?5, usd_rate = ?6 WHERE provider = ?7 AND display IS NOT NULL",
                db_params![
                    profile.code.as_str(),
                    profile.display.as_deref(),
                    profile.dialect.as_deref(),
                    profile.base_url.as_deref(),
                    profile.currency.as_str(),
                    profile.usd_rate,
                    profile.provider.as_str()
                ],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn delete_custom_provider(&self, provider: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let provider = provider_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM provider_profiles WHERE provider = ?1 AND display IS NOT NULL",
                db_params![provider],
            )?;
            if n == 0 {
                return Ok(false);
            }
            conn.execute(
                "DELETE FROM models WHERE provider = ?1",
                db_params![provider],
            )?;
            s.bump_config();
            Ok(true)
        })
        .await
    }

    pub async fn legacy_custom_endpoints(&self) -> Result<Vec<LegacyCustomEndpoint>> {
        crate::store::db(self, move |s| -> Result<Vec<LegacyCustomEndpoint>> {
            let raws: Vec<(Uuid, String, String, Vec<u8>)> = {
                let mut conn = s.db_conn()?;
                let rows = conn.query_all(
                    "SELECT id, provider, name, data FROM connections \
                     WHERE provider IN ('openai', 'anthropic') AND auth_type = 'api_key' \
                       AND name IS NOT NULL AND TRIM(name) <> '' \
                     ORDER BY created_at ASC, id ASC",
                    db_params![],
                    |r| {
                        let raw: String = r.get(0)?;
                        Ok((
                            raw,
                            r.get::<String>(1)?,
                            r.get::<String>(2)?,
                            r.get::<Vec<u8>>(3)?,
                        ))
                    },
                )?;
                let mut out = Vec::new();
                for (raw, provider, name, blob) in rows {
                    let id = Uuid::parse_str(&raw)
                        .map_err(|e| Error::Store(format!("connection id {raw:?}: {e}")))?;
                    out.push((id, provider, name, blob));
                }
                out
            };
            let mut out = Vec::new();
            for (id, provider, name, blob) in raws {
                let plain = s.cipher.open(id.as_bytes(), &blob)?;
                let credentials: Credentials = serde_json::from_slice(&plain).map_err(|e| {
                    Error::Store(format!("credential blob for {id} is not valid JSON: {e}"))
                })?;
                let Some(base_url) = credentials
                    .base_url_override
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                else {
                    continue;
                };
                out.push(LegacyCustomEndpoint {
                    connection_id: id,
                    provider,
                    name: name.trim().to_string(),
                    base_url: base_url.trim_end_matches('/').to_string(),
                });
            }
            out.retain(|endpoint| !endpoint.name.is_empty());
            Ok(out)
        })
        .await
    }

    pub async fn repoint_custom_endpoint(
        &self,
        connection_id: Uuid,
        provider: &str,
        models_follow: bool,
    ) -> Result<bool> {
        let provider_owned = provider.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let provider = provider_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let old: Option<String> = tx.query_optional(
                "SELECT provider FROM connections WHERE id = ?1",
                db_params![connection_id.to_string()],
                |r| r.get(0),
            )?;
            let Some(old) = old else {
                return Ok(false);
            };
            tx.execute(
                "UPDATE connections SET provider = ?2, updated_at = ?3 WHERE id = ?1",
                db_params![connection_id.to_string(), provider, now()],
            )?;
            tx.execute(
                "UPDATE free_models SET provider = ?2 WHERE connection_id = ?1",
                db_params![connection_id.to_string(), provider],
            )?;
            if models_follow && old != provider {
                tx.execute(
                    "UPDATE models SET provider = ?2 \
                     WHERE provider = ?1 AND source IN ('custom', 'upstream', 'probe')",
                    db_params![old, provider],
                )?;
            }
            tx.commit()?;
            s.bump_config();
            s.invalidate_credential(connection_id);
            Ok(true)
        })
        .await
    }

    pub async fn data_migration_applied(&self, name: &str) -> Result<bool> {
        let name_owned = name.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            let n: i64 = conn.query_row(
                "SELECT COUNT(*) FROM data_migrations WHERE name = ?1",
                db_params![name],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn mark_data_migration(&self, name: &str) -> Result<()> {
        let name_owned = name.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO data_migrations (name, applied_at) VALUES (?1, ?2) \
                 ON CONFLICT(name) DO NOTHING",
                db_params![name, now()],
            )?;
            Ok(())
        })
        .await
    }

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
        crate::store::db(self, move |s| -> Result<Combo> {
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
        let changed = crate::store::db(self, move |s| -> Result<bool> {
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
        crate::store::db(self, move |s| -> Result<Option<usize>> {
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
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Option<Combo>> {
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
        crate::store::db(self, move |s| -> Result<Vec<Combo>> {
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
        crate::store::db(self, move |s| -> Result<(Vec<Uuid>, Vec<Uuid>)> {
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
        crate::store::db_async(self, move |s| async move {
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
        crate::store::db_async(self, move |s| async move {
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

    pub async fn create_template(&self, name: &str, body: &str) -> Result<PromptTemplate> {
        let name_owned = name.to_string();
        let body_owned = body.to_string();
        crate::store::db(self, move |s| -> Result<PromptTemplate> {
            let name = name_owned.as_str();
            let body = body_owned.as_str();

            validate_template(name, body)?;
            let id = Uuid::new_v4().to_string();
            let now = now();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let taken: Option<String> = tx.query_optional(
                "SELECT id FROM prompt_templates WHERE name = ?1",
                db_params![name],
                |r| r.get(0),
            )?;
            if taken.is_some() {
                return Err(Error::BadRequest(format!(
                    "template name already exists: {name}"
                )));
            }
            tx.execute(
                "INSERT INTO prompt_templates (id, name, body, version, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?4)",
                db_params![id.as_str(), name, body, now],
            )?;
            insert_template_version(&mut tx, &id, 1, body, now)?;
            tx.commit()?;
            Ok(PromptTemplate {
                id,
                name: name.to_string(),
                body: body.to_string(),
                version: 1,
                created_at: now,
                updated_at: now,
            })
        })
        .await
    }

    pub async fn get_template(&self, id: &str) -> Result<Option<PromptTemplate>> {
        let id_owned = id.to_string();
        crate::store::db(self, move |s| -> Result<Option<PromptTemplate>> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
                db_params![id],
                row_to_template,
            )
        })
        .await
    }

    pub async fn get_template_by_name(&self, name: &str) -> Result<Option<PromptTemplate>> {
        let name_owned = name.to_string();
        crate::store::db(self, move |s| -> Result<Option<PromptTemplate>> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE name = ?1"),
                db_params![name],
                row_to_template,
            )
        })
        .await
    }

    pub async fn list_templates(&self) -> Result<Vec<PromptTemplate>> {
        crate::store::db(self, move |s| -> Result<Vec<PromptTemplate>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates ORDER BY name ASC"),
                db_params![],
                row_to_template,
            )
        })
        .await
    }

    pub async fn update_template(
        &self,
        id: &str,
        name: Option<&str>,
        body: &str,
    ) -> Result<PromptTemplate> {
        let id_owned = id.to_string();
        let name_owned = name.map(str::to_owned);
        let body_owned = body.to_string();
        crate::store::db(self, move |s| -> Result<PromptTemplate> {
            let id = id_owned.as_str();
            let name = name_owned.as_deref();
            let body = body_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let existing: Option<PromptTemplate> = tx.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
                db_params![id],
                row_to_template,
            )?;
            let Some(mut row) = existing else {
                return Err(Error::NotFound(format!("template {id}")));
            };
            let name = name.unwrap_or(&row.name);
            validate_template(name, body)?;
            if name != row.name {
                let conflict: Option<String> = tx.query_optional(
                    "SELECT id FROM prompt_templates WHERE name = ?1 AND id <> ?2",
                    db_params![name, id],
                    |r| r.get(0),
                )?;
                if conflict.is_some() {
                    return Err(Error::BadRequest(format!(
                        "template name already exists: {name}"
                    )));
                }
                row.name = name.to_string();
            }
            if body != row.body {
                row.version += 1;
                row.body = body.to_string();
                row.updated_at = now();
                insert_template_version(&mut tx, id, row.version, body, row.updated_at)?;
            }
            tx.execute(
                "UPDATE prompt_templates SET name = ?2, body = ?3, version = ?4, updated_at = ?5 \
                 WHERE id = ?1",
                db_params![
                    id,
                    row.name.as_str(),
                    row.body.as_str(),
                    row.version,
                    row.updated_at
                ],
            )?;
            tx.commit()?;
            Ok(row)
        })
        .await
    }

    pub async fn delete_template(&self, id: &str) -> Result<bool> {
        let id_owned = id.to_string();
        crate::store::db(self, move |s| -> Result<bool> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM prompt_template_versions WHERE template_id = ?1",
                db_params![id],
            )?;
            let deleted =
                tx.execute("DELETE FROM prompt_templates WHERE id = ?1", db_params![id])?;
            tx.commit()?;
            Ok(deleted > 0)
        })
        .await
    }

    pub async fn template_versions(&self, id: &str) -> Result<Vec<PromptTemplateVersion>> {
        let id_owned = id.to_string();
        crate::store::db(self, move |s| -> Result<Vec<PromptTemplateVersion>> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT version, body, created_at FROM prompt_template_versions \
                 WHERE template_id = ?1 ORDER BY version DESC",
                db_params![id],
                |r| {
                    Ok(PromptTemplateVersion {
                        version: r.get(0)?,
                        body: r.get(1)?,
                        created_at: r.get(2)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn cache_get(&self, key: &str, now: i64) -> Result<Option<String>> {
        let key_owned = key.to_string();
        let row: Option<(String, i64, i64)> = crate::store::db_read_conn(self, move |_s, conn| {
            let key = key_owned.as_str();
            conn.query_optional(
                "SELECT body, expires_at, created_at FROM response_cache WHERE key = ?1",
                db_params![key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .await?;
        let Some((body, expires_at, created_at)) = row else {
            return Ok(None);
        };
        if expires_at <= now {
            self.writer.cache_expire(key, now);
            return Ok(None);
        }
        self.writer.cache_hit(key, created_at);
        Ok(Some(body))
    }

    pub async fn cache_put(
        &self,
        key: &str,
        body: &str,
        created_at: i64,
        expires_at: i64,
        max_entries: usize,
    ) -> Result<()> {
        let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
        let key_owned = key.to_string();
        let body_owned = body.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let key = key_owned.as_str();
            let body = body_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO response_cache (key, body, created_at, expires_at, hits) \
                 VALUES (?1, ?2, ?3, ?4, 0) \
                 ON CONFLICT(key) DO UPDATE SET \
                   body = excluded.body, created_at = excluded.created_at, \
                   expires_at = excluded.expires_at, hits = 0",
                db_params![key, body, created_at, expires_at],
            )?;
            conn.execute(
                "DELETE FROM response_cache WHERE expires_at <= ?1",
                db_params![created_at],
            )?;
            conn.execute(
                "DELETE FROM response_cache WHERE key IN ( \
                   SELECT key FROM response_cache WHERE key != ?2 ORDER BY created_at ASC, key ASC \
                   LIMIT CASE WHEN (SELECT count(*) FROM response_cache) > ?1 \
                     THEN (SELECT count(*) FROM response_cache) - ?1 ELSE 0 END)",
                db_params![max_entries, key],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn cache_entries(&self) -> Result<Vec<CacheEntry>> {
        self.drain().await?;
        crate::store::db(self, move |s| -> Result<Vec<CacheEntry>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT key, body, created_at, expires_at, hits FROM response_cache \
                 ORDER BY created_at ASC, key ASC",
                db_params![],
                |r| {
                    Ok(CacheEntry {
                        key: r.get(0)?,
                        body: r.get(1)?,
                        created_at: r.get(2)?,
                        expires_at: r.get(3)?,
                        hits: u32::try_from(r.get::<i64>(4)?).unwrap_or(u32::MAX),
                    })
                },
            )
        })
        .await
    }

    pub async fn semantic_cache_put(
        &self,
        entry: &SemanticCacheEntry,
        max_entries: usize,
    ) -> Result<()> {
        let entry_owned = entry.clone();
        let evict_interval = (max_entries / 16).clamp(1, 64) as u64;
        let put_seq = self.semantic_puts.fetch_add(1, Ordering::Relaxed) + 1;
        let run_eviction = put_seq.is_multiple_of(evict_interval);
        crate::store::db(self, move |s| -> Result<()> {
            let entry = &entry_owned;

            let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO semantic_cache \
                 (prompt_hash, embedding_model, provider, model, scope_key, constraint_hash, \
                  body_format, embedding, body, created_at, expires_at, hits) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0) \
                 ON CONFLICT(embedding_model, provider, model, scope_key, constraint_hash, prompt_hash) \
                 DO UPDATE SET \
                   body_format = excluded.body_format, embedding = excluded.embedding, \
                   body = excluded.body, created_at = excluded.created_at, \
                   expires_at = excluded.expires_at, hits = 0",
                db_params![
                    entry.prompt_hash.as_str(),
                    entry.embedding_model.as_str(),
                    entry.provider.as_str(),
                    entry.model.as_str(),
                    entry.scope_key.as_str(),
                    entry.constraint_hash.as_str(),
                    entry.body_format.as_str(),
                    entry.embedding.as_slice(),
                    entry.body.as_str(),
                    entry.created_at,
                    entry.expires_at,
                ],
            )?;
            if run_eviction {
                conn.execute(
                    "DELETE FROM semantic_cache WHERE expires_at <= ?1",
                    db_params![entry.created_at],
                )?;
                let total: i64 = conn.query_row(
                    "SELECT count(*) FROM semantic_cache",
                    db_params![],
                    |r| r.get(0),
                )?;
                let excess = total.saturating_sub(max_entries);
                if excess > 0 {
                    conn.execute(
                        "DELETE FROM semantic_cache WHERE id IN ( \
                           SELECT id FROM semantic_cache ORDER BY created_at ASC, id ASC LIMIT ?1)",
                        db_params![excess],
                    )?;
                }
            }
            Ok(())
        })
        .await
    }

    pub async fn semantic_cache_has_live(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
    ) -> Result<bool> {
        let scope_owned = (
            scope.embedding_model.to_string(),
            scope.provider.to_string(),
            scope.model.to_string(),
            scope.scope_key.to_string(),
            scope.constraint_hash.to_string(),
        );
        crate::store::db_read_conn(self, move |_s, conn| -> Result<bool> {
            let found: Option<i64> = conn.query_optional(
                "SELECT 1 FROM semantic_cache \
                 WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                   AND scope_key = ?4 AND constraint_hash = ?5 AND expires_at > ?6 \
                 LIMIT 1",
                db_params![
                    scope_owned.0.as_str(),
                    scope_owned.1.as_str(),
                    scope_owned.2.as_str(),
                    scope_owned.3.as_str(),
                    scope_owned.4.as_str(),
                    now
                ],
                |r| r.get(0),
            )?;
            Ok(found.is_some())
        })
        .await
    }

    pub async fn semantic_cache_scan(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
        limit: usize,
    ) -> Result<Vec<SemanticCacheCandidate>> {
        let scope_owned = (
            scope.embedding_model.to_string(),
            scope.provider.to_string(),
            scope.model.to_string(),
            scope.scope_key.to_string(),
            scope.constraint_hash.to_string(),
        );
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<Vec<SemanticCacheCandidate>> {
                let limit = i64::try_from(limit.clamp(1, 4096)).unwrap_or(1024);
                conn.query_all(
                    "SELECT id, embedding FROM semantic_cache \
                     WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                       AND scope_key = ?4 AND constraint_hash = ?5 AND expires_at > ?6 \
                     ORDER BY id DESC LIMIT ?7",
                    db_params![
                        scope_owned.0.as_str(),
                        scope_owned.1.as_str(),
                        scope_owned.2.as_str(),
                        scope_owned.3.as_str(),
                        scope_owned.4.as_str(),
                        now,
                        limit
                    ],
                    |r| {
                        Ok(SemanticCacheCandidate {
                            id: r.get(0)?,
                            embedding: r.get(1)?,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn semantic_cache_hit(&self, id: i64) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE semantic_cache SET hits = hits + 1 WHERE id = ?1",
                db_params![id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn semantic_cache_claim_hit(
        &self,
        id: i64,
        now: i64,
    ) -> Result<Option<SemanticCacheHit>> {
        crate::store::db(self, move |s| -> Result<Option<SemanticCacheHit>> {
            s.db_conn()?.query_optional(
                "UPDATE semantic_cache SET hits = hits + 1 \
                 WHERE id = ?1 AND expires_at > ?2 RETURNING body, body_format",
                db_params![id, now],
                |r| {
                    Ok(SemanticCacheHit {
                        body: r.get(0)?,
                        body_format: r.get(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn semantic_cache_entries(&self) -> Result<Vec<SemanticCacheRow>> {
        crate::store::db(self, move |s| -> Result<Vec<SemanticCacheRow>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT id, embedding_model, provider, model, expires_at FROM semantic_cache \
                 ORDER BY id ASC",
                db_params![],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
        })
        .await
    }

    pub async fn record_usage(&self, r: &UsageRecord) -> Result<()> {
        self.writer.usage(r).await
    }

    pub async fn record_attempt(&self, a: &AttemptRecord) -> Result<()> {
        self.writer.attempt(a).await
    }

    pub async fn attempts_for(&self, request_id: Uuid) -> Result<Vec<AttemptRecord>> {
        crate::store::db(self, move |s| -> Result<Vec<AttemptRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT id, ts, attempt, provider, model, connection_id, status, error, \
                        latency_ms, key_id \
                 FROM attempts WHERE request_id = ?1 ORDER BY attempt ASC, id ASC",
                db_params![request_id.to_string()],
                |r| {
                    let cid: Option<String> = r.get(5)?;
                    let kid: Option<String> = r.get(9)?;
                    Ok(AttemptRecord {
                        id: r.get(0)?,
                        request_id,
                        ts: r.get(1)?,
                        attempt: r.get(2)?,
                        provider: r.get(3)?,
                        model: r.get(4)?,
                        connection_id: cid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
                        status: r.get(6)?,
                        error: r.get(7)?,
                        latency_ms: r.get(8)?,
                        key_id: kid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_by_request(&self, request_id: Uuid) -> Result<Option<UsageRecord>> {
        crate::store::db(self, move |s| -> Result<Option<UsageRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage WHERE request_id = ?1 ORDER BY id DESC"
                ),
                db_params![request_id.to_string()],
                row_to_usage,
            )
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_capture_request(
        &self,
        request_id: Uuid,
        ts: i64,
        headers: Option<&str>,
        body: &str,
        bytes: u64,
        truncated: bool,
        anatomy: Option<&str>,
    ) -> Result<()> {
        let headers_owned = headers.map(str::to_owned);
        let body_owned = body.to_string();
        let anatomy_owned = anatomy.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let headers = headers_owned.as_deref();
            let body = body_owned.as_str();
            let anatomy = anatomy_owned.as_deref();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_headers, request_body, request_bytes, \
                  request_truncated, request_anatomy, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   ts = excluded.ts, request_headers = excluded.request_headers, \
                   request_body = excluded.request_body, \
                   request_bytes = excluded.request_bytes, \
                   request_truncated = excluded.request_truncated, \
                   request_anatomy = excluded.request_anatomy, \
                   updated_at = excluded.updated_at",
                db_params![
                    request_id.to_string(),
                    ts,
                    headers,
                    body,
                    sql_u64(bytes),
                    truncated as i64,
                    anatomy
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_capture_response(
        &self,
        request_id: Uuid,
        body: &str,
        bytes: u64,
        truncated: bool,
    ) -> Result<()> {
        let body_owned = body.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let body = body_owned.as_str();

            let now = now();
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, response_body, response_bytes, response_truncated, \
                  created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   response_body = excluded.response_body, \
                   response_bytes = excluded.response_bytes, \
                   response_truncated = excluded.response_truncated, \
                   updated_at = excluded.updated_at",
                db_params![
                    request_id.to_string(),
                    now,
                    body,
                    sql_u64(bytes),
                    truncated as i64
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn capture_by_request(&self, request_id: Uuid) -> Result<Option<CaptureRecord>> {
        crate::store::db(self, move |s| -> Result<Option<CaptureRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                "SELECT request_id, ts, request_headers, request_body, response_body, \
                        request_bytes, response_bytes, request_truncated, response_truncated, \
                        request_anatomy \
                 FROM request_captures WHERE request_id = ?1",
                db_params![request_id.to_string()],
                |r| {
                    Ok(CaptureRecord {
                        request_id: uuid_col(r.get(0)?)?,
                        ts: r.get(1)?,
                        request_headers: r.get(2)?,
                        request_body: r.get(3)?,
                        response_body: r.get(4)?,
                        request_bytes: r.get_u64(5)?,
                        response_bytes: r.get_u64(6)?,
                        request_truncated: r.get::<i64>(7)? != 0,
                        response_truncated: r.get::<i64>(8)? != 0,
                        request_anatomy: r.get(9)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn record_compression(&self, event: &CompressionEvent) -> Result<()> {
        let event_owned = event.clone();
        crate::store::db(self, move |s| -> Result<()> {
            let event = &event_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO compression_events \
                 (ts, request_id, key_id, team_id, rtk_before, rtk_after, caveman, \
                  context_before, context_after) \
                 VALUES (?1, ?2, ?3, (SELECT team_id FROM api_keys WHERE id = ?3), ?4, ?5, ?6, ?7, ?8)",
                db_params![
                    event.ts,
                    event.request_id.map(|id| id.to_string()),
                    event.key_id.map(|id| id.to_string()),
                    sql_u64(event.rtk_before),
                    sql_u64(event.rtk_after),
                    event.caveman as i64,
                    sql_u64(event.context_before),
                    sql_u64(event.context_after),
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn compression_summary(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<CompressionSummary> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db(self, move |s| -> Result<CompressionSummary> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            let mut conn = s.db_conn()?;
            conn.query_row(
                &format!(
                    "SELECT count(*), \
                            CAST(COALESCE(sum(CASE WHEN rtk_before > 0 THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(rtk_before), 0) AS BIGINT), \
                            CAST(COALESCE(sum(rtk_after), 0) AS BIGINT), \
                            CAST(COALESCE(sum(caveman), 0) AS BIGINT), \
                            CAST(COALESCE(sum(CASE WHEN context_before > 0 THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(context_before), 0) AS BIGINT), \
                            CAST(COALESCE(sum(context_after), 0) AS BIGINT) \
                     FROM compression_events \
                     WHERE {} {team_sql}",
                    since_filter(1)
                ),
                &args,
                |r| {
                    Ok(CompressionSummary {
                        requests: r.get_u64(0)?,
                        rtk_requests: r.get_u64(1)?,
                        rtk_before: r.get_u64(2)?,
                        rtk_after: r.get_u64(3)?,
                        caveman_requests: r.get_u64(4)?,
                        context_requests: r.get_u64(5)?,
                        context_before: r.get_u64(6)?,
                        context_after: r.get_u64(7)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn record_context_snapshot(
        &self,
        snapshot: &ContextSnapshotRecord,
        groups: &[ContextToolGroupRecord],
    ) -> Result<()> {
        let snapshot_owned = snapshot.clone();
        let groups_owned = groups.to_vec();
        crate::store::db(self, move |s| -> Result<()> {
            let snapshot = &snapshot_owned;
            let request_id = snapshot.request_id.to_string();
            let key_id = snapshot.key_id.map(|id| id.to_string());
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO context_snapshots \
                 (request_id, ts, key_id, team_id, session_key, client, dialect, model, \
                  total_tokens, system_tokens, tools_tokens, messages_count, results_tokens, \
                  oversized_results_count, oversized_results_tokens) \
                 VALUES (?1, ?2, ?3, (SELECT team_id FROM api_keys WHERE id = ?3), ?4, ?5, \
                         ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                db_params![
                    request_id.as_str(),
                    snapshot.ts,
                    key_id,
                    snapshot.session_key.as_str(),
                    snapshot.client.as_str(),
                    snapshot.dialect.as_str(),
                    snapshot.model.as_str(),
                    sql_u64(snapshot.total_tokens),
                    sql_u64(snapshot.system_tokens),
                    sql_u64(snapshot.tools_tokens),
                    sql_u64(snapshot.messages_count),
                    sql_u64(snapshot.results_tokens),
                    sql_u64(snapshot.oversized_results_count),
                    sql_u64(snapshot.oversized_results_tokens),
                ],
            )?;
            for group in &groups_owned {
                tx.execute(
                    "INSERT INTO context_tool_groups \
                     (request_id, group_name, group_kind, declared_tools, declared_tokens, \
                      called_count) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    db_params![
                        request_id.as_str(),
                        group.group_name.as_str(),
                        group.group_kind.as_str(),
                        sql_u64(group.declared_tools),
                        sql_u64(group.declared_tokens),
                        sql_u64(group.called_count),
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn context_snapshot_rows(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextSnapshotRow>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ContextSnapshotRow>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT s.request_id, s.ts, s.key_id, s.team_id, s.session_key, s.client, \
                            s.dialect, s.model, s.total_tokens, s.system_tokens, s.tools_tokens, \
                            s.messages_count, s.results_tokens, s.oversized_results_count, \
                            s.oversized_results_tokens \
                     FROM context_snapshots s WHERE {where_sql} \
                     ORDER BY s.ts ASC, s.request_id ASC"
                ),
                &args,
                |r| {
                    let request_id: String = r.get(0)?;
                    let key_id: Option<String> = r.get(2)?;
                    let team_id: Option<String> = r.get(3)?;
                    Ok(ContextSnapshotRow {
                        request_id: uuid_col(request_id)?,
                        ts: r.get(1)?,
                        key_id: opt_uuid_col(key_id)?,
                        team_id: opt_uuid_col(team_id)?,
                        session_key: r.get(4)?,
                        client: r.get(5)?,
                        dialect: r.get(6)?,
                        model: r.get(7)?,
                        total_tokens: r.get_u64(8)?,
                        system_tokens: r.get_u64(9)?,
                        tools_tokens: r.get_u64(10)?,
                        messages_count: r.get_u64(11)?,
                        results_tokens: r.get_u64(12)?,
                        oversized_results_count: r.get_u64(13)?,
                        oversized_results_tokens: r.get_u64(14)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_group_rows(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupRow>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ContextToolGroupRow>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT g.request_id, s.session_key, s.client, g.group_name, g.group_kind, \
                            g.declared_tools, g.declared_tokens, g.called_count, \
                            u.provider, u.model, \
                            CAST(COALESCE(u.cost_micros, 0) AS BIGINT), \
                            CAST(COALESCE(u.input_tokens, 0) + COALESCE(u.output_tokens, 0) + \
                                 COALESCE(u.cache_read_tokens, 0) + \
                                 COALESCE(u.cache_write_tokens, 0) AS BIGINT) \
                     FROM context_tool_groups g \
                     JOIN context_snapshots s ON s.request_id = g.request_id \
                     LEFT JOIN usage u ON u.request_id = s.request_id \
                     WHERE {where_sql} \
                     ORDER BY g.request_id ASC, g.group_name ASC"
                ),
                &args,
                |r| {
                    let request_id: String = r.get(0)?;
                    Ok(ContextToolGroupRow {
                        request_id: uuid_col(request_id)?,
                        session_key: r.get(1)?,
                        client: r.get(2)?,
                        group_name: r.get(3)?,
                        group_kind: r.get(4)?,
                        declared_tools: r.get_u64(5)?,
                        declared_tokens: r.get_u64(6)?,
                        called_count: r.get_u64(7)?,
                        provider: r.get(8)?,
                        usage_model: r.get(9)?,
                        cost_micros: r.get_u64(10)?,
                        usage_tokens: r.get_u64(11)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_snapshot_summary(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<ContextSnapshotSummary> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<ContextSnapshotSummary> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            let rows = conn.query_all(
                &format!(
                    "SELECT COUNT(*), \
                            CAST(COUNT(DISTINCT s.session_key) AS BIGINT), \
                            CAST(COALESCE(SUM(s.total_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.system_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.tools_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(CASE WHEN s.oversized_results_count > 0 \
                                THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.oversized_results_tokens), 0) AS BIGINT) \
                     FROM context_snapshots s WHERE {where_sql}"
                ),
                &args,
                |r| {
                    Ok(ContextSnapshotSummary {
                        requests: r.get_u64(0)?,
                        sessions: r.get_u64(1)?,
                        total_tokens: r.get_u64(2)?,
                        system_tokens: r.get_u64(3)?,
                        tools_tokens: r.get_u64(4)?,
                        oversized_requests: r.get_u64(5)?,
                        oversized_tokens: r.get_u64(6)?,
                    })
                },
            )?;
            Ok(rows.into_iter().next().unwrap_or_default())
        })
        .await
    }

    pub async fn context_client_summaries(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextClientSummary>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ContextClientSummary>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT s.client, COUNT(*), \
                            CAST(COUNT(DISTINCT s.session_key) AS BIGINT), \
                            CAST(COALESCE(SUM(s.total_tokens), 0) AS BIGINT) \
                     FROM context_snapshots s WHERE {where_sql} \
                     GROUP BY s.client \
                     ORDER BY COUNT(*) DESC, s.client ASC"
                ),
                &args,
                |r| {
                    Ok(ContextClientSummary {
                        client: r.get(0)?,
                        requests: r.get_u64(1)?,
                        sessions: r.get_u64(2)?,
                        total_tokens: r.get_u64(3)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_group_summaries(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupSummary>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<Vec<ContextToolGroupSummary>> {
                let (where_sql, args) = context_filter(
                    "s",
                    since,
                    teams_owned.as_deref(),
                    key_id,
                    client_owned.as_deref(),
                );
                conn.query_all(
                    &format!(
                        "WITH filtered AS ( \
                            SELECT g.group_name, g.group_kind, g.declared_tools, \
                                   g.declared_tokens, g.called_count, s.session_key \
                            FROM context_tool_groups g \
                            JOIN context_snapshots s ON s.request_id = g.request_id \
                            WHERE {where_sql} \
                         ), session_calls AS ( \
                            SELECT group_name, session_key, MAX(called_count) AS max_calls \
                            FROM filtered GROUP BY group_name, session_key \
                         ), totals AS ( \
                            SELECT group_name, MAX(group_kind) AS group_kind, \
                                   CAST(COUNT(*) AS BIGINT) AS requests, \
                                   CAST(COUNT(DISTINCT session_key) AS BIGINT) AS sessions, \
                                   CAST(MAX(declared_tools) AS BIGINT) AS declared_tools, \
                                   CAST(COALESCE(SUM(declared_tokens), 0) AS BIGINT) AS total_tokens \
                            FROM filtered GROUP BY group_name \
                         ) \
                         SELECT t.group_name, t.group_kind, t.requests, t.sessions, \
                                t.declared_tools, t.total_tokens, \
                                CAST(COALESCE(SUM(sc.max_calls), 0) AS BIGINT), \
                                CAST(COALESCE(SUM(CASE WHEN sc.max_calls > 0 \
                                    THEN 1 ELSE 0 END), 0) AS BIGINT) \
                         FROM totals t \
                         JOIN session_calls sc ON sc.group_name = t.group_name \
                         GROUP BY t.group_name, t.group_kind, t.requests, t.sessions, \
                                  t.declared_tools, t.total_tokens \
                         ORDER BY t.group_name ASC"
                    ),
                    &args,
                    |r| {
                        Ok(ContextToolGroupSummary {
                            group_name: r.get(0)?,
                            group_kind: r.get(1)?,
                            requests: r.get_u64(2)?,
                            sessions: r.get_u64(3)?,
                            declared_tools: r.get_u64(4)?,
                            total_tokens: r.get_u64(5)?,
                            calls: r.get_u64(6)?,
                            called_sessions: r.get_u64(7)?,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn context_tool_group_pricing(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupPricing>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<Vec<ContextToolGroupPricing>> {
                let (where_sql, args) = context_filter(
                    "s",
                    since,
                    teams_owned.as_deref(),
                    key_id,
                    client_owned.as_deref(),
                );
                conn.query_all(
                    &format!(
                        "SELECT g.group_name, u.provider, u.model, \
                            CAST(COALESCE(SUM(g.declared_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(CASE WHEN \
                                (COALESCE(u.input_tokens, 0) + COALESCE(u.output_tokens, 0) + \
                                 COALESCE(u.cache_read_tokens, 0) + \
                                 COALESCE(u.cache_write_tokens, 0)) > 0 THEN \
                                CAST(g.declared_tokens AS DOUBLE PRECISION) * \
                                (CAST(COALESCE(u.cost_micros, 0) AS DOUBLE PRECISION) / \
                                 CAST(COALESCE(u.input_tokens, 0) + \
                                      COALESCE(u.output_tokens, 0) + \
                                      COALESCE(u.cache_read_tokens, 0) + \
                                      COALESCE(u.cache_write_tokens, 0) \
                                      AS DOUBLE PRECISION)) / 1000000.0 \
                                ELSE 0.0 END), 0.0) AS DOUBLE PRECISION) \
                     FROM context_tool_groups g \
                     JOIN context_snapshots s ON s.request_id = g.request_id \
                     LEFT JOIN usage u ON u.request_id = s.request_id \
                     WHERE {where_sql} \
                     GROUP BY g.group_name, u.provider, u.model \
                     ORDER BY g.group_name ASC, u.provider ASC, u.model ASC"
                    ),
                    &args,
                    |r| {
                        Ok(ContextToolGroupPricing {
                            group_name: r.get(0)?,
                            provider: r.get(1)?,
                            usage_model: r.get(2)?,
                            declared_tokens: r.get_u64(3)?,
                            fallback_usd: r.get(4)?,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn context_client_unused_group_tokens(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextClientUnused>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<ContextClientUnused>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "WITH per AS ( \
                        SELECT s.client AS client, g.group_name AS group_name, \
                               CAST(COALESCE(SUM(g.declared_tokens), 0) AS BIGINT) AS tokens, \
                               CASE WHEN MAX(CASE WHEN g.called_count > 0 \
                                   THEN 1 ELSE 0 END) > 0 THEN 1 ELSE 0 END AS called \
                        FROM context_tool_groups g \
                        JOIN context_snapshots s ON s.request_id = g.request_id \
                        WHERE {where_sql} \
                        GROUP BY s.client, g.group_name \
                     ) \
                     SELECT client, \
                            CAST(COALESCE(SUM(CASE WHEN called = 0 THEN tokens ELSE 0 END), 0) \
                                AS BIGINT) \
                     FROM per GROUP BY client ORDER BY client ASC"
                ),
                &args,
                |r| {
                    Ok(ContextClientUnused {
                        client: r.get(0)?,
                        tokens: r.get_u64(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_share_median(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<f64> {
        if limit <= 0 || offset < 0 {
            return Ok(0.0);
        }
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<f64> {
            let (where_sql, mut args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            let limit_idx = args.len() + 1;
            let offset_idx = args.len() + 2;
            args.push(DbValue::from(limit));
            args.push(DbValue::from(offset));
            let rows = conn.query_all(
                &format!(
                    "SELECT CAST(COALESCE(AVG(ratio), 0.0) AS DOUBLE PRECISION) FROM ( \
                        SELECT CASE WHEN s.total_tokens > 0 THEN \
                            CASE WHEN CAST(s.tools_tokens AS DOUBLE PRECISION) / \
                                CAST(s.total_tokens AS DOUBLE PRECISION) > 1.0 THEN 1.0 \
                                ELSE CAST(s.tools_tokens AS DOUBLE PRECISION) / \
                                     CAST(s.total_tokens AS DOUBLE PRECISION) END \
                            ELSE 0.0 END AS ratio \
                        FROM context_snapshots s WHERE {where_sql} \
                        ORDER BY ratio ASC LIMIT ?{limit_idx} OFFSET ?{offset_idx} \
                     ) m"
                ),
                &args,
                |r| {
                    let value: f64 = r.get(0)?;
                    Ok(value)
                },
            )?;
            Ok(rows.into_iter().next().unwrap_or(0.0))
        })
        .await
    }

    pub async fn arm_doctor(&self, now: i64, reset: bool) -> Result<()> {
        db(self, move |s| {
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO doctor_schedule (id, attempted_at, usage_cursor) \
                 VALUES (1, ?1, (SELECT COALESCE(MAX(id), 0) FROM usage)) \
                 ON CONFLICT(id) DO UPDATE SET attempted_at = excluded.attempted_at, \
                    usage_cursor = CASE WHEN ?2 = 1 OR doctor_schedule.attempted_at IS NULL THEN excluded.usage_cursor ELSE doctor_schedule.usage_cursor END \
                 WHERE doctor_schedule.attempted_at IS NULL OR ?2 = 1",
                db_params![now, i64::from(reset)],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn next_doctor_run(&self, interval: i64) -> Result<Option<i64>> {
        db_read_conn(self, move |_, conn| {
            conn.query_optional(
                "SELECT attempted_at FROM doctor_schedule WHERE attempted_at IS NOT NULL",
                db_params![],
                |r| Ok(r.get::<i64>(0)?.saturating_add(interval)),
            )
        })
        .await
    }

    pub async fn start_doctor_run(
        &self,
        started_at: i64,
        model: Option<&str>,
        scheduled_interval: Option<i64>,
    ) -> Result<DoctorStart> {
        let model_owned = model.map(str::to_string);
        db(self, move |s| {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute("INSERT INTO doctor_schedule (id) VALUES (1)
                ON CONFLICT(id) DO UPDATE SET id = excluded.id", db_params![])?;
            tx.execute("UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = 'doctor lease expired' WHERE status = 'running' AND started_at < ?2", db_params![started_at, started_at.saturating_sub(DOCTOR_LEASE)])?;
            if tx.query_optional("SELECT id FROM doctor_runs WHERE status = 'running' LIMIT 1",db_params![], |_| Ok(()))?.is_some() {
                return Ok(DoctorStart::Running);
            }
            let last = tx.query_row("SELECT MAX(started_at) FROM doctor_runs",db_params![],|r|r.get::<Option<i64>>(0))?;
            if let Some(interval) = scheduled_interval {
                let anchor = tx.query_row("SELECT attempted_at FROM doctor_schedule WHERE id = 1",db_params![], |r|r.get::<Option<i64>>(0))?;
                let Some(anchor) = anchor else {return Ok(DoctorStart::Skipped)};
                if started_at < anchor.saturating_add(interval) {return Ok(DoctorStart::Skipped)}
                let cursor = tx.query_row(
                    "SELECT usage_cursor FROM doctor_schedule WHERE id = 1",
                    db_params![],
                    |r| r.get::<Option<i64>>(0),
                )?;
                let count = if let Some(cursor) = cursor {
                    tx.query_row(
                        "SELECT COUNT(*) FROM usage u \
                         LEFT JOIN api_keys k ON k.id = u.key_id \
                         WHERE u.id > ?1 \
                         AND COALESCE(k.kind, '') <> 'doctor' \
                         AND COALESCE(u.tag, '') <> 'doctor'",
                        db_params![cursor],
                        |r| r.get::<i64>(0),
                    )?
                } else {
                    tx.query_row(
                        "SELECT COUNT(*) FROM usage u \
                         LEFT JOIN api_keys k ON k.id = u.key_id \
                         WHERE u.ts >= ?1 \
                         AND COALESCE(k.kind, '') <> 'doctor' \
                         AND COALESCE(u.tag, '') <> 'doctor'",
                        db_params![anchor],
                        |r| r.get::<i64>(0),
                    )?
                };
                let next_cursor = tx.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM usage",
                    db_params![],
                    |r| r.get::<i64>(0),
                )?;
                tx.execute(
                    "UPDATE doctor_schedule SET attempted_at = ?1, usage_cursor = ?2 WHERE id = 1",
                    db_params![started_at, next_cursor],
                )?;
                if count < 20 {
                    tx.commit()?;
                    return Ok(DoctorStart::Skipped)
                }
            } else if let Some(last) = last {
                let retry = last.saturating_add(900).saturating_sub(started_at);
                if retry > 0 {tx.commit()?;return Ok(DoctorStart::Cooldown(retry))}
            }
            let id = Uuid::new_v4();
            tx.execute(
                "INSERT INTO doctor_runs \
                 (id, started_at, status, mode, model, input_tokens, output_tokens) \
                 VALUES (?1, ?2, 'running', 'rules', ?3, 0, 0)",
                db_params![id.to_string(), started_at, model_owned.as_deref()],
            )?;
            tx.commit()?;
            Ok(DoctorStart::Started(DoctorRun {
                id,
                started_at,
                finished_at: None,
                status: "running".to_string(),
                mode: "rules".to_string(),
                model: model_owned,
                error: None,
                input_tokens: 0,
                output_tokens: 0,
                summary: None,
            }))
        })
        .await
    }

    pub async fn finish_doctor_run(
        &self,
        run: &DoctorRun,
        findings: &[DoctorFinding],
    ) -> Result<()> {
        let run_owned = run.clone();
        let findings_owned = findings.to_vec();
        let result = crate::store::db(self, move |s| -> Result<()> {
            let run = &run_owned;
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let updated = tx.execute(
                "UPDATE doctor_runs SET finished_at = ?3, status = ?4, \
                 mode = ?5, model = ?6, error = ?7, input_tokens = ?8, output_tokens = ?9, \
                 summary = ?10 WHERE id = ?1 AND started_at = ?2 AND status = 'running'",
                db_params![
                    run.id.to_string(),
                    run.started_at,
                    run.finished_at,
                    run.status.as_str(),
                    run.mode.as_str(),
                    run.model.as_deref(),
                    run.error.as_deref(),
                    sql_u64(run.input_tokens),
                    sql_u64(run.output_tokens),
                    run.summary.as_deref(),
                ],
            )?;
            if updated == 0 {
                return Ok(());
            }
            for finding in &findings_owned {
                tx.execute(
                    "INSERT INTO doctor_findings \
                     (run_id, fingerprint, source, severity, priority, title, explanation, action, \
                      est_tokens_saved, est_usd_cached, est_usd_uncached) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    db_params![
                        run.id.to_string(),
                        finding.fingerprint.as_str(),
                        finding.source.as_str(),
                        finding.severity.as_str(),
                        i64::from(finding.priority),
                        finding.title.as_str(),
                        finding.explanation.as_str(),
                        finding.action.as_str(),
                        finding.est_tokens_saved.map(sql_u64),
                        finding.est_usd_cached,
                        finding.est_usd_uncached,
                    ],
                )?;
            }
            tx.commit()
        })
        .await;
        if result.is_err() {
            let id = run.id.to_string();
            db(self, move |s| {
                s.db_conn()?.execute("UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = 'could not store findings' WHERE id = ?2 AND status = 'running'", db_params![now(), id])?;
                Ok(())
            }).await?;
        }
        result
    }

    pub async fn latest_doctor_run(&self) -> Result<Option<DoctorRun>> {
        crate::store::db_read_conn(self, |_s, conn| {
            conn.query_optional(
                "SELECT id, started_at, finished_at, status, mode, model, error, \
                        input_tokens, output_tokens, summary \
                 FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 1",
                db_params![],
                doctor_run_from_row,
            )
        })
        .await
    }

    pub async fn doctor_findings(&self, run_id: Uuid) -> Result<Vec<DoctorFinding>> {
        crate::store::db_read_conn(self, move |_s, conn| {
            conn.query_all(
                "SELECT run_id, fingerprint, source, severity, priority, title, explanation, \
                        action, est_tokens_saved, est_usd_cached, est_usd_uncached \
                 FROM doctor_findings WHERE run_id = ?1 \
                 ORDER BY priority ASC, fingerprint ASC",
                db_params![run_id.to_string()],
                doctor_finding_from_row,
            )
        })
        .await
    }

    pub async fn doctor_dismissals(&self) -> Result<Vec<DoctorDismissal>> {
        crate::store::db_read_conn(self, |_s, conn| {
            conn.query_all(
                "SELECT fingerprint, dismissed_at, dismissed_by, tokens_at_dismissal \
                 FROM doctor_dismissals ORDER BY fingerprint ASC",
                db_params![],
                |r| {
                    Ok(DoctorDismissal {
                        fingerprint: r.get(0)?,
                        dismissed_at: r.get(1)?,
                        dismissed_by: r.get(2)?,
                        tokens_at_dismissal: r.get_u64(3)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn set_doctor_dismissal(
        &self,
        fingerprint: &str,
        dismissed_by: Option<&str>,
        dismissed_at: i64,
        tokens_at_dismissal: u64,
    ) -> Result<()> {
        let fingerprint_owned = fingerprint.to_string();
        let actor_owned = dismissed_by.map(str::to_string);
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO doctor_dismissals \
                 (fingerprint, dismissed_at, dismissed_by, tokens_at_dismissal) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (fingerprint) DO UPDATE SET \
                 dismissed_at = excluded.dismissed_at, \
                 dismissed_by = excluded.dismissed_by, \
                 tokens_at_dismissal = excluded.tokens_at_dismissal",
                db_params![
                    fingerprint_owned.as_str(),
                    dismissed_at,
                    actor_owned.as_deref(),
                    sql_u64(tokens_at_dismissal),
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_doctor_dismissal(&self, fingerprint: &str) -> Result<()> {
        let fingerprint_owned = fingerprint.to_string();
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM doctor_dismissals WHERE fingerprint = ?1",
                db_params![fingerprint_owned.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn fail_orphan_doctor_runs(&self, now: i64, message: &str) -> Result<usize> {
        let message_owned = message.to_string();
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = ?2 \
                 WHERE status = 'running' AND started_at < ?3",
                db_params![
                    now,
                    message_owned.as_str(),
                    now.saturating_sub(DOCTOR_LEASE)
                ],
            )
        })
        .await
    }

    pub async fn recent_usage(&self, query: &UsageQuery) -> Result<Vec<UsageRecord>> {
        let query_owned = query.clone();
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageRecord>> {
            let query = &query_owned;

            let limit = i64::try_from(query.limit).unwrap_or(i64::MAX);
            let key_id = query.key_id.map(|k| k.to_string());
            let status = query.status.map(StatusFilter::as_sql);
            conn.query_all(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage \
                     WHERE {} \
                     AND (CAST(?3 AS BIGINT) IS NULL OR ts < ?3 OR (CAST(?4 AS BIGINT) IS NOT NULL AND ts = ?3 AND id < ?4)) \
                     AND (CAST(?5 AS TEXT) IS NULL OR provider = ?5) \
                     AND (CAST(?6 AS TEXT) IS NULL OR model = ?6 OR (CAST(?7 AS TEXT) IS NOT NULL AND model = ?7)) \
                     AND (CAST(?8 AS TEXT) IS NULL OR key_id = ?8) \
                     AND (CAST(?9 AS TEXT) IS NULL \
                          OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                          OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                     AND (CAST(?10 AS TEXT) IS NULL OR session_id = ?10) \
                     AND (CAST(?11 AS TEXT) IS NULL OR end_user = ?11) \
                     AND (CAST(?12 AS TEXT) IS NULL OR tag = ?12) \
                     ORDER BY ts DESC, id DESC LIMIT ?1",
                    since_filter(2)
                ),
                db_params![
                    limit,
                    query.since,
                    query.before_ts,
                    query.before_id,
                    query.provider.as_deref(),
                    query.model.as_deref(),
                    query.bare_model.as_deref(),
                    key_id.as_deref(),
                    status,
                    query.session_id.as_deref(),
                    query.end_user.as_deref(),
                    query.tag.as_deref(),
                ],
                row_to_usage,
            )
        })
        .await
    }

    pub async fn usage_summary(&self, since: Option<i64>) -> Result<Vec<UsageSummary>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageSummary>> {
            conn.query_all(
                &format!(
                    "SELECT provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE {} \
                     GROUP BY provider, model ORDER BY provider ASC, model ASC",
                    since_filter(1)
                ),
                db_params![since],
                |r| {
                    let avg: f64 = r.get(9)?;
                    Ok(UsageSummary {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        requests: r.get_u64(2)?,
                        errors: r.get_u64(3)?,
                        input_tokens: r.get_u64(4)?,
                        output_tokens: r.get_u64(5)?,
                        cache_read_tokens: r.get_u64(6)?,
                        cache_write_tokens: r.get_u64(7)?,
                        cost_micros: r.get_u64(8)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }
}

impl Store {
    pub async fn usage_attribution(
        &self,
        query: &UsageAttributionQuery,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageAttributionSummary>> {
        let query_owned = query.clone();
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<Vec<UsageAttributionSummary>> {
                let query = &query_owned;
                let teams = teams_owned.as_deref();
                let limit = i64::try_from(query.limit.clamp(1, MAX_ATTRIBUTION_ROWS)).unwrap_or(1);
                let group = query.group_by.column();
                let (team_sql, team_args) = team_filter(teams, 7);
                let mut args: Vec<DbValue> = vec![
                    query.since.into(),
                    query.until.into(),
                    query.session_id.clone().into(),
                    query.end_user.clone().into(),
                    query.tag.clone().into(),
                ];
                args.push(limit.into());
                args.extend(team_args);
                conn.query_all(
                    &format!(
                        "SELECT {group}, count(*), \
                                CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                                CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                                CAST(avg(latency_ms) AS DOUBLE PRECISION) \
                         FROM usage WHERE ts >= coalesce(?1, -9223372036854775808) \
                         AND (CAST(?2 AS BIGINT) IS NULL OR ts < ?2) \
                         AND (CAST(?3 AS TEXT) IS NULL OR session_id = ?3) \
                         AND (CAST(?4 AS TEXT) IS NULL OR end_user = ?4) \
                         AND (CAST(?5 AS TEXT) IS NULL OR tag = ?5) {team_sql} \
                         GROUP BY {group} ORDER BY sum(cost_micros) DESC, count(*) DESC LIMIT ?6"
                    ),
                    &args,
                    |r| {
                        let avg: Option<f64> = r.get(8)?;
                        Ok(UsageAttributionSummary {
                            value: r.get(0)?,
                            requests: r.get_u64(1)?,
                            errors: r.get_u64(2)?,
                            input_tokens: r.get_u64(3)?,
                            output_tokens: r.get_u64(4)?,
                            cache_read_tokens: r.get_u64(5)?,
                            cache_write_tokens: r.get_u64(6)?,
                            cost_micros: r.get_u64(7)?,
                            avg_latency_ms: avg.unwrap_or(0.0).round().clamp(0.0, u32::MAX as f64)
                                as u32,
                        })
                    },
                )
            },
        )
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

impl Store {
    pub async fn usage_series(&self, since: i64, bucket_secs: i64) -> Result<Vec<UsageBucket>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageBucket>> {
            let bucket_secs = bucket_secs.max(60);
            conn.query_all(
                "SELECT (ts / ?2) * ?2 AS bucket, count(*), \
                        CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                        CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                        CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                 FROM usage WHERE ts >= ?1 GROUP BY bucket ORDER BY bucket ASC",
                db_params![since, bucket_secs],
                |r| {
                    let avg: f64 = r.get(8)?;
                    Ok(UsageBucket {
                        start: r.get(0)?,
                        requests: r.get_u64(1)?,
                        errors: r.get_u64(2)?,
                        input_tokens: r.get_u64(3)?,
                        output_tokens: r.get_u64(4)?,
                        cache_read_tokens: r.get_u64(5)?,
                        cache_write_tokens: r.get_u64(6)?,
                        cost_micros: r.get_u64(7)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_series_by_model(
        &self,
        since: i64,
        bucket_secs: i64,
    ) -> Result<Vec<UsageModelBucket>> {
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageModelBucket>> {
            let bucket_secs = bucket_secs.max(60);
            conn.query_all(
                "SELECT (ts / ?2) * ?2 AS bucket, provider, model, count(*), \
                        CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                        CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                        CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                 FROM usage WHERE ts >= ?1 \
                 GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC",
                db_params![since, bucket_secs],
                |r| {
                    let avg: f64 = r.get(10)?;
                    Ok(UsageModelBucket {
                        start: r.get(0)?,
                        provider: r.get(1)?,
                        model: r.get(2)?,
                        requests: r.get_u64(3)?,
                        errors: r.get_u64(4)?,
                        input_tokens: r.get_u64(5)?,
                        output_tokens: r.get_u64(6)?,
                        cache_read_tokens: r.get_u64(7)?,
                        cache_write_tokens: r.get_u64(8)?,
                        cost_micros: r.get_u64(9)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn recent_usage_in_teams(
        &self,
        query: &UsageQuery,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageRecord>> {
        let query_owned = query.clone();
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageRecord>> {
            let query = &query_owned;
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 13);
            let key_id = query.key_id.map(|k| k.to_string());
            let status = query
                .status
                .map(|status| DbValue::Text(StatusFilter::as_sql(status).to_string()))
                .unwrap_or(DbValue::Null);
            let mut args: Vec<DbValue> = vec![
                i64::try_from(query.limit).unwrap_or(i64::MAX).into(),
                query.since.into(),
                query.before_ts.into(),
                query.before_id.into(),
                query.provider.clone().into(),
                query.model.clone().into(),
                query.bare_model.clone().into(),
                key_id.into(),
                status,
                query.session_id.clone().into(),
                query.end_user.clone().into(),
                query.tag.clone().into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage \
                     WHERE {} \
                     AND (CAST(?3 AS BIGINT) IS NULL OR ts < ?3 OR (CAST(?4 AS BIGINT) IS NOT NULL AND ts = ?3 AND id < ?4)) \
                     AND (CAST(?5 AS TEXT) IS NULL OR provider = ?5) \
                     AND (CAST(?6 AS TEXT) IS NULL OR model = ?6 OR (CAST(?7 AS TEXT) IS NOT NULL AND model = ?7)) \
                     AND (CAST(?8 AS TEXT) IS NULL OR key_id = ?8) \
                     AND (CAST(?9 AS TEXT) IS NULL \
                          OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                          OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                     AND (CAST(?10 AS TEXT) IS NULL OR session_id = ?10) \
                     AND (CAST(?11 AS TEXT) IS NULL OR end_user = ?11) \
                     AND (CAST(?12 AS TEXT) IS NULL OR tag = ?12) \
                     {team_sql} \
                     ORDER BY ts DESC, id DESC LIMIT ?1",
                    since_filter(2)
                ),
                &args,
                row_to_usage,
            )
        })
        .await
    }

    pub async fn usage_summary_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummary>> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageSummary>> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE {} {team_sql} \
                     GROUP BY provider, model ORDER BY provider ASC, model ASC",
                    since_filter(1)
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(9)?;
                    Ok(UsageSummary {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        requests: r.get_u64(2)?,
                        errors: r.get_u64(3)?,
                        input_tokens: r.get_u64(4)?,
                        output_tokens: r.get_u64(5)?,
                        cache_read_tokens: r.get_u64(6)?,
                        cache_write_tokens: r.get_u64(7)?,
                        cost_micros: r.get_u64(8)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn unrouted_reasons_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UnroutedReason>> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UnroutedReason>> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT coalesce(unrouted_reason, 'other'), count(*), max(ts), \
                            max(requested_model), max(error) \
                     FROM usage WHERE provider = '' AND {}{team_sql} \
                     GROUP BY coalesce(unrouted_reason, 'other') \
                     ORDER BY count(*) DESC",
                    since_filter(1),
                ),
                &args,
                |r| {
                    Ok(UnroutedReason {
                        reason: r.get(0)?,
                        requests: r.get_u64(1)?,
                        last_ts: r.get(2)?,
                        sample_model: r.get(3)?,
                        sample_error: r.get(4)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_summary_by_connection(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummaryByConnection>> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(
            self,
            move |_s, conn| -> Result<Vec<UsageSummaryByConnection>> {
                let teams = teams_owned.as_deref();

                let (team_sql, team_args) = team_filter(teams, 2);
                let mut args: Vec<DbValue> = vec![since.into()];
                args.extend(team_args);
                conn.query_all(
                    &format!(
                        "SELECT connection_id, provider, model, count(*), \
                                CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                                CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                                CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                         FROM usage WHERE {} {team_sql} \
                         GROUP BY connection_id, provider, model \
                         ORDER BY provider ASC, model ASC, connection_id ASC",
                        since_filter(1)
                    ),
                    &args,
                    |r| {
                        let avg: f64 = r.get(10)?;
                        Ok(UsageSummaryByConnection {
                            connection_id: opt_uuid_col(r.get(0)?)?,
                            provider: r.get(1)?,
                            model: r.get(2)?,
                            requests: r.get_u64(3)?,
                            errors: r.get_u64(4)?,
                            input_tokens: r.get_u64(5)?,
                            output_tokens: r.get_u64(6)?,
                            cache_read_tokens: r.get_u64(7)?,
                            cache_write_tokens: r.get_u64(8)?,
                            cost_micros: r.get_u64(9)?,
                            avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn usage_series_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageBucket>> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageBucket>> {
            let teams = teams_owned.as_deref();

            let bucket_secs = bucket_secs.max(60);
            let (team_sql, team_args) = team_filter(teams, 4);
            let mut args: Vec<DbValue> = vec![
                bucket_secs.into(),
                since.into(),
                connection_id.map(|id| id.to_string()).into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT (ts / ?1) * ?1 AS bucket, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE ts >= ?2 AND (CAST(?3 AS TEXT) IS NULL OR connection_id = ?3) {team_sql} \
                     GROUP BY bucket ORDER BY bucket ASC"
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(8)?;
                    Ok(UsageBucket {
                        start: r.get(0)?,
                        requests: r.get_u64(1)?,
                        errors: r.get_u64(2)?,
                        input_tokens: r.get_u64(3)?,
                        output_tokens: r.get_u64(4)?,
                        cache_read_tokens: r.get_u64(5)?,
                        cache_write_tokens: r.get_u64(6)?,
                        cost_micros: r.get_u64(7)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_series_by_model_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageModelBucket>> {
        let teams_owned = teams.map(Vec::from);
        crate::store::db_read_conn(self, move |_s, conn| -> Result<Vec<UsageModelBucket>> {
            let teams = teams_owned.as_deref();

            let bucket_secs = bucket_secs.max(60);
            let (team_sql, team_args) = team_filter(teams, 4);
            let mut args: Vec<DbValue> = vec![
                bucket_secs.into(),
                since.into(),
                connection_id.map(|id| id.to_string()).into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT (ts / ?1) * ?1 AS bucket, provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE ts >= ?2 AND (CAST(?3 AS TEXT) IS NULL OR connection_id = ?3) {team_sql} \
                     GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC"
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(10)?;
                    Ok(UsageModelBucket {
                        start: r.get(0)?,
                        provider: r.get(1)?,
                        model: r.get(2)?,
                        requests: r.get_u64(3)?,
                        errors: r.get_u64(4)?,
                        input_tokens: r.get_u64(5)?,
                        output_tokens: r.get_u64(6)?,
                        cache_read_tokens: r.get_u64(7)?,
                        cache_write_tokens: r.get_u64(8)?,
                        cost_micros: r.get_u64(9)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn delete_usage(&self, id: i64) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let request_id: Option<String> = tx.query_optional(
                "SELECT request_id FROM usage WHERE id = ?1",
                db_params![id],
                |r| r.get(0),
            )?;
            let Some(request_id) = request_id else {
                return Ok(false);
            };
            tx.execute("DELETE FROM usage WHERE id = ?1", db_params![id])?;
            if !request_id.is_empty() {
                tx.execute(
                    "DELETE FROM attempts WHERE request_id = ?1",
                    db_params![request_id.as_str()],
                )?;
                tx.execute(
                    "DELETE FROM request_captures WHERE request_id = ?1",
                    db_params![request_id.as_str()],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    async fn prune_chunked(
        &self,
        table: &'static str,
        pk: &'static str,
        cutoff: i64,
    ) -> Result<usize> {
        let sql = format!(
            "DELETE FROM {table} WHERE {pk} IN \
             (SELECT {pk} FROM {table} WHERE ts < ?1 LIMIT ?2)"
        );
        let mut total = 0usize;
        loop {
            let sql = sql.clone();
            let n = crate::store::db(self, move |s| {
                let mut conn = s.db_conn()?;
                conn.execute(&sql, db_params![cutoff, PRUNE_CHUNK])
            })
            .await?;
            total += n;
            if n < PRUNE_CHUNK as usize {
                return Ok(total);
            }
            tokio::time::sleep(PRUNE_PAUSE).await;
        }
    }

    pub async fn prune_usage(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("usage", "id", cutoff).await
    }

    pub async fn prune_attempts(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("attempts", "id", cutoff).await
    }

    pub async fn prune_captures(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("request_captures", "request_id", cutoff)
            .await
    }

    pub async fn prune_compression(&self, cutoff: i64) -> Result<usize> {
        self.prune_chunked("compression_events", "id", cutoff).await
    }

    pub async fn prune_doctor(&self, cutoff: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM doctor_findings WHERE run_id IN ( \
                    SELECT id FROM doctor_runs WHERE started_at < ?1 AND id NOT IN ( \
                        SELECT id FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 30 \
                    ) \
                 )",
                db_params![cutoff],
            )?;
            let deleted = tx.execute(
                "DELETE FROM doctor_runs WHERE started_at < ?1 AND id NOT IN ( \
                    SELECT id FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 30 \
                 )",
                db_params![cutoff],
            )?;
            tx.commit()?;
            Ok(deleted)
        })
        .await
    }

    pub async fn prune_context(&self, cutoff: i64) -> Result<usize> {
        loop {
            let n = crate::store::db(self, move |s| -> Result<usize> {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "DELETE FROM context_tool_groups WHERE request_id IN \
                     (SELECT g.request_id FROM context_tool_groups g \
                      JOIN context_snapshots s ON s.request_id = g.request_id \
                      WHERE s.ts < ?1 LIMIT ?2)",
                    db_params![cutoff, PRUNE_CHUNK],
                )
            })
            .await?;
            if n < PRUNE_CHUNK as usize {
                break;
            }
            tokio::time::sleep(PRUNE_PAUSE).await;
        }
        self.prune_chunked("context_snapshots", "request_id", cutoff)
            .await
    }

    pub async fn prune_expired_cache(&self, now: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let deleted = tx.execute(
                "DELETE FROM response_cache WHERE expires_at < ?1",
                db_params![now],
            )?;
            tx.execute(
                "DELETE FROM semantic_cache WHERE expires_at < ?1",
                db_params![now],
            )?;
            tx.commit()?;
            Ok(deleted)
        })
        .await
    }

    pub async fn backup_to(&self, path: &std::path::Path) -> Result<()> {
        let path_owned = path.to_path_buf();
        crate::store::db(self, move |s| s.backup_blocking(&path_owned)).await
    }

    fn backup_blocking(&self, path: &std::path::Path) -> Result<()> {
        if self.is_postgres() {
            return Err(Error::BadRequest(
                "file backup is only supported for SQLite; use pg_dump for Postgres".into(),
            ));
        }
        if path.exists() {
            return Err(Error::BadRequest(format!(
                "{} already exists; choose a new path",
                path.display()
            )));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let source = self
            .conn()
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        match source {
            Some(source) => {
                let reader = Sql::open_with_flags(
                    &source,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(migrations::db_err)?;
                reader
                    .busy_timeout(Duration::from_millis(5000))
                    .map_err(migrations::db_err)?;
                reader
                    .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
                    .map_err(migrations::db_err)?;
            }
            None => {
                self.conn()
                    .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
                    .map_err(migrations::db_err)?;
            }
        }
        Ok(())
    }

    pub async fn optimize(&self) -> Result<()> {
        crate::store::db(self, move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            if conn.is_postgres() {
                conn.execute_batch("ANALYZE")
            } else {
                conn.execute_batch("PRAGMA optimize")
            }
        })
        .await
    }
}

impl CredentialStore for Store {
    fn load<'a>(
        &'a self,
        id: Uuid,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move { self.load_credentials(id).await })
    }

    fn merge<'a>(
        &'a self,
        id: Uuid,
        patch: Credentials,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move { Ok(self.merge_credentials(id, patch).await?.credentials) })
    }
}

const CONN_COLUMNS: &str = "id, provider, auth_type, name, email, priority, is_active, data, \
                            backoff_level, last_error, last_error_code, last_error_at, \
                            created_at, updated_at, weight, team_id, owner_user_id, refusal";

const TEMPLATE_COLUMNS: &str = "id, name, body, version, created_at, updated_at";

const TEMPLATE_NAME_MAX: usize = 100;
const TEMPLATE_BODY_MAX: usize = 100_000;

fn validate_template(name: &str, body: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error::BadRequest("template name is required".to_string()));
    }
    if name.chars().count() > TEMPLATE_NAME_MAX {
        return Err(Error::BadRequest(format!(
            "template name must be at most {TEMPLATE_NAME_MAX} characters"
        )));
    }
    if body.chars().count() > TEMPLATE_BODY_MAX {
        return Err(Error::BadRequest(format!(
            "template body must be at most {TEMPLATE_BODY_MAX} characters"
        )));
    }
    Ok(())
}

fn row_to_template(r: &DbRow<'_>) -> Result<PromptTemplate> {
    Ok(PromptTemplate {
        id: r.get(0)?,
        name: r.get(1)?,
        body: r.get(2)?,
        version: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

fn insert_template_version(
    tx: &mut DbTx<'_>,
    template_id: &str,
    version: i64,
    body: &str,
    created_at: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO prompt_template_versions (template_id, version, body, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        db_params![template_id, version, body, created_at],
    )?;
    Ok(())
}

const MIN_WEIGHT: u32 = 1;
const MAX_WEIGHT: u32 = 1000;

struct RawConnection {
    id: Uuid,
    provider: String,
    auth_type: String,
    name: Option<String>,
    email: Option<String>,
    priority: i32,
    is_active: bool,
    data: Vec<u8>,
    backoff_level: u32,
    last_error: Option<String>,
    last_error_code: Option<u16>,
    last_error_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
    weight: u32,
    team_id: Option<Uuid>,
    owner_user_id: Option<Uuid>,
    refusal: Option<String>,
}

fn since_filter(param: usize) -> String {
    format!("ts >= coalesce(?{param}, -9223372036854775808)")
}

fn context_filter(
    alias: &str,
    since: i64,
    teams: Option<&[Uuid]>,
    key_id: Option<Uuid>,
    client: Option<&str>,
) -> (String, Vec<DbValue>) {
    let mut sql = format!("{alias}.ts >= ?1");
    let mut args = vec![DbValue::from(since)];
    let mut next = 2;
    match teams {
        None => {}
        Some([]) => sql.push_str(" AND 1 = 0"),
        Some(ids) => {
            let holes = (next..next + ids.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND {alias}.team_id IN ({holes})"));
            args.extend(ids.iter().map(|id| DbValue::from(id.to_string())));
            next += ids.len();
        }
    }
    if let Some(key) = key_id {
        sql.push_str(&format!(" AND {alias}.key_id = ?{next}"));
        args.push(DbValue::from(key.to_string()));
        next += 1;
    }
    if let Some(client) = client {
        sql.push_str(&format!(" AND {alias}.client = ?{next}"));
        args.push(DbValue::from(client));
    }
    (sql, args)
}

fn team_filter(teams: Option<&[Uuid]>, first: usize) -> (String, Vec<DbValue>) {
    match teams {
        None => (String::new(), Vec::new()),
        Some([]) => (" AND 1 = 0".to_string(), Vec::new()),
        Some(ids) => {
            let holes = (first..first + ids.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            (
                format!(" AND team_id IN ({holes})"),
                ids.iter().map(|id| DbValue::Text(id.to_string())).collect(),
            )
        }
    }
}

pub(crate) fn sql_u64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn uuid_col(s: String) -> Result<Uuid> {
    Uuid::parse_str(&s).map_err(|e| Error::Store(format!("invalid uuid {s:?}: {e}")))
}

fn opt_uuid_col(raw: Option<String>) -> Result<Option<Uuid>> {
    raw.map(uuid_col).transpose()
}

const USAGE_COLUMNS: &str = "id, ts, request_id, provider, model, connection_id, endpoint, \
     input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, latency_ms, ttft_ms, \
     status, streamed, error, key_id, cost_micros, upstream_ms, trace_id, requested_model, \
     finish_reason, reasoning_effort, reasoning_tokens, session_id, end_user, tag, \
     fallback_reason, unrouted_reason, resolved_ref, route_trail";

fn doctor_run_from_row(r: &DbRow<'_>) -> Result<DoctorRun> {
    let id: String = r.get(0)?;
    Ok(DoctorRun {
        id: uuid_col(id)?,
        started_at: r.get(1)?,
        finished_at: r.get(2)?,
        status: r.get(3)?,
        mode: r.get(4)?,
        model: r.get(5)?,
        error: r.get(6)?,
        input_tokens: r.get_u64(7)?,
        output_tokens: r.get_u64(8)?,
        summary: r.get(9)?,
    })
}

fn doctor_finding_from_row(r: &DbRow<'_>) -> Result<DoctorFinding> {
    let run_id: String = r.get(0)?;
    let priority = r.get_u64(4)?;
    Ok(DoctorFinding {
        run_id: uuid_col(run_id)?,
        fingerprint: r.get(1)?,
        source: r.get(2)?,
        severity: r.get(3)?,
        priority: u32::try_from(priority).unwrap_or(u32::MAX),
        title: r.get(5)?,
        explanation: r.get(6)?,
        action: r.get(7)?,
        est_tokens_saved: r.get::<Option<i64>>(8)?.map(|value| value.max(0) as u64),
        est_usd_cached: r.get(9)?,
        est_usd_uncached: r.get(10)?,
    })
}

fn row_to_usage(r: &DbRow<'_>) -> Result<UsageRecord> {
    let cid: Option<String> = r.get(5)?;
    let rid: String = r.get(2)?;
    let kid: Option<String> = r.get(16)?;
    Ok(UsageRecord {
        id: r.get(0)?,
        ts: r.get(1)?,
        request_id: Uuid::parse_str(&rid).ok(),
        trace_id: r.get(19)?,
        provider: r.get(3)?,
        model: r.get(4)?,
        connection_id: cid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
        endpoint: r.get(6)?,
        input_tokens: r.get(7)?,
        output_tokens: r.get(8)?,
        cache_read_tokens: r.get(9)?,
        cache_write_tokens: r.get(10)?,
        latency_ms: r.get(11)?,
        ttft_ms: r.get(12)?,
        status: r.get(13)?,
        streamed: r.get::<i64>(14)? != 0,
        error: r.get(15)?,
        key_id: kid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
        cost_micros: r.get_u64(17)?,
        upstream_ms: r.get(18)?,
        requested_model: r.get(20)?,
        finish_reason: r.get(21)?,
        reasoning_effort: r.get(22)?,
        reasoning_tokens: r.get(23)?,
        session_id: r.get(24)?,
        end_user: r.get(25)?,
        tag: r.get(26)?,
        fallback_reason: r.get(27)?,
        unrouted_reason: r.get(28)?,
        resolved_ref: r.get(29)?,
        route_trail: r.get(30)?,
    })
}

fn row_to_connection(r: &DbRow<'_>) -> Result<RawConnection> {
    Ok(RawConnection {
        id: uuid_col(r.get(0)?)?,
        provider: r.get(1)?,
        auth_type: r.get(2)?,
        name: r.get(3)?,
        email: r.get(4)?,
        priority: r.get(5)?,
        is_active: r.get::<i64>(6)? != 0,
        data: r.get(7)?,
        backoff_level: r.get(8)?,
        last_error: r.get(9)?,
        last_error_code: r.get(10)?,
        last_error_at: r.get(11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
        weight: (r.get::<i64>(14)?).clamp(i64::from(MIN_WEIGHT), i64::from(MAX_WEIGHT)) as u32,
        team_id: opt_uuid_col(r.get(15)?)?,
        owner_user_id: opt_uuid_col(r.get(16)?)?,
        refusal: r.get(17)?,
    })
}

fn row_to_api_key(r: &DbRow<'_>) -> Result<ApiKey> {
    let raw_models: Option<String> = r.get(8)?;
    let allowed_models = match raw_models {
        Some(text) => Some(
            serde_json::from_str(&text)
                .map_err(|e| Error::Store(format!("api_key allowed_models JSON: {e}")))?,
        ),
        None => None,
    };
    let raw_guardrails: Option<String> = r.get(12)?;
    let guardrails = match raw_guardrails {
        Some(text) => Some(
            serde_json::from_str(&text)
                .map_err(|e| Error::Store(format!("api_key guardrails JSON: {e}")))?,
        ),
        None => None,
    };
    Ok(ApiKey {
        id: uuid_col(r.get(0)?)?,
        key_hash: r.get(1)?,
        name: r.get(2)?,
        is_active: r.get::<i64>(3)? != 0,
        created_at: r.get(4)?,
        rpm: r.get(5)?,
        tpm: r.get(6)?,
        budget_tokens: r.get_u64(7)?,
        allowed_models,
        expires_at: r.get(9)?,
        budget_micros: r.get_u64(10)?,
        budget_window: BudgetWindow::from_stored(&r.get::<String>(11)?),
        guardrails,
        scope: KeyScope::from_stored(&r.get::<String>(13)?),
        team_id: opt_uuid_col(r.get(14)?)?,
        owner_user_id: opt_uuid_col(r.get(15)?)?,
        kind: KeyKind::from_stored(&r.get::<String>(16)?),
        last_used_at: r.get(17)?,
        default_group: r.get(18)?,
    })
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

fn row_to_quota_ping(r: &DbRow<'_>) -> Result<QuotaPing> {
    Ok(QuotaPing {
        connection_id: uuid_col(r.get(0)?)?,
        mode: QuotaPingMode::from_stored(&r.get::<String>(1)?),
        anchor: r.get(2)?,
        timezone: r.get(3)?,
        window_hours: r.get(4)?,
        slots_per_day: r.get::<i64>(5)?.max(0) as u32,
        ping_model: r.get(6)?,
        last_ping_at: r.get(7)?,
        last_ping_reset_at: r.get(8)?,
        last_ping_slot: r.get(9)?,
        last_error: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

fn validate_anchor(raw: &str) -> Result<String> {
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

fn merge_into(dst: &mut Credentials, patch: Credentials) {
    macro_rules! merge {
        ($($f:ident),* $(,)?) => {$(
            if patch.$f.is_some() {
                dst.$f = patch.$f;
            }
        )*};
    }
    merge!(
        access_token,
        refresh_token,
        api_key,
        id_token,
        expires_at,
        copilot_token,
        copilot_expires_at,
        account_label,
        base_url_override,
    );
    if let Some(proxy) = patch.proxy_url {
        dst.proxy_url = (!proxy.trim().is_empty()).then_some(proxy);
    }
    if let Some(rpm) = patch.free_rpm {
        dst.free_rpm = (rpm != 0).then_some(rpm);
    }
    if patch.free_mode {
        dst.free_mode = true;
    }
    for (k, v) in patch.extra {
        if v.is_null() {
            dst.extra.remove(&k);
        } else {
            dst.extra.insert(k, v);
        }
    }
}

pub fn zero_config_routing() -> serde_json::Value {
    serde_json::json!({
        "enabled": false,
        "fallback_on_quota": false,
        "per_account_rpm": null,
        "max_attempts": 8,
        "prefer": "spread",
        "disabled_models": [],
    })
}

fn folded_model(raw: Option<&str>) -> Option<String> {
    raw.map(|name| {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    })
    .filter(|name| !name.is_empty())
}

fn alias_target_on(conn: &mut ConnGuard<'_>, name: &str) -> Result<Option<String>> {
    conn.query_optional(
        "SELECT target FROM model_aliases WHERE alias = ?1",
        db_params![name],
        |r| r.get(0),
    )
}

fn alias_stored_name_on(conn: &mut ConnGuard<'_>, alias: &str) -> Result<Option<String>> {
    let want = crate::canonical_ref(alias);
    if want.is_empty() {
        return Ok(None);
    }
    let rows = conn.query_all(
        "SELECT alias FROM model_aliases ORDER BY alias ASC",
        db_params![],
        |r| r.get::<String>(0),
    )?;
    let mut fallback = None;
    let mut exact = None;
    for stored in rows {
        if crate::canonical_ref(&stored) != want {
            continue;
        }
        if stored == alias || stored == want {
            exact = Some(stored);
            break;
        }
        fallback.get_or_insert(stored);
    }
    Ok(exact.or(fallback))
}

fn legacy_named(
    conn: &mut ConnGuard<'_>,
    table: &str,
    name_column: &str,
    name: &str,
) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT {name_column}, legacy_names FROM {table} WHERE lower(legacy_names) LIKE ?1"
    );
    let rows = conn.query_all(
        &sql,
        db_params![format!("%\"{}\"%", name.to_lowercase())],
        |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)),
    )?;
    Ok(rows
        .into_iter()
        .filter(|(_, raw)| {
            serde_json::from_str::<Vec<String>>(raw).is_ok_and(|names| {
                names
                    .iter()
                    .any(|old| old.eq_ignore_ascii_case(name) || old == name)
            })
        })
        .map(|(stored, _)| stored)
        .collect())
}

pub(crate) fn insert_usage_tx(tx: &mut DbTx<'_>, r: &UsageRecord) -> Result<()> {
    tx.execute(
        "INSERT INTO usage \
         (ts, request_id, provider, model, connection_id, endpoint, key_id, input_tokens, \
          output_tokens, cache_read_tokens, cache_write_tokens, latency_ms, ttft_ms, status, \
          streamed, error, cost_micros, upstream_ms, trace_id, team_id, requested_model, \
          finish_reason, reasoning_effort, reasoning_tokens, session_id, end_user, tag, \
          fallback_reason, unrouted_reason, resolved_ref, route_trail) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
                 ?19, (SELECT team_id FROM api_keys WHERE id = ?7), ?20, ?21, ?22, ?23, ?24, ?25, \
                 ?26, ?27, ?28, ?29, ?30)",
        crate::db_params![
            r.ts,
            r.request_id.map(|u| u.to_string()).unwrap_or_default(),
            r.provider.as_str(),
            folded_model(Some(&r.model)).unwrap_or_default(),
            r.connection_id.map(|u| u.to_string()),
            r.endpoint.as_deref(),
            r.key_id.map(|u| u.to_string()),
            r.input_tokens,
            r.output_tokens,
            r.cache_read_tokens,
            r.cache_write_tokens,
            r.latency_ms,
            r.ttft_ms,
            r.status,
            r.streamed as i64,
            r.error.as_deref(),
            sql_u64(r.cost_micros),
            r.upstream_ms,
            r.trace_id.as_deref(),
            folded_model(r.requested_model.as_deref()),
            r.finish_reason.as_deref(),
            r.reasoning_effort.as_deref(),
            r.reasoning_tokens,
            r.session_id.as_deref(),
            r.end_user.as_deref(),
            r.tag.as_deref(),
            r.fallback_reason.as_deref(),
            r.unrouted_reason.as_deref(),
            r.resolved_ref.as_deref(),
            r.route_trail.as_deref(),
        ],
    )?;
    Ok(())
}

pub(crate) fn insert_attempt_tx(tx: &mut DbTx<'_>, a: &AttemptRecord) -> Result<()> {
    tx.execute(
        "INSERT INTO attempts \
         (request_id, ts, attempt, provider, model, connection_id, status, error, latency_ms, \
          key_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        crate::db_params![
            a.request_id.to_string(),
            a.ts,
            a.attempt,
            a.provider.as_str(),
            a.model.as_str(),
            a.connection_id.map(|u| u.to_string()),
            a.status,
            a.error.as_deref(),
            a.latency_ms,
            a.key_id.map(|u| u.to_string()),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_connection_latency_tx(
    tx: &mut DbTx<'_>,
    id: Uuid,
    latency_ms: u32,
    ts: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO connection_stats (connection_id, ewma_latency_ms, updated_at) \
         VALUES (?1, ?2, ?3) \
         ON CONFLICT(connection_id) DO UPDATE SET \
           ewma_latency_ms = connection_stats.ewma_latency_ms * 0.8 + \
                             excluded.ewma_latency_ms * 0.2, \
           updated_at = excluded.updated_at",
        db_params![id.to_string(), f64::from(latency_ms), ts],
    )?;
    Ok(())
}

pub(crate) async fn db<T, F>(store: &Store, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Store) -> Result<T> + Send + 'static,
{
    store.write_queries.fetch_add(1, Ordering::Relaxed);
    let store = store.clone();
    finish(tokio::task::spawn_blocking(move || f(&store)).await)
}

pub(crate) async fn db_read_conn<T, F>(store: &Store, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(&Store, &mut ConnGuard<'_>) -> Result<T> + Send + 'static,
{
    store.read_queries.fetch_add(1, Ordering::Relaxed);
    let store = store.clone();
    finish(
        tokio::task::spawn_blocking(move || {
            let mut conn = store.read_conn()?;
            f(&store, &mut conn)
        })
        .await,
    )
}

pub(crate) async fn db_async<T, F, Fut>(store: &Store, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(Store) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T>>,
{
    let handle = tokio::runtime::Handle::current();
    let store = store.clone();
    finish(tokio::task::spawn_blocking(move || handle.block_on(f(store))).await)
}

fn finish<T>(joined: std::result::Result<Result<T>, tokio::task::JoinError>) -> Result<T> {
    match joined {
        Ok(result) => result,
        Err(e) if e.is_panic() => Err(Error::Store("store task panicked".into())),
        Err(_) => Err(Error::Store("store task cancelled".into())),
    }
}

const MAX_READERS: usize = 64;

fn default_read_pool_size() -> usize {
    if let Ok(raw) = std::env::var("RROUTER_STORE_READERS") {
        if let Ok(size) = raw.trim().parse::<usize>() {
            return size.min(MAX_READERS);
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn data_dir_for(path: &Path) -> Result<PathBuf> {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            Error::Store(format!(
                "database path {} has no parent directory to hold the key file",
                path.display()
            ))
        })
}

fn mint_bearer_token() -> String {
    let mut raw = [0u8; API_KEY_SECRET_HEX_LEN / 2];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
    let mut token = String::with_capacity(API_KEY_PREFIX.len() + API_KEY_SECRET_HEX_LEN);
    token.push_str(API_KEY_PREFIX);
    token.push_str(&hex::encode(raw));
    token
}

pub fn cache_key(payload: &str) -> String {
    hex::encode(Sha256::digest(payload.as_bytes()))
}

fn hash_api_key(plaintext: &str) -> String {
    hex::encode(Sha256::digest(plaintext.as_bytes()))
}

const UPSERT_MODEL_SQL: &str = r#"
INSERT INTO models (provider, model, display, context, max_output, caps, cost, source, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(provider, model) DO UPDATE SET
  display    = excluded.display,
  context    = excluded.context,
  max_output = excluded.max_output,
  caps       = excluded.caps,
  cost       = coalesce(excluded.cost, models.cost),
  source     = CASE WHEN models.source = 'custom' THEN 'custom' ELSE excluded.source END,
  updated_at = excluded.updated_at
WHERE CASE excluded.source WHEN 'probe' THEN 3 WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
   >= CASE models.source   WHEN 'probe' THEN 3 WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
"#;

fn parse_cost_blob(raw: String) -> serde_json::Value {
    serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null)
}

fn parse_caps(raw: String) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::Value::Object(serde_json::Map::new()),
    }
}

#[cfg(test)]
mod free_model_tests {
    use super::{FreeModel, Store};

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn row(provider: &str, model: &str, source: &str) -> FreeModel {
        FreeModel {
            provider: provider.to_string(),
            model: model.to_string(),
            free: source == "public-catalog",
            price: Some(0.0),
            source: source.to_string(),
            connection_id: None,
            discovered_at: 1,
        }
    }

    #[test]
    fn sync_public_catalog_replaces_only_stale_public_rows() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_free_model(&row("opencode", "keep", "public-catalog"))).expect("seed");
        block(store.upsert_free_model(&row("opencode", "stale", "public-catalog"))).expect("seed");
        block(store.upsert_free_model(&row(
            "opencode",
            "stale-unusable",
            "public-catalog-unusable",
        )))
        .expect("seed");
        block(store.upsert_free_model(&row("opencode", "doc", "document"))).expect("seed");
        block(store.upsert_free_model(&row("openrouter", "other", "public-catalog")))
            .expect("seed");

        block(store.sync_public_catalog("opencode", &[row("opencode", "keep", "public-catalog")]))
            .expect("sync");

        let remaining = block(store.list_free_models()).expect("list");
        let models: Vec<&str> = remaining.iter().map(|r| r.model.as_str()).collect();
        assert!(models.contains(&"keep"));
        assert!(
            models.contains(&"doc"),
            "document row must survive: {models:?}"
        );
        assert!(
            models.contains(&"other"),
            "another provider's row must survive: {models:?}"
        );
        assert!(
            !models.contains(&"stale"),
            "stale public row deleted: {models:?}"
        );
        assert!(
            !models.contains(&"stale-unusable"),
            "stale unusable row deleted: {models:?}"
        );
    }

    #[test]
    fn prune_combo_members_writes_only_changed_chains() {
        let store = Store::open_in_memory().expect("store");
        let mixed = block(store.upsert_combo(
            "mixed",
            &["acme/alpha".to_string(), "claude/sonnet".to_string()],
        ))
        .expect("mixed");
        let only = block(store.upsert_combo("only", &["acme/alpha".to_string()])).expect("only");
        let other =
            block(store.upsert_combo("other", &["openai/gpt-4.1".to_string()])).expect("other");

        let mut removals = std::collections::HashMap::new();
        let drop = vec!["acme/alpha".to_string()];
        removals.insert(mixed.id, drop.clone());
        removals.insert(only.id, drop.clone());
        removals.insert(other.id, vec!["ghost/none".to_string()]);

        let (changed, left_empty) = block(store.prune_combo_members(&removals)).expect("prune");
        assert_eq!(changed, vec![mixed.id]);
        assert_eq!(left_empty, vec![only.id]);

        let after = block(store.list_combos()).expect("list");
        let by_name = |name: &str| {
            after
                .iter()
                .find(|combo| combo.name == name)
                .expect(name)
                .models
                .clone()
        };
        assert_eq!(by_name("mixed"), vec!["claude/sonnet".to_string()]);
        assert_eq!(by_name("only"), vec!["acme/alpha".to_string()]);
        assert_eq!(by_name("other"), vec!["openai/gpt-4.1".to_string()]);
    }

    #[test]
    fn sync_public_catalog_empty_live_set_is_a_no_op() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_free_model(&row("opencode", "keep", "public-catalog"))).expect("seed");
        block(store.sync_public_catalog("opencode", &[])).expect("sync");
        let remaining = block(store.list_free_models()).expect("list");
        assert_eq!(
            remaining.len(),
            1,
            "empty sync must not delete: {remaining:?}"
        );
    }
}

#[cfg(test)]
mod window_tests {
    use super::{window_reset, window_start, BudgetWindow};

    const fn ts(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        let yy = if mo <= 2 { y - 1 } else { y };
        let era = yy / 400;
        let yoe = yy - era * 400;
        let mp = (mo + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 86_400 + h * 3_600 + mi * 60
    }

    #[test]
    fn total_is_all_time() {
        assert_eq!(
            window_start(BudgetWindow::Total, ts(2025, 6, 15, 12, 0)),
            None
        );
    }

    #[test]
    fn daily_starts_at_utc_midnight() {
        let now = ts(2025, 6, 15, 12, 34);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 6, 15, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0) - 1),
            Some(ts(2025, 6, 15, 0, 0))
        );
    }

    #[test]
    fn weekly_starts_on_monday() {
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 16, 9, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 22, 23, 59)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0)),
            Some(ts(2025, 6, 23, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0) - 1),
            Some(ts(2025, 6, 16, 0, 0))
        );
    }

    #[test]
    fn reset_is_the_end_of_the_window() {
        assert_eq!(
            window_reset(BudgetWindow::Total, ts(2025, 6, 15, 0, 0)),
            None
        );
        assert_eq!(
            window_reset(BudgetWindow::Daily, ts(2025, 6, 15, 0, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Weekly, ts(2025, 6, 16, 0, 0)),
            Some(ts(2025, 6, 23, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 6, 1, 0, 0)),
            Some(ts(2025, 7, 1, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 12, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
        let start = window_start(BudgetWindow::Monthly, ts(2025, 1, 31, 23, 0)).expect("start");
        assert_eq!(
            window_reset(BudgetWindow::Monthly, start),
            window_start(BudgetWindow::Monthly, ts(2025, 2, 1, 0, 0))
        );
    }

    #[test]
    fn weekly_handles_the_unix_epoch_weekday() {
        assert_eq!(
            window_start(BudgetWindow::Weekly, 0),
            Some(ts(1969, 12, 29, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(1970, 1, 4, 23, 0)),
            Some(ts(1969, 12, 29, 0, 0))
        );
    }

    #[test]
    fn monthly_starts_on_the_first() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 6, 15, 12, 0)),
            Some(ts(2025, 6, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 7, 1, 0, 0)),
            Some(ts(2025, 7, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 7, 1, 0, 0) - 1),
            Some(ts(2025, 6, 1, 0, 0))
        );
    }

    #[test]
    fn monthly_rolls_over_january_first() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2026, 1, 1, 0, 0) - 1),
            Some(ts(2025, 12, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2026, 1, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
    }

    #[test]
    fn daily_and_weekly_roll_over_the_year_end() {
        let now = ts(2025, 12, 31, 18, 0);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 12, 31, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, now),
            Some(ts(2025, 12, 29, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2026, 1, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
    }

    #[test]
    fn leap_day_is_a_real_month_boundary() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2024, 3, 1, 0, 0) - 1),
            Some(ts(2024, 2, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2024, 2, 29, 12, 0)),
            Some(ts(2024, 2, 1, 0, 0))
        );
    }

    #[test]
    fn stored_unknown_window_reads_as_total() {
        assert_eq!(BudgetWindow::from_stored("hourly"), BudgetWindow::Total);
        assert_eq!(BudgetWindow::parse("hourly"), None);
        assert_eq!(BudgetWindow::parse("monthly"), Some(BudgetWindow::Monthly));
    }
}

#[cfg(test)]
mod system_key_tests {
    use super::{ApiKeyPatch, KeyKind, KeyScope, Store};

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    #[test]
    fn playground_key_is_stable_sealed_and_recreated() {
        let dir = std::env::temp_dir().join(format!("rrouter-syskey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db = dir.join("rrouter.db");

        let store = Store::open(&db, None).expect("open");
        let (first, key, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        assert!(created);
        assert_eq!(key.kind, KeyKind::Playground);
        assert_eq!(key.scope, KeyScope::Inference);
        let (again, same, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("again");
        assert!(!created);
        assert_eq!((again.as_str(), same.id), (first.as_str(), key.id));
        block(store.create_api_key(Some("user"))).expect("user key");
        assert_eq!(block(store.count_api_keys()).expect("count"), 1);
        assert_eq!(block(store.list_api_keys()).expect("list").len(), 2);
        drop(store);

        let bytes = std::fs::read(&db).expect("db bytes");
        assert!(
            !bytes.windows(first.len()).any(|w| w == first.as_bytes()),
            "plaintext must not be stored in the clear"
        );

        let store = Store::open(&db, None).expect("reopen");
        let (after, reopened, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("reopen");
        assert!(!created);
        assert_eq!((after.as_str(), reopened.id), (first.as_str(), key.id));
        assert_eq!(
            block(store.verify_api_key(&after))
                .expect("verify")
                .map(|k| k.kind),
            Some(KeyKind::Playground)
        );

        assert!(block(store.delete_api_key(key.id)).expect("delete"));
        let (fresh, recreated, created) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground"))
                .expect("recreate");
        assert!(created);
        assert_ne!(fresh, first);
        assert_ne!(recreated.id, key.id);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_foreign_master_key_cannot_unseal_the_playground_key() {
        let dir = std::env::temp_dir().join(format!("rrouter-syskey-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let db = dir.join("rrouter.db");
        let a = "11".repeat(32);
        let b = "22".repeat(32);
        let store = Store::open(&db, Some(a)).expect("open");
        block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        drop(store);
        let store = Store::open(&db, Some(b)).expect("reopen");
        assert!(block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn playground_key_cannot_become_admin() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Playground, "Playground")).expect("ensure");
        let limited = block(store.update_api_key(
            key.id,
            &ApiKeyPatch {
                rpm: Some(10),
                allowed_models: Some(Some(vec!["openai/*".into()])),
                ..Default::default()
            },
        ))
        .expect("patch")
        .expect("row");
        assert_eq!(limited.rpm, 10);
        assert_eq!(limited.kind, KeyKind::Playground);
        let admin = ApiKeyPatch {
            scope: Some(KeyScope::Admin),
            ..Default::default()
        };
        assert!(block(store.update_api_key(key.id, &admin)).is_err());
        assert!(block(store.ensure_system_api_key(KeyKind::User, "x")).is_err());
    }
}

#[cfg(test)]
mod capture_tests {
    use super::{AttemptRecord, Store, UsageRecord};
    use uuid::Uuid;

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    pub(super) fn usage(request_id: Uuid, ts: i64) -> UsageRecord {
        UsageRecord {
            id: None,
            ts,
            request_id: Some(request_id),
            trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".into()),
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 5,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: Some("stop".into()),
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        }
    }

    fn attempt(request_id: Uuid, ts: i64) -> AttemptRecord {
        AttemptRecord {
            id: None,
            request_id,
            ts,
            attempt: 1,
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            status: 200,
            error: None,
            latency_ms: 5,
            key_id: None,
        }
    }

    #[test]
    fn capture_upserts_and_reads_back() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_capture_request(
            rid,
            ts,
            Some(r#"{"authorization":"[redacted]"}"#),
            r#"{"messages":[]}"#,
            15,
            false,
            None,
        ))
        .expect("request half");
        block(store.record_capture_request(
            rid,
            ts,
            None,
            r#"{"messages":[1]}"#,
            16,
            true,
            Some(r#"{"total":{"bytes":16}}"#),
        ))
        .expect("retry");
        block(store.record_capture_response(rid, "data: {}\n\n", 10, false))
            .expect("response half");

        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, r#"{"messages":[1]}"#);
        assert_eq!(captured.response_body.as_deref(), Some("data: {}\n\n"));
        assert!(captured.request_truncated);
        assert!(!captured.response_truncated);
        assert_eq!(captured.request_bytes, 16);
        assert_eq!(captured.response_bytes, 10);
        assert_eq!(
            captured.request_anatomy.as_deref(),
            Some(r#"{"total":{"bytes":16}}"#)
        );

        let rows: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM request_captures", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn response_half_inserts_when_request_half_is_missing() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        block(store.record_capture_response(rid, "{}", 2, false)).expect("response");
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, "");
        assert_eq!(captured.response_body.as_deref(), Some("{}"));
    }

    #[test]
    fn delete_usage_removes_capture_and_attempts() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_usage(&usage(rid, ts))).expect("usage");
        block(store.record_attempt(&attempt(rid, ts))).expect("attempt");
        block(store.record_capture_request(rid, ts, None, "prompt", 6, false, None))
            .expect("capture");
        let id = block(store.usage_by_request(rid))
            .expect("read usage")
            .expect("row")
            .id
            .expect("id");

        assert!(block(store.delete_usage(id)).expect("delete"));
        assert!(block(store.usage_by_request(rid)).expect("usage").is_none());
        assert!(block(store.capture_by_request(rid))
            .expect("capture")
            .is_none());
        assert!(block(store.attempts_for(rid)).expect("attempts").is_empty());
        assert!(!block(store.delete_usage(id)).expect("missing id"));
    }

    #[test]
    fn retention_prunes_captures_with_usage() {
        let store = Store::open_in_memory().expect("store");
        let old = Uuid::new_v4();
        let kept = Uuid::new_v4();
        for (rid, ts) in [(old, 100), (kept, 10_000)] {
            block(store.record_usage(&usage(rid, ts))).expect("usage");
            block(store.record_capture_request(rid, ts, None, "body", 4, false, None))
                .expect("capture");
        }
        let usage = block(store.prune_usage(500)).expect("prune");
        assert_eq!(usage, 1);
        assert!(
            block(store.capture_by_request(old)).expect("old").is_some(),
            "captures have their own switch"
        );
        assert_eq!(block(store.prune_captures(500)).expect("captures"), 1);
        assert!(block(store.capture_by_request(old)).expect("old").is_none());
        assert!(block(store.capture_by_request(kept))
            .expect("kept")
            .is_some());
    }
}

#[cfg(test)]
mod compression_tests {
    use std::future::Future;

    use super::{CompressionEvent, Store};
    use crate::BudgetWindow;
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn event(
        ts: i64,
        key: Option<Uuid>,
        before: u64,
        after: u64,
        caveman: bool,
        context_before: u64,
        context_after: u64,
    ) -> CompressionEvent {
        CompressionEvent {
            ts,
            request_id: Some(Uuid::new_v4()),
            key_id: key,
            rtk_before: before,
            rtk_after: after,
            caveman,
            context_before,
            context_after,
        }
    }

    #[test]
    fn records_and_sums_compression() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 1000, 400, false, 0, 0))).expect("rtk");
        block(store.record_compression(&event(200, None, 0, 0, true, 0, 0))).expect("caveman");
        block(store.record_compression(&event(300, None, 800, 700, true, 0, 0))).expect("both");

        let all = block(store.compression_summary(None, None)).expect("summary");
        assert_eq!(all.requests, 3);
        assert_eq!(all.rtk_requests, 2, "only rows where RTK removed something");
        assert_eq!((all.rtk_before, all.rtk_after), (1800, 1100));
        assert_eq!(all.caveman_requests, 2);
        assert_eq!(all.context_requests, 0);
        assert_eq!((all.context_before, all.context_after), (0, 0));

        let recent = block(store.compression_summary(Some(200), None)).expect("recent");
        assert_eq!(recent.requests, 2);
        assert_eq!(recent.rtk_before, 800);

        let none = block(store.compression_summary(None, Some(&[]))).expect("scoped to none");
        assert_eq!(none, super::CompressionSummary::default());
    }

    #[test]
    fn records_and_sums_context_mode() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 1000, 400, false, 0, 0)))
            .expect("rtk only");
        block(store.record_compression(&event(200, None, 0, 0, true, 0, 0))).expect("caveman only");
        block(store.record_compression(&event(300, None, 0, 0, false, 5000, 2000)))
            .expect("context only");
        block(store.record_compression(&event(400, None, 800, 700, true, 1200, 300)))
            .expect("all three");

        let all = block(store.compression_summary(None, None)).expect("summary");
        assert_eq!(all.requests, 4);
        assert_eq!(all.context_requests, 2, "only rows with context_before > 0");
        assert_eq!((all.context_before, all.context_after), (6200, 2300));
        assert_eq!(all.rtk_requests, 2);
        assert_eq!((all.rtk_before, all.rtk_after), (1800, 1100));
        assert_eq!(all.caveman_requests, 2);

        let recent = block(store.compression_summary(Some(300), None)).expect("recent");
        assert_eq!(recent.requests, 2);
        assert_eq!(recent.context_requests, 2);
        assert_eq!((recent.context_before, recent.context_after), (6200, 2300));
    }

    #[test]
    fn team_comes_from_the_key_at_insert() {
        let store = Store::open_in_memory().expect("store");
        let alpha = block(store.create_team("alpha", 0, 0, BudgetWindow::Total)).expect("alpha");
        let beta = block(store.create_team("beta", 0, 0, BudgetWindow::Total)).expect("beta");
        let (_, alpha_key) =
            block(store.create_api_key_in_team(Some("a"), Some(alpha.id))).expect("alpha key");
        let (_, beta_key) =
            block(store.create_api_key_in_team(Some("b"), Some(beta.id))).expect("beta key");
        let (_, global_key) = block(store.create_api_key(Some("g"))).expect("global key");

        block(store.record_compression(&event(100, Some(alpha_key.id), 100, 50, false, 0, 0)))
            .expect("alpha row");
        block(store.record_compression(&event(100, Some(beta_key.id), 10, 5, true, 0, 0)))
            .expect("beta row");
        block(store.record_compression(&event(100, Some(global_key.id), 1, 1, true, 0, 0)))
            .expect("unowned row");

        let only_alpha =
            block(store.compression_summary(None, Some(&[alpha.id]))).expect("alpha scope");
        assert_eq!(only_alpha.requests, 1);
        assert_eq!(only_alpha.rtk_before, 100);
        assert_eq!(only_alpha.caveman_requests, 0);

        let both =
            block(store.compression_summary(None, Some(&[alpha.id, beta.id]))).expect("both teams");
        assert_eq!(both.requests, 2);
        assert_eq!(both.rtk_before, 110);
        assert_eq!(
            block(store.compression_summary(None, None))
                .expect("unscoped")
                .requests,
            3,
            "an unscoped reader sees unowned rows too"
        );
    }

    #[test]
    fn retention_prunes_compression_by_cutoff() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 10, 5, false, 0, 0))).expect("old");
        block(store.record_compression(&event(10_000, None, 10, 5, false, 0, 0))).expect("kept");
        assert_eq!(block(store.prune_compression(500)).expect("prune"), 1);
        assert_eq!(
            block(store.compression_summary(None, None))
                .expect("summary")
                .requests,
            1
        );
    }
}

#[cfg(test)]
mod context_tests {
    use std::future::Future;

    use super::{ContextSnapshotRecord, ContextToolGroupRecord, Store, UsageRecord};
    use crate::BudgetWindow;
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn snapshot(
        request_id: Uuid,
        ts: i64,
        key_id: Option<Uuid>,
        session_key: &str,
        client: &str,
    ) -> ContextSnapshotRecord {
        ContextSnapshotRecord {
            request_id,
            ts,
            key_id,
            session_key: session_key.to_string(),
            client: client.to_string(),
            dialect: "openai_chat".to_string(),
            model: "gpt-4.1".to_string(),
            total_tokens: 100,
            system_tokens: 10,
            tools_tokens: 60,
            messages_count: 4,
            results_tokens: 20,
            oversized_results_count: 1,
            oversized_results_tokens: 15,
        }
    }

    fn group(
        request_id: Uuid,
        name: &str,
        kind: &str,
        declared_tools: u64,
        declared_tokens: u64,
        called_count: u64,
    ) -> ContextToolGroupRecord {
        ContextToolGroupRecord {
            request_id,
            group_name: name.to_string(),
            group_kind: kind.to_string(),
            declared_tools,
            declared_tokens,
            called_count,
        }
    }

    #[test]
    fn context_snapshots_and_groups_insert_filter_and_aggregate() {
        let store = Store::open_in_memory().expect("store");
        let team = block(store.create_team("alpha", 0, 0, BudgetWindow::Total)).expect("team");
        let (_, team_key) =
            block(store.create_api_key_in_team(Some("t"), Some(team.id))).expect("team key");
        let (_, global_key) = block(store.create_api_key(Some("g"))).expect("key");

        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let old = Uuid::new_v4();
        block(store.record_context_snapshot(
            &snapshot(first, 1_000, Some(team_key.id), "s1", "claude-code"),
            &[
                group(first, "linear", "mcp", 2, 60, 0),
                group(first, "github", "mcp", 3, 200, 2),
            ],
        ))
        .expect("first");
        block(store.record_context_snapshot(
            &snapshot(second, 2_000, Some(global_key.id), "s2", "codex"),
            &[group(second, "linear", "mcp", 2, 60, 1)],
        ))
        .expect("second");
        block(store.record_context_snapshot(
            &snapshot(old, 100, Some(team_key.id), "s3", "claude-code"),
            &[group(old, "linear", "mcp", 2, 60, 0)],
        ))
        .expect("old");
        block(store.record_usage(&UsageRecord {
            ts: 1_000,
            request_id: Some(first),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(team_key.id),
            cost_micros: 900_000,
            input_tokens: 300_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage");

        let rows = block(store.context_snapshot_rows(500, None, None, None)).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].request_id, first);
        assert_eq!(rows[0].team_id, Some(team.id));
        assert_eq!(rows[0].session_key, "s1");
        assert_eq!(rows[0].total_tokens, 100);
        assert_eq!(rows[0].oversized_results_tokens, 15);
        let scoped = block(store.context_snapshot_rows(500, Some(&[team.id]), None, None))
            .expect("team rows");
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].request_id, first);
        assert!(
            block(store.context_snapshot_rows(500, Some(&[]), None, None))
                .expect("empty")
                .is_empty()
        );
        assert_eq!(
            block(store.context_snapshot_rows(500, None, Some(global_key.id), None))
                .expect("key rows")
                .len(),
            1
        );
        assert_eq!(
            block(store.context_snapshot_rows(500, None, None, Some("codex")))
                .expect("client rows")
                .len(),
            1
        );

        let groups = block(store.context_tool_group_rows(500, Some(&[team.id]), None, None))
            .expect("groups");
        assert_eq!(groups.len(), 2);
        let github = groups
            .iter()
            .find(|row| row.group_name == "github")
            .expect("github");
        assert_eq!(github.group_kind, "mcp");
        assert_eq!(github.declared_tools, 3);
        assert_eq!(github.declared_tokens, 200);
        assert_eq!(github.called_count, 2);
        assert_eq!(github.provider.as_deref(), Some("openai"));
        assert_eq!(github.usage_model.as_deref(), Some("gpt-4.1"));
        assert_eq!(github.cost_micros, 900_000);
        assert_eq!(github.usage_tokens, 300_000);
        let linear = groups
            .iter()
            .find(|row| row.group_name == "linear")
            .expect("linear");
        assert_eq!(linear.called_count, 0);
        let total_declared: u64 = groups.iter().map(|row| row.declared_tokens).sum();
        let calls: u64 = groups.iter().map(|row| row.called_count).sum();
        assert_eq!(total_declared, 260);
        assert_eq!(calls, 2);

        assert_eq!(block(store.prune_context(500)).expect("prune"), 1);
        assert_eq!(
            block(store.context_snapshot_rows(0, None, None, None))
                .expect("after prune")
                .len(),
            2
        );
        assert!(
            block(store.context_tool_group_rows(0, None, None, None))
                .expect("groups after prune")
                .iter()
                .all(|row| row.request_id != old),
            "groups of pruned snapshots must be removed"
        );
    }

    #[test]
    fn context_sql_aggregates_match_window_semantics() {
        let store = Store::open_in_memory().expect("store");
        let (_, key) = block(store.create_api_key(Some("k"))).expect("key");
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let specs = [
            (100, "s1", "claude-code", 100, 10, 60, 1, 15),
            (200, "s1", "claude-code", 80, 5, 20, 0, 0),
            (300, "s2", "claude-code", 60, 2, 42, 1, 5),
            (400, "s3", "claude-code", 40, 0, 0, 0, 0),
            (500, "s4", "codex", 100, 7, 50, 0, 0),
        ];
        for (index, (ts, session, client, total, system, tools, over_count, over_tokens)) in
            specs.iter().enumerate()
        {
            let mut snap = snapshot(ids[index], *ts, Some(key.id), session, client);
            snap.total_tokens = *total;
            snap.system_tokens = *system;
            snap.tools_tokens = *tools;
            snap.oversized_results_count = *over_count;
            snap.oversized_results_tokens = *over_tokens;
            let groups = match index {
                0 => vec![
                    group(ids[0], "linear", "mcp", 2, 30, 0),
                    group(ids[0], "github", "mcp", 1, 5, 0),
                ],
                1 => vec![
                    group(ids[1], "linear", "mcp", 2, 20, 2),
                    group(ids[1], "github", "mcp", 1, 5, 0),
                ],
                2 => vec![
                    group(ids[2], "linear", "mcp", 3, 40, 1),
                    group(ids[2], "github", "mcp", 1, 5, 0),
                ],
                3 => vec![
                    group(ids[3], "linear", "mcp", 1, 10, 0),
                    group(ids[3], "github", "mcp", 1, 5, 0),
                ],
                _ => vec![
                    group(ids[4], "linear", "mcp", 4, 50, 0),
                    group(ids[4], "github", "mcp", 1, 5, 0),
                ],
            };
            block(store.record_context_snapshot(&snap, &groups)).expect("snapshot");
        }
        block(store.record_usage(&UsageRecord {
            ts: 100,
            request_id: Some(ids[0]),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(key.id),
            cost_micros: 300_000,
            input_tokens: 300_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage one");
        block(store.record_usage(&UsageRecord {
            ts: 200,
            request_id: Some(ids[1]),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(key.id),
            cost_micros: 600_000,
            input_tokens: 200_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage two");

        let summary = block(store.context_snapshot_summary(0, None, None, None)).expect("summary");
        assert_eq!(summary.requests, 5);
        assert_eq!(summary.sessions, 4);
        assert_eq!(summary.total_tokens, 380);
        assert_eq!(summary.system_tokens, 24);
        assert_eq!(summary.tools_tokens, 172);
        assert_eq!(summary.oversized_requests, 2);
        assert_eq!(summary.oversized_tokens, 20);

        let clients = block(store.context_client_summaries(0, None, None, None)).expect("clients");
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].client, "claude-code");
        assert_eq!(clients[0].requests, 4);
        assert_eq!(clients[0].sessions, 3);
        assert_eq!(clients[0].total_tokens, 280);
        assert_eq!(clients[1].client, "codex");
        assert_eq!(clients[1].requests, 1);
        assert_eq!(clients[1].sessions, 1);
        assert_eq!(clients[1].total_tokens, 100);

        let groups =
            block(store.context_tool_group_summaries(0, None, None, None)).expect("groups");
        let linear = groups
            .iter()
            .find(|row| row.group_name == "linear")
            .expect("linear");
        assert_eq!(linear.group_kind, "mcp");
        assert_eq!(linear.requests, 5);
        assert_eq!(linear.sessions, 4);
        assert_eq!(linear.declared_tools, 4);
        assert_eq!(linear.total_tokens, 150);
        assert_eq!(linear.calls, 3);
        assert_eq!(linear.called_sessions, 2);
        let github = groups
            .iter()
            .find(|row| row.group_name == "github")
            .expect("github");
        assert_eq!(github.requests, 5);
        assert_eq!(github.sessions, 4);
        assert_eq!(github.total_tokens, 25);
        assert_eq!(github.calls, 0);
        assert_eq!(github.called_sessions, 0);

        let pricing =
            block(store.context_tool_group_pricing(0, None, None, None)).expect("pricing");
        let linear_priced = pricing
            .iter()
            .find(|row| {
                row.group_name == "linear"
                    && row.provider.as_deref() == Some("openai")
                    && row.usage_model.as_deref() == Some("gpt-4.1")
            })
            .expect("linear priced");
        assert_eq!(linear_priced.declared_tokens, 50);
        assert!((linear_priced.fallback_usd - 0.00009).abs() < 1e-12);
        let linear_unpriced = pricing
            .iter()
            .find(|row| row.group_name == "linear" && row.provider.is_none())
            .expect("linear unpriced");
        assert_eq!(linear_unpriced.declared_tokens, 100);
        assert_eq!(linear_unpriced.fallback_usd, 0.0);

        let unused =
            block(store.context_client_unused_group_tokens(0, None, None, None)).expect("unused");
        assert_eq!(unused.len(), 2);
        assert_eq!(unused[0].client, "claude-code");
        assert_eq!(unused[0].tokens, 20);
        assert_eq!(unused[1].client, "codex");
        assert_eq!(unused[1].tokens, 55);

        let overall_median = block(store.context_tool_share_median(0, None, None, None, 1, 2))
            .expect("overall median");
        assert!((overall_median - 0.5).abs() < 1e-12);
        let claude_median =
            block(store.context_tool_share_median(0, None, None, Some("claude-code"), 2, 1))
                .expect("claude median");
        assert!((claude_median - 0.425).abs() < 1e-12);
        let codex_median =
            block(store.context_tool_share_median(0, None, None, Some("codex"), 1, 0))
                .expect("codex median");
        assert!((codex_median - 0.5).abs() < 1e-12);
    }
}

#[cfg(test)]
mod model_source_tests {
    use super::{ModelRow, Store};
    use std::future::Future;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn row(source: &str, context: u32) -> ModelRow {
        ModelRow {
            provider: "openai".to_string(),
            model: "gpt-probe".to_string(),
            display: Some(source.to_string()),
            context: Some(context),
            max_output: None,
            caps: serde_json::json!({}),
            cost: None,
            source: source.to_string(),
            updated_at: 0,
        }
    }

    fn get(store: &Store) -> ModelRow {
        block(store.list_models())
            .expect("list")
            .into_iter()
            .find(|r| r.model == "gpt-probe")
            .expect("the row")
    }

    #[test]
    fn probe_overwrites_synced_and_upstream_rows() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("synced", 8_000))).expect("synced");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(128_000));

        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("upstream", 8_000))).expect("upstream");
        block(store.upsert_model(&row("probe", 200_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(200_000));
    }

    #[test]
    fn synced_and_upstream_cannot_overwrite_a_probe_row() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        block(store.upsert_model(&row("synced", 8_000))).expect("synced cannot win");
        block(store.upsert_model(&row("upstream", 32_000))).expect("upstream cannot win");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(128_000));
    }

    #[test]
    fn probe_applied_to_a_custom_row_keeps_it_custom() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("custom", 64_000))).expect("custom");
        block(store.upsert_model(&row("probe", 200_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "custom");
        assert_eq!(after.context, Some(200_000));
        assert!(block(store.delete_model("openai", "gpt-probe")).expect("delete"));

        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        block(store.upsert_model(&row("custom", 16_000))).expect("custom wins the tie");
        let after = get(&store);
        assert_eq!(after.source, "custom");
        assert_eq!(after.context, Some(16_000));
    }
}

#[cfg(test)]
mod doctor_tests {
    use std::future::Future;

    use super::{DoctorFinding, DoctorRun, DoctorStart, KeyKind, Store};
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn finding(run_id: Uuid, fingerprint: &str, priority: u32) -> DoctorFinding {
        DoctorFinding {
            run_id,
            fingerprint: fingerprint.to_string(),
            source: "rule".to_string(),
            severity: "warn".to_string(),
            priority,
            title: "title".to_string(),
            explanation: "explanation".to_string(),
            action: "action".to_string(),
            est_tokens_saved: Some(500),
            est_usd_cached: Some(0.1),
            est_usd_uncached: Some(0.4),
        }
    }

    fn start(store: &Store, at: i64, model: Option<&str>) -> DoctorRun {
        let DoctorStart::Started(run) =
            block(store.start_doctor_run(at, model, None)).expect("start")
        else {
            panic!("expected run")
        };
        run
    }

    #[test]
    fn doctor_starts_serialize_across_replicas() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let open = || Store::open(&path.join("doctor.db"), None).expect("open");
        let first = open();
        let second = open();
        let barrier = std::sync::Barrier::new(2);
        let attempt = |store: &Store| {
            barrier.wait();
            block(store.start_doctor_run(1000, None, None)).expect("attempt")
        };
        let (a, b) = std::thread::scope(|scope| {
            let peer = scope.spawn(|| attempt(&second));
            (attempt(&first), peer.join().expect("peer"))
        });
        assert!(matches!(
            (a, b),
            (DoctorStart::Running, DoctorStart::Started(_))
                | (DoctorStart::Started(_), DoctorStart::Running)
        ));
        drop((first, second));
        std::fs::remove_dir_all(path).expect("cleanup");
    }

    #[test]
    fn doctor_schedule_persists_skips_and_counts_only_external_usage() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("key");
        block(store.arm_doctor(1000, true)).expect("enable");
        block(store.arm_doctor(2000, false)).expect("restart");
        assert_eq!(
            block(store.next_doctor_run(21600)).expect("next"),
            Some(22600)
        );
        assert_eq!(
            block(store.next_doctor_run(86400)).expect("changed"),
            Some(87400)
        );
        for i in 0..20 {
            let mut record = super::capture_tests::usage(Uuid::new_v4(), 1100);
            if i == 0 {
                record.key_id = Some(key.id)
            }
            block(store.record_usage(&record)).expect("usage");
        }
        let scheduled = |at| block(store.start_doctor_run(at, None, Some(21600))).expect("tick");
        assert_eq!(scheduled(22600), DoctorStart::Skipped);
        assert_eq!(
            block(store.next_doctor_run(21600)).expect("next"),
            Some(44200)
        );
        for _ in 0..20 {
            block(store.record_usage(&super::capture_tests::usage(Uuid::new_v4(), 23000)))
                .expect("usage");
        }
        assert_eq!(scheduled(44199), DoctorStart::Skipped);
        let DoctorStart::Started(mut run) = scheduled(44200) else {
            panic!("due")
        };
        assert_eq!(
            block(store.start_doctor_run(44201, None, None)).expect("peer"),
            DoctorStart::Running
        );
        run.status = "ok".into();
        block(store.finish_doctor_run(&run, &[])).expect("finish");
        assert_eq!(scheduled(44201), DoctorStart::Skipped);
        assert_eq!(
            block(store.start_doctor_run(44201, None, None)).expect("manual"),
            DoctorStart::Cooldown(899)
        );
    }

    #[test]
    fn doctor_finish_failure_marks_row_failed() {
        let store = Store::open_in_memory().expect("store");
        let mut run = start(&store, 1000, None);
        run.status = "ok".into();
        let duplicate = finding(run.id, "duplicate", 1);
        assert!(block(store.finish_doctor_run(&run, &[duplicate.clone(), duplicate])).is_err());
        assert_eq!(
            block(store.latest_doctor_run())
                .expect("latest")
                .expect("row")
                .status,
            "failed"
        );
        assert!(block(store.doctor_findings(run.id))
            .expect("rollback")
            .is_empty());
    }

    #[test]
    fn doctor_runs_findings_dismissals_and_orphan_sweep_round_trip() {
        let store = Store::open_in_memory().expect("store");
        let created = start(&store, 1_000, Some("openai/gpt-4.1"));
        assert_eq!(created.status, "running");
        assert_eq!(created.mode, "rules");
        assert_eq!(created.id.to_string().len(), 36);
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest, created);

        let mut finished = created.clone();
        finished.finished_at = Some(1_010);
        finished.status = "ok".to_string();
        finished.mode = "llm".to_string();
        finished.input_tokens = 118;
        finished.output_tokens = 64;
        finished.summary = Some("summary".to_string());
        block(store.finish_doctor_run(
            &finished,
            &[
                finding(created.id, "second:-:-", 2),
                finding(created.id, "first:-:-", 1),
            ],
        ))
        .expect("finish");
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest, finished);
        let findings = block(store.doctor_findings(created.id)).expect("findings");
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].fingerprint, "first:-:-");
        assert_eq!(findings[0].priority, 1);
        assert_eq!(findings[1].fingerprint, "second:-:-");
        assert_eq!(findings[0].est_tokens_saved, Some(500));
        assert_eq!(findings[0].est_usd_cached, Some(0.1));
        assert!(block(store.doctor_dismissals())
            .expect("dismissals")
            .is_empty());
        block(store.set_doctor_dismissal("first:-:-", Some("ada@example.com"), 2_000, 500))
            .expect("dismiss");
        block(store.set_doctor_dismissal("first:-:-", Some("ada@example.com"), 2_100, 600))
            .expect("redismiss");
        let dismissals = block(store.doctor_dismissals()).expect("dismissals");
        assert_eq!(dismissals.len(), 1);
        assert_eq!(dismissals[0].fingerprint, "first:-:-");
        assert_eq!(
            dismissals[0].dismissed_by.as_deref(),
            Some("ada@example.com")
        );
        assert_eq!(dismissals[0].dismissed_at, 2_100);
        assert_eq!(dismissals[0].tokens_at_dismissal, 600);
        block(store.clear_doctor_dismissal("first:-:-")).expect("clear");
        assert!(block(store.doctor_dismissals())
            .expect("dismissals")
            .is_empty());

        let mut stale = start(&store, 3_000, None);
        assert_eq!(
            block(store.fail_orphan_doctor_runs(3_300, "restart")).expect("live"),
            0
        );
        assert_eq!(
            block(store.fail_orphan_doctor_runs(3_301, "restart")).expect("sweep"),
            1
        );
        stale.status = "ok".into();
        block(store.finish_doctor_run(&stale, &[finding(stale.id, "late", 1)])).expect("late");
        assert!(block(store.doctor_findings(stale.id))
            .expect("late findings")
            .is_empty());
        let after = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(after.id, stale.id);
        assert_eq!(after.status, "failed");
        assert_eq!(after.finished_at, Some(3_301));
        assert_eq!(after.error.as_deref(), Some("restart"));
    }

    #[test]
    fn prune_doctor_keeps_last_30_runs_and_their_findings() {
        let store = Store::open_in_memory().expect("store");
        let mut ids = Vec::new();
        for index in 1..=35i64 {
            let run = start(&store, index * 900, None);
            let mut finished = DoctorRun {
                finished_at: Some(index * 900),
                status: "ok".to_string(),
                mode: "rules".to_string(),
                error: Some("no model".to_string()),
                ..run.clone()
            };
            finished.summary = None;
            block(
                store.finish_doctor_run(&finished, &[finding(run.id, "unused_group:linear:-", 1)]),
            )
            .expect("finish");
            ids.push(run.id);
        }
        assert_eq!(block(store.prune_doctor(100 * 900)).expect("prune"), 5);
        let count: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM doctor_runs", [], |r| r.get(0))
            .expect("count runs");
        assert_eq!(count, 30);
        let finding_count: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM doctor_findings", [], |r| r.get(0))
            .expect("count findings");
        assert_eq!(finding_count, 30);
        for id in &ids[..5] {
            assert!(
                block(store.doctor_findings(*id))
                    .expect("findings")
                    .is_empty(),
                "findings of a pruned run are removed"
            );
        }
        assert_eq!(
            block(store.doctor_findings(ids[34]))
                .expect("findings")
                .len(),
            1
        );
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest.started_at, 35 * 900);
        assert_eq!(latest.id, ids[34]);
        assert_eq!(
            block(store.prune_doctor(100 * 900)).expect("prune again"),
            0
        );
    }

    #[test]
    fn doctor_key_kind_is_system_and_distinct() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Context Doctor"))
                .expect("ensure doctor key");
        assert!(created);
        assert_eq!(key.kind, KeyKind::Doctor);
        assert_eq!(key.kind.as_str(), "doctor");
        assert!(key.kind.is_system());
        assert_eq!(KeyKind::from_stored("doctor"), KeyKind::Doctor);
        assert!(block(store.list_api_keys())
            .expect("list keys")
            .iter()
            .any(|row| row.id == key.id && row.kind == KeyKind::Doctor));
        block(store.update_api_key(
            key.id,
            &super::ApiKeyPatch {
                is_active: Some(false),
                ..Default::default()
            },
        ))
        .expect("disable");
        let (_, active, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("reactivate");
        assert!(active.is_active && !created);
        assert_eq!(active.id, key.id);
        assert!(block(store.delete_api_key(key.id)).expect("delete"));
        let (_, next, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("recreate");
        assert!(created && next.is_active);
        assert_ne!(next.id, key.id);
        let (_, user) = block(store.create_api_key(Some("user"))).expect("user key");
        assert_eq!(block(store.count_api_keys()).expect("count"), 1);
        assert_ne!(user.id, key.id);
    }

    #[test]
    fn doctor_schedule_cursor_counts_only_new_external_usage() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("key");
        block(store.arm_doctor(1_000, true)).expect("enable");
        let mut keyed = super::capture_tests::usage(Uuid::new_v4(), 1_100);
        keyed.key_id = Some(key.id);
        block(store.record_usage(&keyed)).expect("keyed doctor usage");
        let mut tagged = super::capture_tests::usage(Uuid::new_v4(), 1_100);
        tagged.tag = Some("doctor".to_string());
        block(store.record_usage(&tagged)).expect("tagged doctor usage");
        for _ in 0..19 {
            block(store.record_usage(&super::capture_tests::usage(Uuid::new_v4(), 22_600)))
                .expect("usage");
        }
        let scheduled = |at| block(store.start_doctor_run(at, None, Some(21_600))).expect("tick");
        assert_eq!(scheduled(22_600), DoctorStart::Skipped);
        block(store.record_usage(&super::capture_tests::usage(Uuid::new_v4(), 22_600)))
            .expect("same-second usage");
        assert_eq!(scheduled(44_200), DoctorStart::Skipped);
        for _ in 0..20 {
            block(store.record_usage(&super::capture_tests::usage(Uuid::new_v4(), 22_600)))
                .expect("usage");
        }
        assert!(matches!(scheduled(65_800), DoctorStart::Started(_)));
    }
}

#[cfg(test)]
mod pragma_tests {
    use super::{Store, StoreInner};

    #[test]
    fn every_connection_keeps_temp_storage_in_memory() {
        let dir = std::env::temp_dir().join(format!("rrouter-pragma-{}", std::process::id()));
        let path = dir.join("rrouter.db");
        std::fs::remove_dir_all(&dir).ok();
        let store = Store::open_with_readers(&path, None, 3).expect("open");

        let writer: i64 = store
            .conn()
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .expect("writer pragma");
        assert_eq!(writer, 2, "the writer spills temp storage to disk");

        let pool = match &store.inner {
            StoreInner::Sqlite { readers, .. } => readers.as_ref().expect("read pool"),
            StoreInner::Postgres { .. } => panic!("expected sqlite store"),
        };
        let mut readers = Vec::new();
        for _ in 0..pool.size() {
            let reader = pool.lease();
            let value: i64 = reader
                .query_row("PRAGMA temp_store", [], |r| r.get(0))
                .expect("reader pragma");
            assert_eq!(value, 2, "a pooled reader spills temp storage to disk");
            readers.push(reader);
        }
        assert_eq!(pool.in_use(), 3);
        store
            .conn()
            .execute(
                "INSERT INTO disabled_models (model) VALUES ('writer-alive')",
                [],
            )
            .expect("the writer is not blocked by leased readers");
        drop(readers);
        assert_eq!(pool.in_use(), 0);

        drop(store);
        std::fs::remove_dir_all(&dir).ok();
    }
}
