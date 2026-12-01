//! `Store`: the single embedded SQLite database behind the gateway.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection as Sql, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::teams::Team;

use crate::crypto::Cipher;
use crate::migrations;
use rrouter_auth::{CredentialStore, Credentials};

/// Prefix of every gateway API key. The remainder is 32 hex chars of CSPRNG output.
pub const API_KEY_PREFIX: &str = "sk-rr-";
const API_KEY_SECRET_HEX_LEN: usize = 32;
/// Longest human-readable API-key name.
pub const MAX_API_KEY_NAME: usize = 100;
/// Longest operator-given connection name shown on the dashboard.
pub const MAX_CONNECTION_NAME: usize = 80;
/// Longest smart-router model reference.
pub const MAX_COMBO_ROUTER_MODEL: usize = 200;

/// A stored provider credential set. `credentials` comes from the encrypted `data` blob.
#[derive(Debug, Clone)]
pub struct Connection {
    pub id: Uuid,
    pub provider: String,
    pub auth_type: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub priority: i32,
    /// Traffic share for the weighted strategy, `1..=1000` (higher = more traffic).
    /// The weighted planner reads it; the priority strategy ignores it.
    pub weight: u32,
    pub is_active: bool,
    pub credentials: Credentials,
    pub backoff_level: u32,
    pub last_error: Option<String>,
    pub last_error_code: Option<u16>,
    pub last_error_at: Option<i64>,
    /// Class token of an upstream refusal of this *account*
    /// ([`rrouter_core::Refusal::code`]), or `None` when the provider has not refused it.
    /// A non-`None` value always travels with `is_active = false`: the account was retired
    /// by the provider, not switched off by an operator, and routing filters on
    /// `is_active` so it stops being a candidate for every model.
    pub refusal: Option<String>,
    /// Owning team. `None` means the account is shared/instance-wide: it serves global
    /// (non-team) keys and admin probes, and is deliberately **not** visible to any team
    /// scope — a team key must not spend an operator's shared account.
    pub team_id: Option<Uuid>,
    /// Dashboard attribution only: the user who added the account. Not an access grant,
    /// so it is never consulted for routing or visibility.
    pub owner_user_id: Option<Uuid>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Which provider accounts a read may see.
///
/// Two scopes, not a filter with an "include shared" flag: the difference between "the
/// whole instance" and "one tenant" is a security boundary, so it is a type rather than a
/// nullable argument whose `None` could be read either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionScope {
    /// Instance-wide view: every account, team-owned or shared. Admin/reporting reads and
    /// the routing of keys that belong to no team.
    Global,
    /// Strict tenant view: only rows whose `team_id` is exactly this team. Shared rows
    /// (`team_id IS NULL`) belong to the instance, not to any team, so they are excluded.
    Team(Uuid),
}

impl ConnectionScope {
    /// The scope a caller's team implies: a key outside every team is instance-wide.
    pub fn for_team(team_id: Option<Uuid>) -> Self {
        match team_id {
            Some(team) => Self::Team(team),
            None => Self::Global,
        }
    }
}

/// What a key may do. An `Inference` key spends tokens through `/v1/*`; an `Admin`
/// key manages the gateway through `/api/*` and `/metrics` and is refused by `/v1/*`.
///
/// Scope is a separate axis from the limits, so an operator can grant administration
/// without also granting spend (and without sharing one global admin token).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyScope {
    /// The default for every key, and for every key created before v16.
    #[default]
    Inference,
    Admin,
}

impl KeyScope {
    /// The wire and column spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Admin => "admin",
        }
    }

    /// Strict parse for client input: anything but the two spellings is `None`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "inference" => Some(Self::Inference),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Lenient read for a stored value. An unknown spelling reads as `Inference`, the
    /// narrower scope: a row written by a newer build can never administer the gateway
    /// on a build that does not understand its scope.
    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

/// Who manages a key. `User` keys are created by an operator and their plaintext is shown
/// once; a system kind is created and kept by the gateway itself, one row per kind, with
/// its plaintext sealed at rest so the same key survives a restart.
///
/// Kind is a separate axis from [`KeyScope`]: scope says which surface a key may call,
/// kind says who owns it and which extra admission rule the gateway applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyKind {
    /// Operator-created. The default for every key, and for every key created before v36.
    #[default]
    User,
    /// The dashboard playground's key: accepted on `/v1` only from the playground.
    Playground,
}

impl KeyKind {
    /// The wire and column spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Playground => "playground",
        }
    }

    /// Lenient read for a stored value. An unknown spelling reads as `Playground`, the
    /// most restricted kind: a system key written by a newer build must never become an
    /// unrestricted user key on a build that does not understand its kind.
    pub fn from_stored(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            _ => Self::Playground,
        }
    }

    /// Is this key managed by the gateway rather than an operator?
    pub fn is_system(self) -> bool {
        self != Self::User
    }
}

/// A gateway API key. Only the SHA-256 hex of the plaintext is persisted.
///
/// The governance columns are the virtual-key contract: `0` means unlimited for the
/// numeric caps, `None` means unset for the nullable ones. Spend is not stored here —
/// it is the SQL sum over `usage` for this key (see [`Store::api_key_spend`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKey {
    pub id: Uuid,
    pub key_hash: String,
    pub name: Option<String>,
    pub is_active: bool,
    /// Whether this key may spend tokens (`Inference`) or administer the gateway (`Admin`).
    pub scope: KeyScope,
    pub created_at: i64,
    /// Requests per minute allowed; 0 = unlimited.
    pub rpm: u32,
    /// Tokens per minute allowed; 0 = unlimited. Measured post-hoc from the tokens
    /// recorded for this key in the last 60 s — a single request can overshoot it.
    pub tpm: u32,
    /// Token budget per `budget_window`; 0 = unlimited. Spend is the durable `usage` sum.
    pub budget_tokens: u64,
    /// Spend budget per `budget_window` in micro-USD (millionths of a dollar); 0 = unlimited.
    /// Compared against the summed `usage.cost_micros` of this key inside the window.
    pub budget_micros: u64,
    /// Exact model refs or `provider/*` globs; `None` = every model.
    pub allowed_models: Option<Vec<String>>,
    /// Unix seconds after which the key is refused; `None` = never.
    pub expires_at: Option<i64>,
    /// Span of time the two budgets are measured over; see [`BudgetWindow`].
    pub budget_window: BudgetWindow,
    /// Traffic policy; `None` = no checks at all for this key.
    pub guardrails: Option<Guardrails>,
    /// Owning team; `None` = an instance-wide key. A team key is routed only to that
    /// team's provider accounts (see [`ConnectionScope`]).
    pub team_id: Option<Uuid>,
    /// Owning user; `None` = not attributed to a person. Group access grants to users
    /// match this identity.
    pub owner_user_id: Option<Uuid>,
    /// Who manages the key; see [`KeyKind`].
    pub kind: KeyKind,
    /// Last successful authentication, unix seconds; `0` = never used.
    pub last_used_at: i64,
    /// Optional default free-form group slug for this key; `None` = no default group.
    pub default_group: Option<String>,
}

impl ApiKey {
    /// May this key be used as a credential at `now`? Active and unexpired — the two
    /// facts every credential path checks, so the `/v1` and admin gates ask once.
    ///
    /// Scope is not part of this: which routes a live key may call is the gateway's
    /// decision, not the store's.
    pub fn is_live(&self, now: i64) -> bool {
        self.is_active && self.expires_at.is_none_or(|expires_at| now < expires_at)
    }
}

/// Policy checks applied to one key's traffic: a prompt-size cap, blocked substrings, and
/// whether the response is scanned for them too.
///
/// Every field is optional and the empty document is equivalent to "no policy" — the
/// store turns `{}` into NULL, so "no guardrails" has exactly one representation. The
/// checks themselves live in the gateway; this type only defines the shape and the
/// invariants a stored policy must satisfy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guardrails {
    /// Refuse a request whose prompt text is longer than this many characters. `0`
    /// means "no prompt at all", which is a policy, not "unlimited": unlimited is
    /// `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_prompt_chars: Option<usize>,
    /// Case-insensitive substrings that refuse the request (prompt) or the response
    /// (when `scan_output`). Plain substrings, no regex engine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<String>,
    /// Scan response text for `blocked` too. Without `blocked` terms this does nothing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub scan_output: bool,
    /// Redact email addresses, phone numbers, payment cards and credential-shaped strings
    /// in this key's prompt and response. Off by default: redaction changes what the model
    /// and the client see, so it is an explicit per-key opt-in.
    #[serde(default, skip_serializing_if = "is_false")]
    pub redact_pii: bool,
}

/// `skip_serializing_if` for a flag that is off by default.
fn is_false(value: &bool) -> bool {
    !*value
}

impl Guardrails {
    /// Most blocked terms one key may carry: a policy that needs more is a content
    /// filter, and a 200-term list is already an order of magnitude past useful.
    pub const MAX_BLOCKED_TERMS: usize = 200;
    /// Longest single blocked term, in characters.
    pub const MAX_TERM_CHARS: usize = 200;

    /// Does this policy do anything at all? An all-default document is stored as NULL.
    pub fn is_empty(&self) -> bool {
        self.max_prompt_chars.is_none()
            && self.blocked.is_empty()
            && !self.scan_output
            && !self.redact_pii
    }

    /// Reject a policy the gateway cannot enforce as written. A bad policy is a client
    /// error: silently dropping a term would leave an operator believing traffic is
    /// filtered when it is not.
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

    /// Does the response side need scanning? `scan_output` without terms is a no-op.
    pub fn scans_output(&self) -> bool {
        self.scan_output && !self.blocked.is_empty()
    }

    /// The first blocked term contained in `text`, case-insensitively.
    ///
    /// Lowercasing both sides is what makes the match Unicode-safe: comparing bytes or
    /// ASCII-only case folding would miss `Ä`/`ä`. Returned as written in the policy so
    /// the refusal can name the term the operator configured.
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

/// A partial update of an [`ApiKey`]. Absent = leave alone; `Some(None)` = clear a
/// nullable column. Mirrors the `PATCH /api/keys/{id}` body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyPatch {
    pub is_active: Option<bool>,
    /// `Some(None)` clears the display name; a string is trimmed before storage.
    pub name: Option<Option<String>>,
    /// `inference` (spend) or `admin` (administer). Not nullable: a key is always one.
    pub scope: Option<KeyScope>,
    pub rpm: Option<u32>,
    pub tpm: Option<u32>,
    pub budget_tokens: Option<u64>,
    /// Integer, so `null` never clears: `0` is the "unlimited" value.
    pub budget_micros: Option<u64>,
    /// `Some(None)` clears the allowlist (back to every model).
    pub allowed_models: Option<Option<Vec<String>>>,
    /// `Some(None)` clears the expiry (back to never).
    pub expires_at: Option<Option<i64>>,
    pub budget_window: Option<BudgetWindow>,
    /// `Some(None)` clears the policy. An empty document is normalised to `None`, so
    /// `{}` and `null` leave a key with no guardrails.
    pub guardrails: Option<Option<Guardrails>>,
    /// `Some(None)` clears the owner.
    pub owner_user_id: Option<Option<Uuid>>,
    /// `Some(None)` clears the default group; a string is trimmed before storage.
    pub default_group: Option<Option<String>>,
}

impl ApiKeyPatch {
    /// Apply this patch to `key` in place. Pure, so the merge rule is testable on its
    /// own and the SQL only ever writes the merged row.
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
            // `{}` and `null` are the same policy: none. Normalising here keeps the
            // merged row identical to what a later read returns.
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

/// The span of time a key's budgets are measured over. `Total` is lifetime, the
/// pre-v12 behaviour; the others reset at UTC boundaries (see [`window_start`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BudgetWindow {
    #[default]
    Total,
    Daily,
    Weekly,
    Monthly,
}

/// Limits for one upstream account (a connection) over a [`BudgetWindow`]. The window
/// shares the key budgets' UTC calendar boundaries, so `daily` means "since 00:00 UTC",
/// and every `0` limit means unlimited — a quota row with three zeros still records the
/// window the UI shows usage for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuota {
    pub connection_id: Uuid,
    pub window: BudgetWindow,
    pub max_requests: u64,
    pub max_tokens: u64,
    pub max_cost_micros: u64,
}

/// What one account spent inside a window. `tokens` counts every billable token the
/// usage row recorded (input, output and both cache directions), matching the key
/// budgets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountUsage {
    pub connection_id: Uuid,
    pub requests: u64,
    pub tokens: u64,
    pub cost_micros: u64,
}

/// A quota row with the spend it is measured against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuotaState {
    pub quota: AccountQuota,
    pub usage: AccountUsage,
    pub exhausted: bool,
    /// End of the current window (unix seconds); `None` for an all-time quota.
    pub resets_at: Option<i64>,
}

/// Accounts the planner must skip, plus the shortest wait until one of them is usable
/// again — the `Retry-After` of the `429` when nobody else can serve the request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExhaustedAccounts {
    pub connections: std::collections::HashSet<Uuid>,
    pub retry_after_secs: Option<u64>,
}

impl BudgetWindow {
    /// The wire and column spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Total => "total",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }

    /// Strict parse for client input: anything but the four spellings is `None`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "total" => Some(Self::Total),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    /// Lenient read for a stored value. An unknown spelling reads as `Total`, the
    /// strictest window: all-time spend can only refuse more, never less.
    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

/// Start of the budget window containing `now` (unix seconds), or `None` for
/// [`BudgetWindow::Total`] (all time). Windows are UTC calendar spans: a day starts at
/// 00:00, a week at Monday 00:00, a month on its 1st at 00:00.
pub fn window_start(window: BudgetWindow, now: i64) -> Option<i64> {
    const DAY: i64 = 86_400;
    let days = now.div_euclid(DAY);
    let first_day = match window {
        BudgetWindow::Total => return None,
        BudgetWindow::Daily => days,
        // 1970-01-01 was a Thursday; with Monday = 0 that is weekday index 3.
        BudgetWindow::Weekly => days - (days + 3).rem_euclid(7),
        BudgetWindow::Monthly => {
            let (year, month, _) = civil_from_days(days);
            days_from_civil(year, month, 1)
        }
    };
    Some(first_day * DAY)
}

/// End of the window that starts at `start` (unix seconds), i.e. when a quota measured
/// from that start resets. `None` for all time.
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

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12; // March = 0
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month, day) of `days` since 1970-01-01 (H. Hinnant's algorithm).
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

/// Model alias -> `"provider/model"` target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAlias {
    pub alias: String,
    pub target: String,
}

/// Longest ping model reference.
pub const MAX_QUOTA_PING_MODEL: usize = 200;
/// Schema spelling of the auto-ping mode.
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

/// One connection's auto-ping configuration plus its last outcome.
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

/// One per-key model mapping: the client's `from` ref is routed as `to`.
///
/// A mapping is one hop and runs before alias/combo resolution, so a client can keep a
/// stable model name while the operator repoints it for that key alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyModel {
    pub from: String,
    pub to: String,
}

/// Ordered fallback chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    pub id: Uuid,
    /// The name routing resolves this combo by: [`crate::canonical_ref`] of
    /// [`Self::stored_name`], so a row written before the normaliser (`My Combo`) is
    /// called as `my-combo` without being rewritten.
    pub name: String,
    /// The name exactly as the row holds it: equal to `name` for every row the
    /// normaliser wrote.
    pub stored_name: String,
    pub models: Vec<String>,
    pub strategy: ComboStrategy,
    /// Decision model for [`ComboStrategy::Smart`]; always `None` for the other
    /// strategies. Never a combo itself (that would recurse).
    pub router_model: Option<String>,
    /// Durable round-robin cursor. Internal: the API shows it, but create/update reset it.
    pub cursor: i64,
    pub created_at: i64,
}

/// How a combo orders its models for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComboStrategy {
    /// The stored order is the fallback chain.
    Fallback,
    /// Durable rotation: each request starts one model later and wraps.
    RoundRobin,
    /// A decision model picks one listed model; failure falls back to the first.
    Smart,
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

    /// Lenient read for a stored row: an unrecognised value is the pre-v31 behaviour.
    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Fallback)
    }
}

/// A reusable named system prompt; `body` is the current revision.
///
/// `version` counts body revisions only — renaming a template does not consume one — so
/// every version number maps to exactly one stored body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplate {
    pub id: String,
    pub name: String,
    pub body: String,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One historical body of a template. `version` matches [`PromptTemplate::version`]
/// when that revision is the current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateVersion {
    pub version: i64,
    pub body: String,
    pub created_at: i64,
}

/// One row of the model registry.
///
/// `source` decides precedence — `custom` > `upstream` > `synced` > `catalog`
/// (`catalog` rows are never stored, they come from [`rrouter_router::Catalog`]) —
/// and [`Store::upsert_model`] refuses to lower it. `caps` is the stored JSON object
/// of capability overrides: a key that is absent falls through to the row this one
/// overlays.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub caps: serde_json::Value,
    /// Per-million-token pricing, when a catalog publishes it. `null` means unknown.
    pub cost: Option<serde_json::Value>,
    pub source: String,
    /// Set by [`Store::upsert_model`]; the field is ignored on write.
    pub updated_at: i64,
}

/// One stored price candidate for a model: the row's `cost` blob plus the source that
/// wrote it, so the caller can apply the same precedence the registry merge uses
/// (`custom` > `upstream` > `synced`). Several rows can match when a vendor catalog is
/// mirrored under a product-line provider (`openai` → `codex`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCost {
    pub provider: String,
    pub cost: serde_json::Value,
    pub source: String,
}

/// One discovered free model: the answer of a discovery run for a `(provider, model)` pair.
///
/// `free` is stored rather than derived because the two signals disagree by design: a
/// provider's own list can advertise a `:free` variant that no price registry knows, and a
/// registry can price a model at zero that the provider never labels. `source` records
/// which signal won (`provider-list`, `registry`, `document`).
#[derive(Debug, Clone, PartialEq)]
pub struct FreeModel {
    pub provider: String,
    pub model: String,
    pub free: bool,
    /// Published `input + output` USD per million tokens; `None` when the registry has no
    /// price for this model at all (which is not the same as free).
    pub price: Option<f64>,
    pub source: String,
    /// The account whose discovery run proved this row, when one did.
    pub connection_id: Option<Uuid>,
    pub discovered_at: i64,
}

/// The imported free-mode document, verbatim, plus the routing knobs it declared.
#[derive(Debug, Clone, PartialEq)]
pub struct FreeModeConfig {
    pub document: serde_json::Value,
    pub routing: serde_json::Value,
    pub updated_at: i64,
}

/// One provider's shorthand code and, for an operator-defined provider, its transport.
///
/// Built-in rows carry only `provider` and `code`: the binary's transport table owns
/// everything else. A custom row fills `display`, `dialect`, and `base_url`, and its
/// `provider` id lives in the same namespace as a compiled one, so routing, usage and
/// model rows need no second key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderProfile {
    pub provider: String,
    pub code: String,
    pub display: Option<String>,
    /// `openai` (Chat Completions) or `anthropic` (Messages) for a custom provider.
    pub dialect: Option<String>,
    /// Chat endpoint origin or path for a custom provider.
    pub base_url: Option<String>,
    pub created_at: i64,
}

/// A named api-key account on a protocol provider that owns its endpoint.
///
/// The dashboard before custom providers created these as ordinary accounts on
/// `openai`/`anthropic` with `credentials.base_url_override`; the endpoint identity the
/// operator meant lives only in the name and the override (see
/// [`Store::legacy_custom_endpoints`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyCustomEndpoint {
    pub connection_id: Uuid,
    /// The protocol provider the account was created on (`openai` or `anthropic`).
    pub provider: String,
    /// The operator's endpoint name, trimmed.
    pub name: String,
    /// `credentials.base_url_override`, trimmed of a trailing slash.
    pub base_url: String,
}

/// One completed request. Never contains prompt or response bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    /// Row id, set when read back; ignored on write.
    pub id: Option<i64>,
    pub ts: i64,
    /// UUID echoed to the client as `x-request-id`; `None` for rows written before v8.
    pub request_id: Option<Uuid>,
    /// W3C trace id this request ran under (v25 column), so the usage row joins the
    /// request log and its attempts. `None` for rows written before v25, and for a writer
    /// that has no trace context at all (a rerank row today; store/router tests).
    pub trace_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub connection_id: Option<Uuid>,
    /// Client endpoint that carried the request, e.g. `/v1/messages`.
    pub endpoint: Option<String>,
    /// Gateway key that paid for the request; `None` for anonymous traffic.
    pub key_id: Option<Uuid>,
    /// What the request cost in micro-USD (millionths of a dollar), priced from the
    /// registry's per-million-token rates at record time; 0 = no known price.
    pub cost_micros: u64,
    pub input_tokens: u32,
    pub output_tokens: u32,
    /// Prompt-cache reads (billed at a discount) and writes (billed at a premium).
    pub cache_read_tokens: u32,
    pub cache_write_tokens: u32,
    pub latency_ms: u32,
    /// Milliseconds from request start to the first model output; 0 when unmeasured.
    pub ttft_ms: u32,
    /// Milliseconds from sending the upstream request to its response headers. `0` when
    /// the transport was not measured (passthroughs, old rows).
    pub upstream_ms: u32,
    pub status: u16,
    pub streamed: bool,
    pub error: Option<String>,
    /// Model the client asked for, before key mapping, aliasing or combo resolution.
    pub requested_model: Option<String>,
    /// Provider terminal reason: `stop`, `length`, `tool_calls`, `content_filter`.
    pub finish_reason: Option<String>,
    /// Effort the client requested for thinking, e.g. `minimal` or `high`.
    pub reasoning_effort: Option<String>,
    /// Thinking tokens, already included in `output_tokens`; `0` when unreported.
    pub reasoning_tokens: u32,
    /// Conversation id the client sent, when it sent one.
    pub session_id: Option<String>,
    /// Reason the request fell back to the free pool (`quota`, `rate_limit`,
    /// `payment_required`), or `None` when served normally.
    pub fallback_reason: Option<String>,
    /// Stable machine-readable reason a request failed before any provider was
    /// dispatched (`provider` is empty): `unknown_model`, `no_healthy_candidate`,
    /// `group_empty`, `auth`, `governance`, `budget`, `rate_limited`, `overloaded`,
    /// `bad_request`, `upstream`, `translation`, `timeout`, `store`, `transport`, or
    /// `other`. `None` on served requests and pre-v47 rows.
    pub unrouted_reason: Option<String>,
    /// The ref routing dispatched on after alias and combo resolution
    /// (`main/deepseek-v4.1-flash-1017`), or `None` when nothing resolved (pre-v48 rows,
    /// and requests that failed before planning).
    pub resolved_ref: Option<String>,
    /// The resolution steps as one line each (`combo main (fallback): a, b`,
    /// `alias fast -> x`), newline-separated. `None` when there were none.
    pub route_trail: Option<String>,
}

/// Outcome class for [`UsageQuery::status`]. `Success` is a 2xx answer with no error text;
/// `Error` is the dashboard's rule everywhere else: `status >= 400 OR error IS NOT NULL`.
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

/// Filters and keyset cursor for [`Store::recent_usage`]. Every field except `limit` is
/// optional and an unset field does not constrain the walk. All filters are applied in SQL,
/// so each page is the next `limit` rows of the filtered set rather than a filtered slice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageQuery {
    /// Keep rows with `ts >= since`.
    pub since: Option<i64>,
    /// Cursor `ts` of the last row on the previous page.
    pub before_ts: Option<i64>,
    /// Cursor `id` of the last row on the previous page; with `before_ts`, pages exactly.
    pub before_id: Option<i64>,
    /// Exact provider match.
    pub provider: Option<String>,
    /// Stored model string, matched exactly.
    pub model: Option<String>,
    /// Bare model id that also matches. The gateway sets it when the caller passed
    /// `provider/model`, so both spellings of a stored model are found.
    pub bare_model: Option<String>,
    /// Gateway key that paid for the request.
    pub key_id: Option<Uuid>,
    pub status: Option<StatusFilter>,
    /// Rows per page.
    pub limit: usize,
}

/// One candidate that was dispatched for a request.
///
/// A request has one attempt per candidate the dispatcher actually sent to, numbered
/// from 1 in dispatch order, so a fallback is readable from the log alone. `status` is
/// the upstream HTTP status when there was one and `0` when nobody answered (transport
/// failure, timeout, breaker). A row is the per-candidate record of a request that
/// failed in the end; the request itself also gets one terminal usage row carrying the
/// client-facing error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRecord {
    /// Row id, set when read back; ignored on write.
    pub id: Option<i64>,
    pub request_id: Uuid,
    pub ts: i64,
    /// 1-based position in dispatch order.
    pub attempt: u32,
    pub provider: String,
    /// Model id actually sent upstream, not the client's alias.
    pub model: String,
    pub connection_id: Option<Uuid>,
    pub status: u16,
    /// Same message the client received for this attempt.
    pub error: Option<String>,
    pub latency_ms: u32,
    /// Gateway key that paid for the request; `None` for anonymous traffic.
    pub key_id: Option<Uuid>,
}

/// One stored exact-match response.
///
/// `key` is the hash of the caller's key id and the canonical request ([`cache_key`]);
/// `body` is the JSON the client received, never a prompt. `hits` counts how often the
/// entry was served, and `expires_at` (unix seconds) is the last second it may be served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub key: String,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub hits: u32,
}

/// One row of the semantic response cache: a stored response and the prompt embedding
/// that justified it. `embedding` is raw little-endian `f32`s, opaque to SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheEntry {
    /// SHA-256 of the canonical prompt: the exact-text dedupe key inside the scope.
    pub prompt_hash: String,
    pub embedding_model: String,
    pub provider: String,
    pub model: String,
    /// Owning team; `None` is the instance view, stored as the empty string so the
    /// unique index sees one key per scope. Scopes never overlap.
    pub team_id: Option<Uuid>,
    pub embedding: Vec<u8>,
    pub body: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// What one semantic lookup may see. Every dimension is an equality filter, so a team
/// never matches another team's row and a different embedding model never matches a
/// vector from another space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticCacheScope<'a> {
    pub embedding_model: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub team_id: Option<Uuid>,
}

/// One scan row: the stored vector stays raw so the caller compares in `f32`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticCacheCandidate {
    pub id: i64,
    pub prompt_hash: String,
    pub embedding: Vec<u8>,
    pub body: String,
    pub created_at: i64,
}

/// One request's stored bodies, written only while `capture_bodies` is on.
///
/// `request_body` and `response_body` are text as it crossed the wire, capped by the
/// proxy; the `*_bytes` fields are the sizes actually observed, so a truncated prefix
/// is never mistaken for the whole body. `request_headers` holds the client's headers
/// with credentials redacted — never an upstream header, which would carry the
/// gateway's own provider credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub request_id: Uuid,
    /// Unix seconds, mirrored from the usage row so one sweep prunes both.
    pub ts: i64,
    pub request_headers: Option<String>,
    pub request_body: String,
    /// `None` when the response was never captured (client gone, capture switched off
    /// before it answered, or a body the proxy could not tee).
    pub response_body: Option<String>,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub request_truncated: bool,
    pub response_truncated: bool,
}

/// One request's compression result, written only when the body actually changed.
///
/// `rtk_before`/`rtk_after` are the text bytes of the tool results the token saver saw
/// and produced — not the whole request — and both are `0` when it did not run or found
/// nothing to drop. `caveman` says whether the style instruction was appended.
/// Attribution follows the usage row: `team_id` is resolved from `key_id` at insert time,
/// so one team filter serves both readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionEvent {
    /// Unix seconds.
    pub ts: i64,
    pub request_id: Option<Uuid>,
    pub key_id: Option<Uuid>,
    pub rtk_before: u64,
    pub rtk_after: u64,
    pub caveman: bool,
}

/// Aggregate over `compression_events`: how many requests changed, and by how much.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompressionSummary {
    /// Rows that recorded any change (RTK or Caveman).
    pub requests: u64,
    /// Rows where the token saver removed something (`rtk_before > 0`).
    pub rtk_requests: u64,
    pub rtk_before: u64,
    pub rtk_after: u64,
    /// Rows where the Caveman instruction was injected.
    pub caveman_requests: u64,
}

/// One time bucket for one model: the traffic chart stacks these by model, so
/// every segment is an honest server-side count rather than a client estimate.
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
    /// Summed micro-USD for this bucket.
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

/// Per provider+model aggregate over `usage`.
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
    /// Summed micro-USD over the same rows.
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

/// Per connection+provider+model aggregate over `usage`.
///
/// `connection_id` is NULL for rows written before connections were recorded (or for
/// passthroughs with no account), which is why the split is one row per distinct value
/// rather than one row per model.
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
    /// Summed micro-USD over the same rows.
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

/// One pre-dispatch failure reason: how many requests failed before reaching any
/// provider, bucketed by the stable [`UsageRecord::unrouted_reason`] code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnroutedReason {
    pub reason: String,
    pub requests: u64,
    /// Unix seconds of the most recent row in this bucket; `None` when empty.
    pub last_ts: Option<i64>,
    /// A representative model the client asked for, when one was recorded.
    pub sample_model: Option<String>,
    /// A representative error sentence, when one was recorded.
    pub sample_error: Option<String>,
}

/// One time bucket of usage, for charts that must stay honest at high volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBucket {
    /// Bucket start, unix seconds, aligned to the requested bucket width.
    pub start: i64,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Summed micro-USD over the same rows.
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

/// Embedded database handle. Cheap to clone; all clones share one connection.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Sql>>,
    cipher: Arc<Cipher>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Opens (creating if needed) the database at `path` and runs migrations.
    ///
    /// The data dir is `path`'s parent; when `master_key` is `None` the AES key is read from
    /// (or created in) `<data_dir>/master.key`.
    pub fn open(path: &Path, master_key: Option<String>) -> Result<Self> {
        let data_dir = data_dir_for(path)?;
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| Error::Store(format!("create data dir {}: {e}", data_dir.display())))?;
        let cipher = match master_key {
            Some(k) => Cipher::from_hex(&k)?,
            None => Cipher::load_or_create_file(&data_dir)?,
        };
        Self::open_with(path, cipher)
    }

    /// In-memory database with an ephemeral random key. For tests and dry runs.
    pub fn open_in_memory() -> Result<Self> {
        let mut key = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut key);
        let cipher = Cipher::from_bytes(&key)?;
        let mut conn = Sql::open_in_memory().map_err(migrations::db_err)?;
        Self::configure(&conn)?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            cipher: Arc::new(cipher),
        })
    }

    fn open_with(path: &Path, cipher: Cipher) -> Result<Self> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Sql::open_with_flags(path, flags)
            .map_err(|e| Error::Store(format!("open database {}: {e}", path.display())))?;
        Self::configure(&conn)?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            cipher: Arc::new(cipher),
        })
    }

    /// WAL + foreign keys + 5 s busy timeout. WAL is a file property, so it persists.
    fn configure(conn: &Sql) -> Result<()> {
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(migrations::db_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;\
             PRAGMA synchronous = NORMAL;\
             PRAGMA foreign_keys = ON;",
        )
        .map_err(migrations::db_err)
    }

    /// Lock the connection. A panicking writer would poison the mutex; the underlying SQLite
    /// connection is still valid (rusqlite does not unwind mid-statement here), so recover.
    pub(crate) fn conn(&self) -> MutexGuard<'_, Sql> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ----- account quotas ----------------------------------------------------------

    /// Create or replace one account's quota.
    pub async fn set_account_quota(&self, quota: &AccountQuota) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO account_quotas \
                 (connection_id, window, max_requests, max_tokens, max_cost_micros, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(connection_id) DO UPDATE SET window = excluded.window, \
                 max_requests = excluded.max_requests, max_tokens = excluded.max_tokens, \
                 max_cost_micros = excluded.max_cost_micros, updated_at = excluded.updated_at",
                params![
                    quota.connection_id.to_string(),
                    quota.window.as_str(),
                    quota.max_requests.min(i64::MAX as u64) as i64,
                    quota.max_tokens.min(i64::MAX as u64) as i64,
                    quota.max_cost_micros.min(i64::MAX as u64) as i64,
                    now(),
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Drop one account's quota; idempotent, and the id is not validated (a row for a
    /// deleted connection may still exist and must be removable).
    pub async fn clear_account_quota(&self, id: Uuid) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM account_quotas WHERE connection_id = ?1",
                params![id.to_string()],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every configured quota row. A row whose connection was deleted is still returned
    /// here; callers join against `list_connections` and ignore the orphans.
    pub async fn account_quotas(&self) -> Result<Vec<AccountQuota>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT connection_id, window, max_requests, max_tokens, max_cost_micros \
                 FROM account_quotas ORDER BY connection_id",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(AccountQuota {
                    connection_id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
                    window: BudgetWindow::from_stored(&r.get::<_, String>(1)?),
                    max_requests: r.get::<_, i64>(2)?.max(0) as u64,
                    max_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                    max_cost_micros: r.get::<_, i64>(4)?.max(0) as u64,
                })
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Usage per connection since one window start, aggregated in a single query so a
    /// caller that measures many quotas over the same window pays once.
    pub async fn account_usage_by_connection(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, AccountUsage>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT connection_id, count(*), sum(input_tokens + output_tokens + \
                 cache_read_tokens + cache_write_tokens), sum(cost_micros) FROM usage \
                 WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since.unwrap_or(i64::MIN)], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                ))
            })
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (raw, requests, tokens, cost_micros) = row.map_err(migrations::db_err)?;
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
    }

    /// Every quota row with the spend of its own window. Aggregates are grouped by
    /// distinct window start (at most three), never one query per account.
    pub async fn account_quota_states(&self) -> Result<Vec<AccountQuotaState>> {
        let now = now();
        let quotas = self.account_quotas().await?;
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
                quota,
                usage,
                exhausted,
                resets_at,
            });
        }
        Ok(states)
    }

    /// Accounts over their quota right now, and the wait until the first one resets.
    /// Empty (and query-free) when no account has a quota row.
    pub async fn exhausted_accounts(&self) -> Result<ExhaustedAccounts> {
        let now = now();
        let mut out = ExhaustedAccounts::default();
        for state in self.account_quota_states().await? {
            if !state.exhausted {
                continue;
            }
            out.connections.insert(state.quota.connection_id);
            // An all-time quota never resets, so the wait is an operator-action hint.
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

    /// Create an account owned by `team_id` and attributed to `owner_user_id`.
    ///
    /// A named team must exist: an account pointing at a missing team would be visible to
    /// no team key and findable only by scanning the global list. `None` for `team_id`
    /// creates the shared/instance-wide account [`Self::create_connection`] always made.
    pub async fn create_connection_owned(
        &self,
        provider: &str,
        auth_type: &str,
        credentials: Credentials,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<Connection> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        let id = Uuid::new_v4();
        let blob = self.seal(&id, &credentials)?;
        let now = now();
        let email = credentials.account_label.clone();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO connections \
                 (id, provider, auth_type, name, email, priority, is_active, data, backoff_level, \
                  created_at, updated_at, team_id, owner_user_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, 1, ?6, 0, ?7, ?7, ?8, ?9)",
                params![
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
            )
            .map_err(migrations::db_err)?;
        }
        self.get_connection(id)
            .await?
            .ok_or_else(|| Error::Store("connection vanished after insert".to_string()))
    }

    /// Assign the owning team and dashboard attribution, or clear either with `None`.
    ///
    /// `team_id = None` makes the account shared/instance-wide again; it is the only way a
    /// team-owned account becomes visible to global keys other than the team that owned it.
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
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE connections SET team_id = ?2, owner_user_id = ?3, updated_at = ?4 \
                 WHERE id = ?1",
                params![
                    id.to_string(),
                    team_id.map(|t| t.to_string()),
                    owner_user_id.map(|u| u.to_string()),
                    now()
                ],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    pub async fn get_connection(&self, id: Uuid) -> Result<Option<Connection>> {
        let blob = {
            let conn = self.conn();
            conn.query_row(
                &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                params![id.to_string()],
                row_to_connection,
            )
            .optional()
            .map_err(migrations::db_err)?
        };
        blob.map(|raw| self.decode(raw)).transpose()
    }

    /// Every account, team-owned or shared: the admin/reporting view.
    ///
    /// Ordering is `provider, priority, created_at` (or `priority, created_at` when one
    /// provider is named), which is what the dashboard and probes read. Routing asks for
    /// the scope it is entitled to through [`Self::list_connections_scoped`].
    pub async fn list_connections(&self, provider: Option<&str>) -> Result<Vec<Connection>> {
        self.list_connections_scoped(ConnectionScope::Global, provider)
            .await
    }

    /// The accounts visible to `scope`, in the same order [`Self::list_connections`] uses.
    ///
    /// `Global` returns every row. `Team(id)` returns only rows whose `team_id` is exactly
    /// `id`: the shared rows (`team_id IS NULL`) are the instance's, not that team's, so a
    /// team key cannot be routed to an operator's account by accident. The filter is in
    /// SQL, so no caller can forget to apply it in memory.
    pub async fn list_connections_scoped(
        &self,
        scope: ConnectionScope,
        provider: Option<&str>,
    ) -> Result<Vec<Connection>> {
        let raws = {
            let conn = self.conn();
            let mut where_: Vec<String> = Vec::new();
            let mut args: Vec<SqlValue> = Vec::new();
            if let Some(provider) = provider {
                args.push(SqlValue::Text(provider.to_string()));
                where_.push(format!("provider = ?{}", args.len()));
            }
            if let ConnectionScope::Team(team) = scope {
                args.push(SqlValue::Text(team.to_string()));
                where_.push(format!("team_id = ?{}", args.len()));
            }
            let filter = if where_.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", where_.join(" AND "))
            };
            // The provider-scoped read is ordered by priority alone; the unfiltered one
            // groups by provider first. Keeping both orders stable is what lets the
            // planner's no-quota ordering stay a property, not a coincidence.
            let order = if provider.is_some() {
                " ORDER BY priority ASC, created_at ASC"
            } else {
                " ORDER BY provider ASC, priority ASC, created_at ASC"
            };
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {CONN_COLUMNS} FROM connections{filter}{order}"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params_from_iter(args.iter()), row_to_connection)
                .map_err(migrations::db_err)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(migrations::db_err)?);
            }
            out
        };
        raws.into_iter().map(|raw| self.decode(raw)).collect()
    }

    /// Read-merge-write of the credentials blob inside one SQL transaction.
    ///
    /// The transaction is `IMMEDIATE`, so the read lock is taken up front: two concurrent
    /// merges serialize instead of both reading the pre-merge row and losing one update.
    pub async fn merge_credentials(&self, id: Uuid, patch: Credentials) -> Result<Connection> {
        {
            let mut conn = self.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let raw = tx
                .query_row(
                    &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                    params![id.to_string()],
                    row_to_connection,
                )
                .optional()
                .map_err(migrations::db_err)?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;

            let mut merged = self.decode(raw)?.credentials;
            merge_into(&mut merged, patch);
            let blob = self.seal(&id, &merged)?;
            if let Some(label) = merged.account_label.clone() {
                tx.execute(
                    "UPDATE connections SET email = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id.to_string(), label, now()],
                )
                .map_err(migrations::db_err)?;
            }
            tx.execute(
                "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), blob, now()],
            )
            .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
        }
        self.get_connection(id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("connection {id}")))
    }

    /// Record a routing/upstream failure on a connection.
    pub async fn update_connection_status(
        &self,
        id: Uuid,
        backoff_level: u32,
        last_error: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let conn = self.conn();
        let now = now();
        let mut stmt = conn
            .prepare(
                "UPDATE connections SET backoff_level = ?2, last_error = ?3, last_error_code = ?4, \
                 last_error_at = ?5, updated_at = ?5 WHERE id = ?1",
            )
            .map_err(migrations::db_err)?;
        let n = stmt
            .execute(params![
                id.to_string(),
                backoff_level,
                last_error,
                code,
                now
            ])
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Retire a connection the provider permanently refused, with the class token and the
    /// error it answered with.
    ///
    /// `is_active = 0` is what removes the account from routing — the planner only ever
    /// considers active rows, for every model — and `refusal` records that a *provider*
    /// decided this, so the dashboard can tell it apart from an operator switching an
    /// account off. `backoff_level` is zeroed: a cooldown is meaningless on a row that no
    /// longer routes. The credentials stay sealed in place, because the appeal path or a
    /// replaced sign-in is an operator decision, taken by re-enabling the account.
    pub async fn terminate_connection(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let conn = self.conn();
        let now = now();
        let mut stmt = conn
            .prepare(
                "UPDATE connections SET is_active = 0, refusal = ?2, backoff_level = 0, \
                 last_error = ?3, last_error_code = ?4, last_error_at = ?5, updated_at = ?5 \
                 WHERE id = ?1",
            )
            .map_err(migrations::db_err)?;
        let n = stmt
            .execute(params![id.to_string(), refusal, reason, code, now])
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Record *why* a provider refused an account that stays in rotation.
    ///
    /// [`Self::terminate_connection`] is the write for a **permanent** refusal: it takes
    /// the row out of rotation and puts the class token in `refusal`. A **recoverable**
    /// refusal ([`rrouter_core::Refusal::Verification`]) is the opposite fact, which is why
    /// it needs its own write instead of a flag on that one: the account is healthy and
    /// fully quota'd, a human clears the provider's prompt, and the cooldown belongs to the
    /// breaker. So the routing state must not move — `is_active` stays 1 and `refusal`
    /// stays NULL — or the account would silently leave every model's candidate list for a
    /// condition that expires, and "the provider retired this" could no longer be told
    /// apart from "this is cooling down". `backoff_level` is likewise left alone: raising or
    /// zeroing it here would fight the breaker that owns the bench.
    ///
    /// What it does record is the reason, in the three columns the dashboard and the admin
    /// API already read: `last_error` carries the refusal token (so the class is machine-
    /// readable even though `refusal` is reserved for the permanent case) followed by the
    /// provider's own wording, `last_error_code` the class's provider status, and
    /// `last_error_at` when it was first seen. Without them a restart erases the only
    /// evidence of why the account stopped serving — the breaker is in memory — and the
    /// operator is left with a healthy-looking row or an unexplained cooldown.
    ///
    /// This runs on every refused request while the cooldown is active, so it is a no-op
    /// unless the stored reason or code actually differs: an unchanged refusal writes no
    /// page, does not grow the database, and does not move `last_error_at` (which therefore
    /// reads as "since when", not "how often").
    pub async fn record_connection_refusal_reason(
        &self,
        id: Uuid,
        refusal: &str,
        reason: Option<&str>,
        code: Option<u16>,
    ) -> Result<()> {
        let conn = self.conn();
        // The token leads, so one stable string says both what the class was and what the
        // provider said. A provider that gave no wording still leaves the token behind.
        let reason = match reason.map(str::trim).filter(|text| !text.is_empty()) {
            Some(text) => format!("{refusal}: {text}"),
            None => refusal.to_string(),
        };
        let now = now();
        // `IS NOT` is null-safe in SQLite, so an unchanged row — the common case while the
        // breaker holds the account down — matches nothing and costs a single index probe.
        let n = conn
            .execute(
                "UPDATE connections SET last_error = ?2, last_error_code = ?3, last_error_at = ?4, \
                 updated_at = ?4 WHERE id = ?1 \
                 AND (last_error IS NOT ?2 OR last_error_code IS NOT ?3)",
                params![id.to_string(), reason, code, now],
            )
            .map_err(migrations::db_err)?;
        if n > 0 {
            return Ok(());
        }
        // Nothing was written: either this exact reason is already stored, or the row is
        // gone. One primary-key read separates the two, so a vanished account still fails
        // the way every other connection write does.
        let exists = conn
            .query_row(
                "SELECT 1 FROM connections WHERE id = ?1",
                params![id.to_string()],
                |_| Ok(()),
            )
            .optional()
            .map_err(migrations::db_err)?
            .is_some();
        if !exists {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Lower `priority` values are tried first by the planner; equal values round-robin.
    pub async fn set_connection_priority(&self, id: Uuid, priority: i32) -> Result<()> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE connections SET priority = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), priority, now()],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Rename a connection, or clear the name with `None` or a blank string.
    ///
    /// The name is dashboard text: routing, selection and the credential blob never read
    /// it. The value is trimmed, blank stores `NULL` (the UI then falls back to the
    /// derived identifier), and an over-long value is refused rather than truncated so an
    /// operator never believes they saved a name the table is not showing.
    pub async fn set_connection_name(&self, id: Uuid, name: Option<&str>) -> Result<()> {
        let name = name.map(str::trim).filter(|value| !value.is_empty());
        if let Some(name) = name {
            if name.chars().count() > MAX_CONNECTION_NAME {
                return Err(Error::BadRequest(format!(
                    "a connection name is limited to {MAX_CONNECTION_NAME} characters"
                )));
            }
        }
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE connections SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), name, now()],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Turn free-mode membership (and its proactive per-minute cap) on or off.
    ///
    /// Both live in the encrypted credential blob, where [`Self::merge_credentials`] is a
    /// patch: a `bool` has no "absent" state and an `Option<u32>` cannot tell "no cap"
    /// from "leave the cap alone". Removal therefore has its own verb, so an account can
    /// leave free mode without its credentials being rewritten by a patch that cannot
    /// express it.
    pub async fn set_connection_free_mode(
        &self,
        id: Uuid,
        free_mode: bool,
        free_rpm: Option<u32>,
    ) -> Result<Connection> {
        {
            let mut conn = self.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let raw = tx
                .query_row(
                    &format!("SELECT {CONN_COLUMNS} FROM connections WHERE id = ?1"),
                    params![id.to_string()],
                    row_to_connection,
                )
                .optional()
                .map_err(migrations::db_err)?
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;
            let mut merged = self.decode(raw)?.credentials;
            merged.free_mode = free_mode;
            merged.free_rpm = free_rpm;
            let blob = self.seal(&id, &merged)?;
            tx.execute(
                "UPDATE connections SET data = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), blob, now()],
            )
            .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
        }
        self.get_connection(id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("connection {id}")))
    }

    /// Traffic share used by the weighted strategy. Clamped to the schema's
    /// `1..=1000`: zero would silently starve an account that is still meant to serve,
    /// and an unbounded value would make the weighted cycle unbounded too.
    pub async fn set_connection_weight(&self, id: Uuid, weight: u32) -> Result<()> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE connections SET weight = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), weight.clamp(MIN_WEIGHT, MAX_WEIGHT), now()],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Fold one successful attempt's latency into the connection's EWMA:
    /// `new = old * 0.8 + latency * 0.2`, evaluated in SQL so concurrent attempts
    /// cannot lose each other's update. Callers fire this and forget it.
    pub async fn record_connection_latency(&self, id: Uuid, latency_ms: u32) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO connection_stats (connection_id, ewma_latency_ms, updated_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(connection_id) DO UPDATE SET \
               ewma_latency_ms = connection_stats.ewma_latency_ms * 0.8 + \
                                 excluded.ewma_latency_ms * 0.2, \
               updated_at = excluded.updated_at",
            params![id.to_string(), f64::from(latency_ms), now()],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every measured connection latency, for `least_latency` ordering. A connection
    /// with no successful attempt yet is simply absent.
    pub async fn connection_latencies(&self) -> Result<std::collections::HashMap<Uuid, f64>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT connection_id, ewma_latency_ms FROM connection_stats")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (raw, ewma) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.insert(id, ewma);
            }
        }
        Ok(out)
    }

    /// Take a connection out of (or back into) routing without deleting its credentials.
    ///
    /// Re-enabling clears `refusal` as well as the cooldown: an operator who turns a
    /// terminated account back on has appealed the ban or replaced the sign-in, so the
    /// provider's verdict must not outlive that decision and lock the row out of routing
    /// again.
    pub async fn set_connection_active(&self, id: Uuid, active: bool) -> Result<()> {
        let conn = self.conn();
        let sql = if active {
            "UPDATE connections SET is_active = 1, refusal = NULL, updated_at = ?2 WHERE id = ?1"
        } else {
            "UPDATE connections SET is_active = 0, updated_at = ?2 WHERE id = ?1"
        };
        let n = conn
            .execute(sql, params![id.to_string(), now()])
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Err(Error::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    pub async fn delete_connection(&self, id: Uuid) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let n = tx
            .execute(
                "DELETE FROM connections WHERE id = ?1",
                params![id.to_string()],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Ok(false);
        }
        // Configuration and derived rows follow the connection. Historical `usage` and
        // `attempts` rows stay: the audit trail must outlive the account it describes.
        for table in [
            "quota_ping_samples",
            "quota_pings",
            "account_quotas",
            "connection_stats",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE connection_id = ?1"),
                params![id.to_string()],
            )
            .map_err(migrations::db_err)?;
        }
        tx.commit().map_err(migrations::db_err)?;
        Ok(true)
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

    // ----- gateway API keys --------------------------------------------------------

    /// The key columns every read selects, in [`row_to_api_key`]'s order.
    const KEY_COLUMNS: &'static str =
        "id, key_hash, name, is_active, created_at, rpm, tpm, budget_tokens, allowed_models, \
         expires_at, budget_micros, budget_window, guardrails, scope, team_id, owner_user_id, kind, \
         last_used_at, default_group";

    /// Generate `sk-rr-<32 hex>`, persist `SHA-256(plaintext)` only, return both.
    ///
    /// A new key is an inference key with no limits, no allowlist, no expiry and no team.
    pub async fn create_api_key(&self, name: Option<&str>) -> Result<(String, ApiKey)> {
        self.create_api_key_in_team(name, None).await
    }

    /// Same, assigned to `team_id` at insert time so a key is never briefly unattributed.
    pub async fn create_api_key_in_team(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
    ) -> Result<(String, ApiKey)> {
        self.create_api_key_for(name, team_id, None).await
    }

    /// Same, with an owning user for group access grants.
    pub async fn create_api_key_for(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
    ) -> Result<(String, ApiKey)> {
        self.create_api_key_with_group(name, team_id, owner_user_id, None)
            .await
    }

    /// Same, with an optional default free-form group slug.
    pub async fn create_api_key_with_group(
        &self,
        name: Option<&str>,
        team_id: Option<Uuid>,
        owner_user_id: Option<Uuid>,
        default_group: Option<&str>,
    ) -> Result<(String, ApiKey)> {
        // A key must never point at a team that does not exist: the row would be invisible
        // to every team report and impossible to release.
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
        let default_group = default_group
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let plaintext = generate_api_key();
        let key_hash = hash_api_key(&plaintext);
        let id = Uuid::new_v4();
        let created_at = now();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO api_keys \
             (id, key_hash, name, is_active, created_at, team_id, owner_user_id, default_group) \
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
            params![
                id.to_string(),
                key_hash,
                name,
                created_at,
                team_id.map(|t| t.to_string()),
                owner_user_id.map(|u| u.to_string()),
                default_group.as_deref(),
            ],
        )
        .map_err(migrations::db_err)?;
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
    }

    /// The gateway-managed key of `kind`, creating it on first use: `(plaintext, key,
    /// created)`.
    ///
    /// A system key keeps ONE plaintext for its whole life so the dashboard can show it
    /// again after a restart. The plaintext is sealed with the store's master-key cipher,
    /// bound to the row id, and unsealed only here — no list or row read ever selects it.
    /// Lookup and insert run under one connection lock and the partial unique index on
    /// `kind` backs that up, so two concurrent first uses cannot mint two keys. Deleting
    /// the row through [`Store::delete_api_key`] simply means the next call mints a new one.
    pub async fn ensure_system_api_key(
        &self,
        kind: KeyKind,
        name: &str,
    ) -> Result<(String, ApiKey, bool)> {
        if !kind.is_system() {
            return Err(Error::BadRequest(
                "only a system key kind can be ensured".into(),
            ));
        }
        let conn = self.conn();
        let existing: Option<(ApiKey, Option<Vec<u8>>)> = conn
            .query_row(
                &format!(
                    "SELECT {}, sealed_secret FROM api_keys WHERE kind = ?1",
                    Self::KEY_COLUMNS
                ),
                params![kind.as_str()],
                |r| Ok((row_to_api_key(r)?, r.get(19)?)),
            )
            .optional()
            .map_err(migrations::db_err)?;
        if let Some((key, sealed)) = existing {
            let sealed = sealed.ok_or_else(|| {
                Error::Store(format!("system key {} has no sealed secret", key.id))
            })?;
            let plain = self.cipher.open(key.id.as_bytes(), &sealed)?;
            let plaintext = String::from_utf8(plain)
                .map_err(|e| Error::Store(format!("system key {} secret: {e}", key.id)))?;
            // The hash is what `/v1` checks; a secret that no longer matches it would be
            // shown to the operator and then refused, so it is a storage failure here.
            if hash_api_key(&plaintext) != key.key_hash {
                return Err(Error::Store(format!(
                    "system key {} secret does not match its hash",
                    key.id
                )));
            }
            return Ok((plaintext, key, false));
        }
        let plaintext = generate_api_key();
        let key_hash = hash_api_key(&plaintext);
        let id = Uuid::new_v4();
        let sealed = self.cipher.seal(id.as_bytes(), plaintext.as_bytes())?;
        let created_at = now();
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, kind, sealed_secret) \
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
            params![
                id.to_string(),
                key_hash,
                name,
                created_at,
                kind.as_str(),
                sealed
            ],
        )
        .map_err(migrations::db_err)?;
        let key = conn
            .query_row(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                params![id.to_string()],
                row_to_api_key,
            )
            .map_err(migrations::db_err)?;
        Ok((plaintext, key, true))
    }

    /// `Some(key)` when `presented` matches a stored key, active or not.
    ///
    /// Activity and expiry are governance decisions, not lookup rules: the caller must
    /// see an inactive or expired key so it can answer `403` rather than `401`.
    pub async fn verify_api_key(&self, presented: &str) -> Result<Option<ApiKey>> {
        let presented = presented.trim();
        if presented.is_empty() {
            return Ok(None);
        }
        let hash = hash_api_key(presented);
        let conn = self.conn();
        conn.query_row(
            &format!(
                "SELECT {} FROM api_keys WHERE key_hash = ?1",
                Self::KEY_COLUMNS
            ),
            params![hash],
            row_to_api_key,
        )
        .optional()
        .map_err(migrations::db_err)
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM api_keys ORDER BY created_at ASC",
                Self::KEY_COLUMNS
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], row_to_api_key)
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Keys assigned to one team, oldest first. `team_id` is never `None` here: the
    /// instance-wide keys are the ones a team report must not include.
    pub async fn list_api_keys_in_team(&self, team_id: Uuid) -> Result<Vec<ApiKey>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM api_keys WHERE team_id = ?1 ORDER BY created_at ASC",
                Self::KEY_COLUMNS
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![team_id.to_string()], row_to_api_key)
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Stamp a key as used at `now`, at most once per 60 s.
    ///
    /// The throttle is in the WHERE clause, so concurrent requests cannot each write:
    /// SQLite serializes them and only the first sees a stamp older than 60 s. Returns
    /// whether a row was written, which is what the test asserts against; a request must
    /// never care.
    pub async fn touch_api_key_last_used(&self, id: Uuid, now: i64) -> Result<bool> {
        let n = self
            .conn()
            .execute(
                "UPDATE api_keys SET last_used_at = ?2 \
                 WHERE id = ?1 AND (last_used_at = 0 OR last_used_at <= ?2 - 60)",
                params![id.to_string(), now],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Assign a key to a team, or clear the assignment with `None`.
    ///
    /// Separate from [`ApiKeyPatch`] because tenancy is not part of the traffic policy: a
    /// patch that only moved a key between teams must not rewrite the limits, and a team
    /// must exist before a key can point at it.
    pub async fn set_api_key_team(&self, id: Uuid, team_id: Option<Uuid>) -> Result<bool> {
        if let Some(team) = team_id {
            if self.team(team).await?.is_none() {
                return Err(Error::NotFound(format!("team {team}")));
            }
        }
        let n = self
            .conn()
            .execute(
                "UPDATE api_keys SET team_id = ?2 WHERE id = ?1",
                params![id.to_string(), team_id.map(|t| t.to_string())],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// The team a key is assigned to, or `None` for instance-wide.
    ///
    /// Tenancy is read separately from [`ApiKey`] because it is not traffic policy: the
    /// governance struct stays the size the hot path wants, and a team report reads one
    /// indexed column instead of joining the whole key row.
    pub async fn key_team(&self, id: Uuid) -> Result<Option<Uuid>> {
        let raw: Option<Option<String>> = self
            .conn()
            .query_row(
                "SELECT team_id FROM api_keys WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(migrations::db_err)?;
        Ok(raw.flatten().and_then(|raw| Uuid::parse_str(&raw).ok()))
    }

    /// The team a key belongs to, as a row, in one query.
    ///
    /// This is the single call the admission path needs to enforce a team budget: the key
    /// row on the hot path stays its old size, and nothing is fetched when the key is
    /// instance-wide (the common case).
    pub async fn key_team_row(&self, key_id: Uuid) -> Result<Option<Team>> {
        self.conn()
            .query_row(
                "SELECT t.id, t.name, t.created_at, t.budget_tokens, t.budget_micros, \
                        t.budget_window \
                 FROM teams t JOIN api_keys k ON k.team_id = t.id WHERE k.id = ?1",
                params![key_id.to_string()],
                |r| {
                    Ok(Team {
                        id: uuid_col(r.get(0)?)?,
                        name: r.get(1)?,
                        created_at: r.get(2)?,
                        budget_tokens: r.get_u64(3)?,
                        budget_micros: r.get_u64(4)?,
                        budget_window: BudgetWindow::from_stored(&r.get::<_, String>(5)?),
                    })
                },
            )
            .optional()
            .map_err(migrations::db_err)
    }

    /// Every key's team in one query, keyed by key id; a key absent from the map is
    /// instance-wide. Used by the list endpoint so N keys cost one statement.
    pub async fn key_teams(&self) -> Result<std::collections::HashMap<Uuid, Option<Uuid>>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id, team_id FROM api_keys")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let team: Option<String> = r.get(1)?;
                Ok((id, team))
            })
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (id, team) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&id) {
                out.insert(id, team.and_then(|raw| Uuid::parse_str(&raw).ok()));
            }
        }
        Ok(out)
    }

    /// One key by id, or `None` when it does not exist.
    pub async fn get_api_key(&self, id: Uuid) -> Result<Option<ApiKey>> {
        let conn = self.conn();
        conn.query_row(
            &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
            params![id.to_string()],
            row_to_api_key,
        )
        .optional()
        .map_err(migrations::db_err)
    }

    /// Merge `patch` into the stored key and return the merged row, or `None` when the
    /// id does not exist. Read and write happen under the same connection lock, so two
    /// concurrent patches cannot interleave into a lost update.
    pub async fn update_api_key(&self, id: Uuid, patch: &ApiKeyPatch) -> Result<Option<ApiKey>> {
        let conn = self.conn();
        let mut key: ApiKey = match conn
            .query_row(
                &format!("SELECT {} FROM api_keys WHERE id = ?1", Self::KEY_COLUMNS),
                params![id.to_string()],
                row_to_api_key,
            )
            .optional()
            .map_err(migrations::db_err)?
        {
            Some(k) => k,
            None => return Ok(None),
        };
        // A policy that cannot be enforced as written is refused here rather than
        // stored: an operator must never believe traffic is filtered when it is not.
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
        // A system key is handed to the dashboard in plaintext; letting it administer the
        // gateway would turn the playground into an admin credential.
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
            params![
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
                key.name,
                key.owner_user_id.map(|user| user.to_string()),
                key.default_group,
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(Some(key))
    }

    pub async fn delete_api_key(&self, id: Uuid) -> Result<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM api_keys WHERE id = ?1",
                params![id.to_string()],
            )
            .map_err(migrations::db_err)?;
        if n > 0 {
            // The key id is never reused, so its mappings can only ever be dead weight.
            conn.execute(
                "DELETE FROM key_models WHERE key_id = ?1",
                params![id.to_string()],
            )
            .map_err(migrations::db_err)?;
        }
        Ok(n > 0)
    }

    // ----- per-key model mapping ---------------------------------------------------

    /// All mappings for one key, ordered by the client ref.
    pub async fn key_models(&self, key_id: Uuid) -> Result<Vec<KeyModel>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT from_ref, to_ref FROM key_models WHERE key_id = ?1 ORDER BY from_ref ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![key_id.to_string()], |r| {
                Ok(KeyModel {
                    from: r.get(0)?,
                    to: r.get(1)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// The target this key maps `from` to, if any. One indexed row, because it runs on
    /// the request path.
    pub async fn key_model_target(&self, key_id: Uuid, from: &str) -> Result<Option<String>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT to_ref FROM key_models WHERE key_id = ?1 AND from_ref = ?2",
            params![key_id.to_string(), from],
            |r| r.get(0),
        )
        .optional()
        .map_err(migrations::db_err)
    }

    /// Every key's mappings, grouped by key, for `GET /api/keys`.
    pub async fn key_models_all(&self) -> Result<std::collections::HashMap<Uuid, Vec<KeyModel>>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT key_id, from_ref, to_ref FROM key_models ORDER BY key_id ASC, from_ref ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    KeyModel {
                        from: r.get(1)?,
                        to: r.get(2)?,
                    },
                ))
            })
            .map_err(migrations::db_err)?;
        let mut out: std::collections::HashMap<Uuid, Vec<KeyModel>> =
            std::collections::HashMap::new();
        for row in rows {
            let (raw, model) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.entry(id).or_default().push(model);
            }
        }
        Ok(out)
    }

    /// Replace one key's whole mapping in a single transaction, so a reader never sees
    /// half of an update and a duplicate `from` cannot survive. `Ok(false)` when the key
    /// does not exist — the caller answers `404` without a second query.
    pub async fn replace_key_models(&self, key_id: Uuid, models: &[KeyModel]) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM api_keys WHERE id = ?1",
                params![key_id.to_string()],
                |_| Ok(true),
            )
            .optional()
            .map_err(migrations::db_err)?
            .unwrap_or(false);
        if !exists {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM key_models WHERE key_id = ?1",
            params![key_id.to_string()],
        )
        .map_err(migrations::db_err)?;
        {
            let mut stmt = tx
                .prepare("INSERT INTO key_models (key_id, from_ref, to_ref) VALUES (?1, ?2, ?3)")
                .map_err(migrations::db_err)?;
            for m in models {
                stmt.execute(params![key_id.to_string(), m.from, m.to])
                    .map_err(migrations::db_err)?;
            }
        }
        tx.commit().map_err(migrations::db_err)?;
        Ok(true)
    }

    /// Tokens this key spent since `since` (unix seconds; `None` = all time): input +
    /// output + cache reads + cache writes, summed in SQL so a budget check never has to
    /// read events into Rust. Pass [`window_start`] to measure one budget window.
    pub async fn api_key_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        let conn = self.conn();
        let total: i64 = conn
            .query_row(
                "SELECT COALESCE(sum(input_tokens + output_tokens + cache_read_tokens + \
                 cache_write_tokens), 0) FROM usage WHERE key_id = ?1 AND ts >= ?2",
                params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        Ok(total.max(0) as u64)
    }

    /// Token spend since `since` for every key in one statement, for `GET /api/keys`.
    pub async fn api_key_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT key_id, sum(input_tokens + output_tokens + cache_read_tokens + \
                 cache_write_tokens) FROM usage WHERE key_id IS NOT NULL AND ts >= ?1 \
                 GROUP BY key_id",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since.unwrap_or(i64::MIN)], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (raw, total) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.insert(id, total.max(0) as u64);
            }
        }
        Ok(out)
    }

    /// Money this key spent since `since` (unix seconds; `None` = all time): the summed
    /// `usage.cost_micros` of its rows.
    ///
    /// Rows priced at 0 (an unknown model) contribute nothing, which is the honest
    /// answer: the gateway must not invent a price for a model it has no rate for.
    pub async fn api_key_cost_spend(&self, id: Uuid, since: Option<i64>) -> Result<u64> {
        let conn = self.conn();
        let total: i64 = conn
            .query_row(
                "SELECT COALESCE(sum(cost_micros), 0) FROM usage \
                 WHERE key_id = ?1 AND ts >= ?2",
                params![id.to_string(), since.unwrap_or(i64::MIN)],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        Ok(total.max(0) as u64)
    }

    /// Money spent since `since` by every key in one statement, for `GET /api/keys`.
    pub async fn api_key_cost_spend_all(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT key_id, sum(cost_micros) FROM usage \
                 WHERE key_id IS NOT NULL AND ts >= ?1 GROUP BY key_id",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since.unwrap_or(i64::MIN)], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (raw, total) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.insert(id, total.max(0) as u64);
            }
        }
        Ok(out)
    }

    /// Every stored price for `model` under `providers` (the registry provider and the
    /// models.dev vendor it mirrors, so a product line without its own synced rows is
    /// still priced). One indexed read of `models`; used when a usage row is written.
    pub async fn model_costs(&self, model: &str, providers: &[&str]) -> Result<Vec<ModelCost>> {
        if providers.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = (2..providers.len() + 2)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT provider, cost, source FROM models \
             WHERE model = ?1 AND cost IS NOT NULL AND provider IN ({placeholders})"
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql).map_err(migrations::db_err)?;
        let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(providers.len() + 1);
        params.push(&model);
        for provider in providers {
            params.push(provider);
        }
        let rows = stmt
            .query_map(params.as_slice(), |r| {
                Ok(ModelCost {
                    provider: r.get(0)?,
                    cost: parse_cost_blob(r.get::<_, String>(1)?),
                    source: r.get(2)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Operator-created keys only: a system key is the gateway's own, not a key an
    /// operator configured.
    pub async fn count_api_keys(&self) -> Result<usize> {
        let conn = self.conn();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM api_keys WHERE kind = 'user'",
                [],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    // ----- model routing config ----------------------------------------------------

    /// Create or retarget an alias. The name is stored canonically, and a row written
    /// before [`crate::canonical_ref`] (`My Alias`) is renamed in place rather than
    /// shadowed by a second spelling of the same name.
    pub async fn upsert_alias(&self, alias: &str, target: &str) -> Result<()> {
        let Some(alias) = self.canonical_alias_name(alias).await? else {
            return Err(Error::BadRequest(format!(
                "alias name {alias:?} is empty once normalised"
            )));
        };
        let conn = self.conn();
        conn.execute(
            "INSERT INTO model_aliases (alias, target) VALUES (?1, ?2) \
             ON CONFLICT(alias) DO UPDATE SET target = excluded.target",
            params![alias, target],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Rename one alias row, keeping the spelling it answered to before in its legacy
    /// list so a client calling it that way still resolves, and refusing a rename that
    /// would sit on another live alias.
    fn rename_alias(&self, from: &str, to: &str) -> Result<()> {
        let conn = self.conn();
        let taken: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM model_aliases WHERE alias = ?1 AND alias != ?2)",
                params![to, from],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        if taken {
            return Err(Error::BadRequest(format!(
                "alias {to:?} already exists; delete it before re-posting {from:?}"
            )));
        }
        conn.execute(
            "UPDATE model_aliases              SET legacy_names = (SELECT json_insert(legacy_names, '$[#]', ?2) FROM model_aliases WHERE alias = ?1),                  alias = ?3              WHERE alias = ?1",
            params![from, from, to],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// The canonical name an alias called `alias` is stored under, or `None` when there
    /// is nothing left after normalisation.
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

    /// One alias target. Routing reads this before combos, so the lookup is canonical:
    /// the exact stored spelling wins and a row written before [`crate::canonical_ref`]
    /// (`My Alias`) still resolves from its canonical spelling.
    pub async fn alias_target(&self, alias: &str) -> Result<Option<String>> {
        let Some(stored) = self.alias_stored_name(alias).await? else {
            // A row the V49 backfill renamed is still reachable by every spelling it was
            // called before.
            let legacy = legacy_named(&self.conn(), "model_aliases", "alias", alias)?;
            return match legacy.first() {
                Some(name) => self
                    .conn()
                    .query_row(
                        "SELECT target FROM model_aliases WHERE alias = ?1",
                        params![name],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(migrations::db_err),
                None => Ok(None),
            };
        };
        self.conn()
            .query_row(
                "SELECT target FROM model_aliases WHERE alias = ?1",
                params![stored],
                |r| r.get(0),
            )
            .optional()
            .map_err(migrations::db_err)
    }

    /// The stored spelling of the alias whose canonical name is `alias`'s.
    async fn alias_stored_name(&self, alias: &str) -> Result<Option<String>> {
        let want = crate::canonical_ref(alias);
        if want.is_empty() {
            return Ok(None);
        }
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT alias FROM model_aliases ORDER BY alias ASC")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(migrations::db_err)?;
        let mut fallback = None;
        let mut exact = None;
        for row in rows {
            let stored = row.map_err(migrations::db_err)?;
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

    // ----- quota auto-ping ---------------------------------------------------------

    /// Every stored ping configuration, ordered by connection id.
    pub async fn quota_pings(&self) -> Result<Vec<QuotaPing>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings ORDER BY connection_id ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], row_to_quota_ping)
            .map_err(migrations::db_err)?;
        rows.map(|row| row.map_err(migrations::db_err)).collect()
    }

    pub async fn quota_ping(&self, connection_id: Uuid) -> Result<Option<QuotaPing>> {
        self.conn()
            .query_row(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings WHERE connection_id = ?1",
                params![connection_id.to_string()],
                row_to_quota_ping,
            )
            .optional()
            .map_err(migrations::db_err)
    }

    /// Insert or update the configuration half of a ping row. Last-ping fields are never
    /// overwritten by a settings save, so a concurrent scheduler result survives.
    pub async fn upsert_quota_ping(&self, ping: &QuotaPing) -> Result<QuotaPing> {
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
        self.conn()
            .execute(
                "INSERT INTO quota_pings \
                 (connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                  ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                  updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT(connection_id) DO UPDATE SET mode = excluded.mode, \
                 anchor = excluded.anchor, timezone = excluded.timezone, \
                 window_hours = excluded.window_hours, slots_per_day = excluded.slots_per_day, \
                 ping_model = excluded.ping_model, updated_at = excluded.updated_at",
                params![
                    ping.connection_id.to_string(),
                    ping.mode.as_str(),
                    anchor,
                    timezone,
                    ping.window_hours,
                    ping.slots_per_day as i64,
                    ping_model,
                    ping.last_ping_at,
                    ping.last_ping_reset_at,
                    ping.last_ping_slot,
                    ping.last_error,
                    stamp
                ],
            )
            .map_err(migrations::db_err)?;
        self.quota_ping(ping.connection_id)
            .await?
            .ok_or_else(|| Error::Store("quota ping vanished after upsert".into()))
    }

    /// Record one ping outcome. `last_error = None` clears it; absent timestamps keep the
    /// stored value so a schedule success does not erase a reset marker and vice versa.
    pub async fn record_quota_ping(
        &self,
        connection_id: Uuid,
        last_ping_at: Option<i64>,
        last_ping_reset_at: Option<i64>,
        last_ping_slot: Option<&str>,
        last_error: Option<&str>,
    ) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE quota_pings SET last_ping_at = COALESCE(?2, last_ping_at), \
                 last_ping_reset_at = COALESCE(?3, last_ping_reset_at), \
                 last_ping_slot = COALESCE(?4, last_ping_slot), last_error = ?5, \
                 updated_at = ?6 WHERE connection_id = ?1",
                params![
                    connection_id.to_string(),
                    last_ping_at,
                    last_ping_reset_at,
                    last_ping_slot,
                    last_error,
                    now()
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Forget the last reset/slot markers, used when a mode is switched off.
    pub async fn clear_quota_ping_schedule(&self, connection_id: Uuid) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE quota_pings SET last_ping_reset_at = NULL, last_ping_slot = NULL, \
                 last_error = NULL, updated_at = ?2 WHERE connection_id = ?1",
                params![connection_id.to_string(), now()],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    pub async fn insert_quota_ping_sample(
        &self,
        connection_id: Uuid,
        window_id: &str,
        used_percent: f64,
        resets_at: Option<i64>,
        sampled_at: i64,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO quota_ping_samples \
                 (connection_id, window_id, used_percent, resets_at, sampled_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    connection_id.to_string(),
                    window_id,
                    used_percent,
                    resets_at,
                    sampled_at
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// One sample per UTC day for one connection and window: the day's peak
    /// `used_percent`, oldest day first, restricted to samples at or after `since`.
    ///
    /// The dashboard draws a real curve from these points, so a day with no sample is
    /// absent rather than interpolated.
    pub async fn quota_ping_history(
        &self,
        connection_id: Uuid,
        window_id: &str,
        since: i64,
    ) -> Result<Vec<(i64, f64)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT (sampled_at / 86400) * 86400 AS day, max(used_percent) \
                 FROM quota_ping_samples \
                 WHERE connection_id = ?1 AND window_id = ?2 AND sampled_at >= ?3 \
                 GROUP BY day ORDER BY day ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![connection_id.to_string(), window_id, since], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    pub async fn prune_quota_ping_samples(&self, before: i64) -> Result<usize> {
        self.conn()
            .execute(
                "DELETE FROM quota_ping_samples WHERE sampled_at < ?1",
                params![before],
            )
            .map_err(migrations::db_err)
    }

    /// Requests per connection since `since` (unix seconds). This is real gateway
    /// traffic only: pings deliberately write no usage rows.
    pub async fn recent_request_counts(
        &self,
        since: i64,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT connection_id, count(*) FROM usage \
                 WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(migrations::db_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (raw, count) = row.map_err(migrations::db_err)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.insert(id, count.max(0) as u64);
            }
        }
        Ok(out)
    }

    pub async fn list_aliases(&self) -> Result<Vec<ModelAlias>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT alias, target FROM model_aliases ORDER BY alias ASC")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ModelAlias {
                    alias: r.get(0)?,
                    target: r.get(1)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            let alias = r.map_err(migrations::db_err)?;
            // Stored rows are canonicalised on read, so a row written before the
            // normaliser (`My Alias`) is also callable as `my-alias` — routing resolves
            // aliases exactly one hop, before combos.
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
    }

    /// Delete the alias `alias` names, in either its canonical or its stored spelling.
    pub async fn delete_alias(&self, alias: &str) -> Result<bool> {
        let Some(stored) = self.alias_stored_name(alias).await? else {
            // Deleting by a spelling a V49-renamed alias used to answer to still deletes it.
            let conn = self.conn();
            let legacy = legacy_named(&conn, "model_aliases", "alias", alias)?;
            let mut deleted = 0;
            for old in legacy {
                deleted += conn
                    .execute("DELETE FROM model_aliases WHERE alias = ?1", params![old])
                    .map_err(migrations::db_err)?;
            }
            return Ok(deleted > 0);
        };
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM model_aliases WHERE alias = ?1",
                params![stored],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    pub async fn set_disabled(&self, model: &str, disabled: bool) -> Result<()> {
        let conn = self.conn();
        if disabled {
            conn.execute(
                "INSERT INTO disabled_models (model) VALUES (?1) ON CONFLICT(model) DO NOTHING",
                params![model],
            )
            .map_err(migrations::db_err)?;
        } else {
            conn.execute(
                "DELETE FROM disabled_models WHERE model = ?1",
                params![model],
            )
            .map_err(migrations::db_err)?;
        }
        Ok(())
    }

    pub async fn disabled_models(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT model FROM disabled_models ORDER BY model ASC")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    // ----- free mode ---------------------------------------------------------------

    /// Insert or refresh one discovery row.
    ///
    /// Upsert rather than insert: a re-discovery of the same model replaces the price and
    /// timestamp in place, so `free_models` never grows a duplicate history and the reader
    /// always sees the last answer.
    pub async fn upsert_free_model(&self, row: &FreeModel) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
             discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
             price = excluded.price, source = excluded.source, \
             connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
            params![
                row.provider,
                row.model,
                i64::from(row.free),
                row.price,
                row.source,
                row.connection_id.map(|id| id.to_string()),
                row.discovered_at,
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every discovered row, ordered so the planner's expansion is deterministic.
    pub async fn list_free_models(&self) -> Result<Vec<FreeModel>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT provider, model, free, price, source, connection_id, discovered_at \
                 FROM free_models ORDER BY provider ASC, model ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(FreeModel {
                    provider: r.get(0)?,
                    model: r.get(1)?,
                    free: r.get::<_, i64>(2)? != 0,
                    price: r.get(3)?,
                    source: r.get(4)?,
                    connection_id: r
                        .get::<_, Option<String>>(5)?
                        .and_then(|raw| Uuid::parse_str(&raw).ok()),
                    discovered_at: r.get(6)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Drop discovery rows, for one provider or for every provider. Returns how many went.
    pub async fn delete_free_models(&self, provider: Option<&str>) -> Result<usize> {
        let conn = self.conn();
        let removed = match provider {
            Some(provider) => conn.execute(
                "DELETE FROM free_models WHERE provider = ?1",
                params![provider],
            ),
            None => conn.execute("DELETE FROM free_models", []),
        }
        .map_err(migrations::db_err)?;
        Ok(removed)
    }

    /// Replace one provider's public-catalog discovery rows with the freshly parsed set in a
    /// single `IMMEDIATE` transaction.
    ///
    /// Only rows that a previous public-catalog sync created (`source` is `public-catalog` or
    /// `public-catalog-unusable`) and that are NOT in `live_models` are deleted, then every
    /// new row is upserted. Document/account rows for the same provider are never touched,
    /// and a reader never observes a half-applied sweep. An empty `live_models` deletes no
    /// rows (the caller treats an empty parse as a fetch failure, not an empty catalog).
    pub async fn sync_public_catalog(
        &self,
        provider: &str,
        live_models: &[FreeModel],
    ) -> Result<()> {
        if live_models.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        // Delete stale public-catalog rows for this provider that are absent from the live
        // set. Binding one `?` per live model keeps the `NOT IN` list honest without string
        // interpolation; a provider catalog is small (tens of rows).
        let live_ids: Vec<&str> = live_models.iter().map(|r| r.model.as_str()).collect();
        let placeholders = std::iter::repeat_n("?", live_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<String> = std::iter::once(provider.to_string())
            .chain(live_ids.into_iter().map(str::to_string))
            .collect();
        tx.execute(
            &format!(
                "DELETE FROM free_models WHERE provider = ?1 \
                 AND source IN ('public-catalog', 'public-catalog-unusable') \
                 AND model NOT IN ({placeholders})"
            ),
            params_from_iter(params.iter()),
        )
        .map_err(migrations::db_err)?;
        // Upsert the freshly parsed rows.
        for row in live_models {
            tx.execute(
                "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
                 discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
                 price = excluded.price, source = excluded.source, \
                 connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
                params![
                    row.provider,
                    row.model,
                    i64::from(row.free),
                    row.price,
                    row.source,
                    row.connection_id.map(|id| id.to_string()),
                    row.discovered_at,
                ],
            )
            .map_err(migrations::db_err)?;
        }
        tx.commit().map_err(migrations::db_err)?;
        Ok(())
    }

    /// Store the imported free-mode document and its routing knobs.
    ///
    /// The document is kept verbatim (not normalised) so the next import can be compared
    /// with what the operator actually sent, and so a field this build does not read yet is
    /// not silently destroyed by a re-save.
    pub async fn save_free_mode_config(
        &self,
        document: &serde_json::Value,
        routing: &serde_json::Value,
    ) -> Result<FreeModeConfig> {
        let document = serde_json::to_string(document)?;
        let routing = serde_json::to_string(routing)?;
        let now = now();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, ?1, ?2, ?3) \
                 ON CONFLICT(id) DO UPDATE SET document = excluded.document, \
                 routing = excluded.routing, updated_at = excluded.updated_at",
                params![document, routing, now],
            )
            .map_err(migrations::db_err)?;
        }
        Ok(FreeModeConfig {
            document: serde_json::from_str(&document)?,
            routing: serde_json::from_str(&routing)?,
            updated_at: now,
        })
    }

    /// The stored free-mode document, or `None` when nothing was ever imported.
    pub async fn free_mode_config(&self) -> Result<Option<FreeModeConfig>> {
        let conn = self.conn();
        let row = conn
            .query_row(
                "SELECT document, routing, updated_at FROM free_mode WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(migrations::db_err)?;
        let Some((document, routing, updated_at)) = row else {
            return Ok(None);
        };
        Ok(Some(FreeModeConfig {
            document: serde_json::from_str(&document)?,
            routing: serde_json::from_str(&routing)?,
            updated_at,
        }))
    }

    /// Forget the document and every discovery row. Accounts themselves are left alone:
    /// disabling them is the operator's decision, and a teardown that deleted credentials
    /// could not be undone by a re-import.
    ///
    /// The `free_mode` row is reset rather than deleted, keeping the operator's routing and
    /// zeroing the rest. Deleting it would be indistinguishable from a fresh install — and
    /// on a fresh install the public catalogs are discovered on the next read, so a teardown
    /// followed by a state read would have its own cleared rows written straight back. The
    /// reset row is also what keeps "the operator tore this down" observable at all, since
    /// discovery rows in every table survive nothing but this statement.
    pub async fn clear_free_mode(&self) -> Result<()> {
        let mut routing = self
            .free_mode_config()
            .await?
            .map(|config| config.routing)
            .unwrap_or_else(zero_config_routing);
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

        let conn = self.conn();
        conn.execute("DELETE FROM free_models", [])
            .map_err(migrations::db_err)?;
        conn.execute(
            "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, 'null', ?1, ?2) \
             ON CONFLICT(id) DO UPDATE SET document = 'null', routing = excluded.routing, \
             updated_at = excluded.updated_at",
            params![routing.to_string(), now()],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Leave the torn-down state so the next read may discover the catalogs again.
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

    // ----- model registry ----------------------------------------------------------

    /// Insert or replace one registry row.
    ///
    /// Precedence is enforced in SQL: a `synced` refresh or an `upstream` fetch never
    /// overwrites a higher-precedence row for the same `(provider, model)`, and a
    /// `synced` row never overwrites an `upstream` one. `updated_at` is set here.
    pub async fn upsert_model(&self, row: &ModelRow) -> Result<()> {
        let caps = serde_json::to_string(&row.caps)?;
        let conn = self.conn();
        conn.execute(
            UPSERT_MODEL_SQL,
            params![
                row.provider,
                row.model,
                row.display,
                row.context,
                row.max_output,
                caps,
                row.cost.as_ref().map(|c| c.to_string()),
                row.source,
                now()
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Delete a `custom` row. Returns whether something was deleted; a row of another
    /// source is left alone, so the route can answer `404` for both absent and
    /// non-custom rows.
    pub async fn delete_model(&self, provider: &str, model: &str) -> Result<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM models WHERE provider = ?1 AND model = ?2 AND source = 'custom'",
                params![provider, model],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Every stored registry row, ordered by `provider`, then `model`.
    pub async fn list_models(&self) -> Result<Vec<ModelRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT provider, model, display, context, max_output, caps, cost, source, updated_at \
                 FROM models ORDER BY provider ASC, model ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ModelRow {
                    provider: r.get(0)?,
                    model: r.get(1)?,
                    display: r.get(2)?,
                    context: r.get(3)?,
                    max_output: r.get(4)?,
                    caps: parse_caps(r.get::<_, String>(5)?),
                    cost: r
                        .get::<_, Option<String>>(6)?
                        .and_then(|raw| serde_json::from_str(&raw).ok()),
                    source: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Drop every row of one `source`; returns how many were removed. Used by the
    /// models.dev refresh, which replaces its own rows wholesale.
    pub async fn clear_models_by_source(&self, source: &str) -> Result<usize> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM models WHERE source = ?1", params![source])
            .map_err(migrations::db_err)?;
        Ok(n)
    }

    // ----- provider shorthands -----------------------------------------------------

    /// Every provider profile, ordered by provider id.
    pub async fn list_provider_profiles(&self) -> Result<Vec<ProviderProfile>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT provider, code, display, dialect, base_url, created_at \
                 FROM provider_profiles ORDER BY provider ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ProviderProfile {
                    provider: r.get(0)?,
                    code: r.get(1)?,
                    display: r.get(2)?,
                    dialect: r.get(3)?,
                    base_url: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// One provider profile, if the provider has ever been seeded or created.
    pub async fn provider_profile(&self, provider: &str) -> Result<Option<ProviderProfile>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT provider, code, display, dialect, base_url, created_at \
             FROM provider_profiles WHERE provider = ?1",
            params![provider],
            |r| {
                Ok(ProviderProfile {
                    provider: r.get(0)?,
                    code: r.get(1)?,
                    display: r.get(2)?,
                    dialect: r.get(3)?,
                    base_url: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(migrations::db_err)
    }

    /// Change one provider's shorthand. Returns `false` when the provider has no row,
    /// which is the route's cue for `404`.
    ///
    /// The unique index is the real guard; the caller checks first so a collision is a
    /// readable `400` instead of a storage error.
    pub async fn set_provider_code(&self, provider: &str, code: &str) -> Result<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE provider_profiles SET code = ?1 WHERE provider = ?2",
                params![code, provider],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Whether `code` already belongs to another provider.
    pub async fn code_taken(&self, code: &str, except: Option<&str>) -> Result<bool> {
        let conn = self.conn();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM provider_profiles WHERE code = ?1 AND provider <> ?2",
                params![code, except.unwrap_or("")],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Insert an operator-defined provider, with its code and transport.
    pub async fn create_custom_provider(&self, profile: &ProviderProfile) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO provider_profiles (provider, code, display, dialect, base_url, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                profile.provider,
                profile.code,
                profile.display,
                profile.dialect,
                profile.base_url,
                profile.created_at
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Insert a compiled provider's seeded row, if it has none. Never overwrites an
    /// operator-chosen code.
    pub async fn seed_provider_profile(&self, provider: &str, code: &str) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT OR IGNORE INTO provider_profiles (provider, code, created_at) \
             VALUES (?1, ?2, ?3)",
            params![provider, code, now()],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Rewrite an operator-defined provider's transport and shorthand. Built-in rows are
    /// refused: their display, dialect and base URL come from the binary.
    pub async fn update_custom_provider(&self, profile: &ProviderProfile) -> Result<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE provider_profiles SET code = ?1, display = ?2, dialect = ?3, base_url = ?4 \
                 WHERE provider = ?5 AND display IS NOT NULL",
                params![
                    profile.code,
                    profile.display,
                    profile.dialect,
                    profile.base_url,
                    profile.provider
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Delete an operator-defined provider and every model row it owned. Refuses built-ins.
    /// The caller removes or refuses connections first; this never orphans one.
    pub async fn delete_custom_provider(&self, provider: &str) -> Result<bool> {
        let conn = self.conn();
        let n = conn
            .execute(
                "DELETE FROM provider_profiles WHERE provider = ?1 AND display IS NOT NULL",
                params![provider],
            )
            .map_err(migrations::db_err)?;
        if n == 0 {
            return Ok(false);
        }
        conn.execute("DELETE FROM models WHERE provider = ?1", params![provider])
            .map_err(migrations::db_err)?;
        Ok(true)
    }

    // ----- legacy custom endpoints -------------------------------------------------

    /// Legacy custom-endpoint accounts the pre-provider dashboard created.
    ///
    /// The detection rule is the dashboard's own (`isCustomConnection` in
    /// `ui/src/pages/providers/types.ts`): an api-key account on `openai`/`anthropic`
    /// carrying a `base_url_override`. Two guards keep it conservative:
    ///
    /// - the account is **named**: only the custom flow required a name, and that name
    ///   becomes the provider's display name; an unnamed account has no endpoint identity
    ///   to carry, so a bare proxy override on a real key is left alone;
    /// - the override is non-empty after trimming.
    ///
    /// Whether the override leaves the provider's own published host is the caller's
    /// call — only the gateway knows the compiled endpoint, and it skips an account that
    /// points at that same host (a redundant override, not a custom endpoint).
    pub async fn legacy_custom_endpoints(&self) -> Result<Vec<LegacyCustomEndpoint>> {
        let raws: Vec<(Uuid, String, String, Vec<u8>)> = {
            let conn = self.conn();
            let mut stmt = conn
                .prepare(
                    "SELECT id, provider, name, data FROM connections \
                     WHERE provider IN ('openai', 'anthropic') AND auth_type = 'api_key' \
                       AND name IS NOT NULL AND TRIM(name) <> '' \
                     ORDER BY created_at ASC, id ASC",
                )
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map([], |r| {
                    let raw: String = r.get(0)?;
                    Ok((raw, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(migrations::db_err)?;
            let mut out = Vec::new();
            for row in rows {
                let (raw, provider, name, blob) = row.map_err(migrations::db_err)?;
                let id = Uuid::parse_str(&raw)
                    .map_err(|e| Error::Store(format!("connection id {raw:?}: {e}")))?;
                out.push((id, provider, name, blob));
            }
            out
        };
        let mut out = Vec::new();
        for (id, provider, name, blob) in raws {
            let plain = self.cipher.open(id.as_bytes(), &blob)?;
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
    }

    /// Re-point one account, and the model rows attributed to it, onto `provider`.
    ///
    /// `models_follow` is the caller's judgement that the old provider namespace had no
    /// other account: only then can its `custom` and `upstream` rows be attributed to
    /// this endpoint. `synced`/`catalog` rows describe the compiled provider itself and
    /// stay. `free_models` rows carry a `connection_id`, so they always follow the
    /// account. Historical `usage` and `attempts` rows never move: they record what was
    /// called, not what should be called next.
    ///
    /// Returns whether the account existed.
    pub async fn repoint_custom_endpoint(
        &self,
        connection_id: Uuid,
        provider: &str,
        models_follow: bool,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let old: Option<String> = tx
            .query_row(
                "SELECT provider FROM connections WHERE id = ?1",
                params![connection_id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(migrations::db_err)?;
        let Some(old) = old else {
            return Ok(false);
        };
        tx.execute(
            "UPDATE connections SET provider = ?2, updated_at = ?3 WHERE id = ?1",
            params![connection_id.to_string(), provider, now()],
        )
        .map_err(migrations::db_err)?;
        tx.execute(
            "UPDATE free_models SET provider = ?2 WHERE connection_id = ?1",
            params![connection_id.to_string(), provider],
        )
        .map_err(migrations::db_err)?;
        if models_follow && old != provider {
            tx.execute(
                "UPDATE models SET provider = ?2 \
                 WHERE provider = ?1 AND source IN ('custom', 'upstream')",
                params![old, provider],
            )
            .map_err(migrations::db_err)?;
        }
        tx.commit().map_err(migrations::db_err)?;
        Ok(true)
    }

    // ----- one-time data migrations ------------------------------------------------

    /// Whether the one-time data migration `name` has completed on this database.
    pub async fn data_migration_applied(&self, name: &str) -> Result<bool> {
        let conn = self.conn();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM data_migrations WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// Record `name` as applied. Idempotent: a second call keeps the first timestamp.
    pub async fn mark_data_migration(&self, name: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO data_migrations (name, applied_at) VALUES (?1, ?2) \
                 ON CONFLICT(name) DO NOTHING",
                params![name, now()],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    // ----- combos ------------------------------------------------------------------

    /// Insert or replace the chain named `name` with the legacy fallback strategy.
    pub async fn upsert_combo(&self, name: &str, models: &[String]) -> Result<Combo> {
        self.upsert_combo_with(name, models, ComboStrategy::Fallback, None)
            .await
    }

    /// Insert or replace a combo and its strategy.
    ///
    /// Validation lives here so a direct database writer gets the same rules as the API:
    /// `smart` names one decision model, that model is not this combo and does not
    /// resolve to a combo (including through one alias hop), and the other strategies
    /// store no decision model. An update resets the round-robin cursor.
    pub async fn upsert_combo_with(
        &self,
        name: &str,
        models: &[String],
        strategy: ComboStrategy,
        router_model: Option<&str>,
    ) -> Result<Combo> {
        // The name is a ref clients call by, so it is stored in one spelling whatever an
        // operator typed: `Main  Combo` and `main-combo` are the same combo.
        let name = self.canonical_combo_name(name).await?;
        let name = name.as_str();
        let mut unique = Vec::with_capacity(models.len());
        for model in models {
            if !unique.contains(model) {
                unique.push(model.clone());
            }
        }
        let json = serde_json::to_string(&unique)?;
        let router_model = match strategy {
            ComboStrategy::Smart => {
                let raw = router_model
                    .ok_or_else(|| Error::BadRequest("smart combos require router_model".into()))?;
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

        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let existing: Option<(Uuid, i64)> = tx
            .query_row(
                "SELECT id, created_at FROM combos WHERE name = ?1",
                params![name],
                |r| Ok((uuid_col(r.get(0)?)?, r.get(1)?)),
            )
            .optional()
            .map_err(migrations::db_err)?;
        if let Some(router) = &router_model {
            if combo_reference(&tx, router, name)? {
                return Err(Error::BadRequest(
                    "router_model resolves to a combo; a smart combo cannot recurse".into(),
                ));
            }
        }
        let (id, created_at) = existing.unwrap_or_else(|| (Uuid::new_v4(), now()));
        tx.execute(
            "INSERT INTO combos (id, name, models, strategy, router_model, cursor, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6) \
             ON CONFLICT(name) DO UPDATE SET models = excluded.models, \
             strategy = excluded.strategy, router_model = excluded.router_model, cursor = 0",
            params![
                id.to_string(),
                name,
                json,
                strategy.as_str(),
                router_model,
                created_at
            ],
        )
        .map_err(migrations::db_err)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(Combo {
            id,
            name: name.to_string(),
            stored_name: name.to_string(),
            models: unique,
            strategy,
            router_model,
            cursor: 0,
            created_at,
        })
    }

    /// Durable round-robin start for one request.
    ///
    /// The cursor is read, the start is taken modulo the current model count, and the
    /// cursor advances in one immediate transaction, so two concurrent requests cannot
    /// observe the same position. `None` means no combo by that name.
    pub async fn next_combo_start(&self, name: &str) -> Result<Option<usize>> {
        let stored = match self.combo_stored_name(name).await? {
            Some(stored) => stored,
            None => return Ok(None),
        };
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let row: Option<(i64, String)> = tx
            .query_row(
                "SELECT cursor, models FROM combos WHERE name = ?1",
                params![stored],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(migrations::db_err)?;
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
            params![stored, ((start + 1) % count) as i64],
        )
        .map_err(migrations::db_err)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(Some(start))
    }

    /// The stored spelling of the combo whose canonical name is `name`'s.
    async fn combo_stored_name(&self, name: &str) -> Result<Option<String>> {
        Ok(self.get_combo(name).await?.map(|combo| combo.stored_name))
    }

    /// One combo by name. Lookup is canonical: an exact stored name wins, and a row
    /// written before [`crate::canonical_ref`] existed (`My Combo`) still resolves from
    /// its canonical spelling because every stored name is compared canonicalised.
    pub async fn get_combo(&self, name: &str) -> Result<Option<Combo>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id, name, models, strategy, router_model, cursor, created_at FROM combos ORDER BY name ASC")
            .map_err(migrations::db_err)?;
        let want = crate::canonical_ref(name);
        if want.is_empty() {
            return Ok(None);
        }
        let rows = stmt
            .query_map([], row_to_combo)
            .map_err(migrations::db_err)?;
        let mut exact = None;
        for row in rows {
            let row = row.map_err(migrations::db_err)?;
            if crate::canonical_ref(&row.name) != want {
                continue;
            }
            if row.name == name || row.name == want {
                exact = Some(row);
                break;
            }
            exact.get_or_insert(row);
        }
        if let Some(row) = exact {
            return decode_combo(row).map(Some);
        }
        // Nothing is called `name` any more: the V49 backfill renamed a row that used to
        // be, and this spelling is one of the names it answers to.
        let mut stmt = conn
            .prepare("SELECT id, name, models, strategy, router_model, cursor, created_at FROM combos ORDER BY name ASC")
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], row_to_combo)
            .map_err(migrations::db_err)?;
        let rows = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(migrations::db_err)?;
        let legacy = legacy_named(&conn, "combos", "name", name)?;
        match rows.into_iter().find(|row| legacy.contains(&row.name)) {
            Some(row) => decode_combo(row).map(Some),
            None => Ok(None),
        }
    }

    pub async fn list_combos(&self) -> Result<Vec<Combo>> {
        let rows = {
            let conn = self.conn();
            let mut stmt = conn
                .prepare("SELECT id, name, models, strategy, router_model, cursor, created_at FROM combos ORDER BY name ASC")
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map([], row_to_combo)
                .map_err(migrations::db_err)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(migrations::db_err)?);
            }
            out
        };
        rows.into_iter().map(decode_combo).collect()
    }

    /// Delete the combo `name` resolves to, in either its canonical or stored spelling.
    pub async fn delete_combo(&self, name: &str) -> Result<bool> {
        let Some(stored) = self.combo_stored_name(name).await? else {
            // Deleting by a spelling a V49-renamed combo used to answer to still deletes it.
            let conn = self.conn();
            let legacy = legacy_named(&conn, "combos", "name", name)?;
            let mut deleted = 0;
            for old in legacy {
                deleted += conn
                    .execute("DELETE FROM combos WHERE name = ?1", params![old])
                    .map_err(migrations::db_err)?;
            }
            return Ok(deleted > 0);
        };
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM combos WHERE name = ?1", params![stored])
            .map_err(migrations::db_err)?;
        Ok(n > 0)
    }

    /// The canonical spelling a combo called `name` is stored under.
    ///
    /// An existing row wins: re-posting a legacy row under its normalised name renames
    /// that row in place, so a lookup can never find two spellings of one combo. A fresh
    /// name is [`crate::canonical_ref`], and a name with nothing left after normalisation
    /// is refused instead of being stored unreachable.
    async fn canonical_combo_name(&self, name: &str) -> Result<String> {
        let canonical = crate::canonical_ref(name);
        if canonical.is_empty() {
            return Err(Error::BadRequest(format!(
                "combo name {name:?} is empty once normalised"
            )));
        }
        if let Some(stored) = self.combo_stored_name(name).await? {
            if stored != canonical {
                self.conn()
                    .execute(
                        "UPDATE combos SET name = ?2 WHERE name = ?1",
                        params![stored, canonical],
                    )
                    .map_err(migrations::db_err)?;
            }
            return Ok(canonical);
        }
        Ok(canonical)
    }

    // ----- prompt templates --------------------------------------------------------

    /// Create a template at version 1 and record that revision in its history.
    ///
    /// Name and body limits are enforced here rather than in the route: the store is the
    /// only writer, so an operator's script talking to the database directly gets the
    /// same rule as the admin API.
    pub async fn create_template(&self, name: &str, body: &str) -> Result<PromptTemplate> {
        validate_template(name, body)?;
        let id = Uuid::new_v4().to_string();
        let now = now();
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let taken: Option<String> = tx
            .query_row(
                "SELECT id FROM prompt_templates WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()
            .map_err(migrations::db_err)?;
        if taken.is_some() {
            return Err(Error::BadRequest(format!(
                "template name already exists: {name}"
            )));
        }
        tx.execute(
            "INSERT INTO prompt_templates (id, name, body, version, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 1, ?4, ?4)",
            params![id, name, body, now],
        )
        .map_err(migrations::db_err)?;
        insert_template_version(&tx, &id, 1, body, now)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(PromptTemplate {
            id,
            name: name.to_string(),
            body: body.to_string(),
            version: 1,
            created_at: now,
            updated_at: now,
        })
    }

    pub async fn get_template(&self, id: &str) -> Result<Option<PromptTemplate>> {
        let conn = self.conn();
        conn.query_row(
            &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
            params![id],
            row_to_template,
        )
        .optional()
        .map_err(migrations::db_err)
    }

    /// Lookup by the unique name. The gateway uses it to tell a duplicate name (409)
    /// from any other write failure.
    pub async fn get_template_by_name(&self, name: &str) -> Result<Option<PromptTemplate>> {
        let conn = self.conn();
        conn.query_row(
            &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE name = ?1"),
            params![name],
            row_to_template,
        )
        .optional()
        .map_err(migrations::db_err)
    }

    pub async fn list_templates(&self) -> Result<Vec<PromptTemplate>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {TEMPLATE_COLUMNS} FROM prompt_templates ORDER BY name ASC"
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], row_to_template)
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Rename and/or republish a template. A body change appends a revision and bumps
    /// [`PromptTemplate::version`]; a rename alone leaves the version and `updated_at`
    /// untouched, because neither describes the prompt text.
    pub async fn update_template(
        &self,
        id: &str,
        name: Option<&str>,
        body: &str,
    ) -> Result<PromptTemplate> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let existing: Option<PromptTemplate> = tx
            .query_row(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
                params![id],
                row_to_template,
            )
            .optional()
            .map_err(migrations::db_err)?;
        let Some(mut row) = existing else {
            return Err(Error::NotFound(format!("template {id}")));
        };
        let name = name.unwrap_or(&row.name);
        validate_template(name, body)?;
        if name != row.name {
            let conflict: Option<String> = tx
                .query_row(
                    "SELECT id FROM prompt_templates WHERE name = ?1 AND id <> ?2",
                    params![name, id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(migrations::db_err)?;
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
            insert_template_version(&tx, id, row.version, body, row.updated_at)?;
        }
        tx.execute(
            "UPDATE prompt_templates SET name = ?2, body = ?3, version = ?4, updated_at = ?5 \
             WHERE id = ?1",
            params![id, row.name, row.body, row.version, row.updated_at],
        )
        .map_err(migrations::db_err)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(row)
    }

    /// Delete a template and every revision it owns, atomically. `false` means no such id.
    pub async fn delete_template(&self, id: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        tx.execute(
            "DELETE FROM prompt_template_versions WHERE template_id = ?1",
            params![id],
        )
        .map_err(migrations::db_err)?;
        let deleted = tx
            .execute("DELETE FROM prompt_templates WHERE id = ?1", params![id])
            .map_err(migrations::db_err)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(deleted > 0)
    }

    /// Revision history, newest first. Empty when the id has no revisions.
    pub async fn template_versions(&self, id: &str) -> Result<Vec<PromptTemplateVersion>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT version, body, created_at FROM prompt_template_versions \
                 WHERE template_id = ?1 ORDER BY version DESC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![id], |r| {
                Ok(PromptTemplateVersion {
                    version: r.get(0)?,
                    body: r.get(1)?,
                    created_at: r.get(2)?,
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    // ----- response cache ----------------------------------------------------------

    /// Serve a cached response, or `None` when the key is absent or expired.
    ///
    /// An expired row is deleted here rather than by a sweeper: the only moment the
    /// gateway can know an entry is useless is the read that wanted it, and a delete
    /// costs one indexed statement on a path that already touched the row.
    pub async fn cache_get(&self, key: &str, now: i64) -> Result<Option<String>> {
        let conn = self.conn();
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT body, expires_at FROM response_cache WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(migrations::db_err)?;
        let Some((body, expires_at)) = row else {
            return Ok(None);
        };
        if expires_at <= now {
            conn.execute("DELETE FROM response_cache WHERE key = ?1", params![key])
                .map_err(migrations::db_err)?;
            return Ok(None);
        }
        conn.execute(
            "UPDATE response_cache SET hits = hits + 1 WHERE key = ?1",
            params![key],
        )
        .map_err(migrations::db_err)?;
        Ok(Some(body))
    }

    /// Store (or replace) a cached response and keep the table bounded.
    ///
    /// `created_at` is the insertion time and doubles as "now" for the expiry sweep.
    /// Eviction is by `created_at` ascending, so the entries an operator was least
    /// recently served lose to the ones just written. The insert and both sweeps run
    /// under the single connection mutex, so a reader in this process never observes
    /// the table above `max_entries`.
    pub async fn cache_put(
        &self,
        key: &str,
        body: &str,
        created_at: i64,
        expires_at: i64,
        max_entries: usize,
    ) -> Result<()> {
        let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
        let conn = self.conn();
        conn.execute(
            "INSERT INTO response_cache (key, body, created_at, expires_at, hits) \
             VALUES (?1, ?2, ?3, ?4, 0) \
             ON CONFLICT(key) DO UPDATE SET \
               body = excluded.body, created_at = excluded.created_at, \
               expires_at = excluded.expires_at, hits = 0",
            params![key, body, created_at, expires_at],
        )
        .map_err(migrations::db_err)?;
        conn.execute(
            "DELETE FROM response_cache WHERE expires_at <= ?1",
            params![created_at],
        )
        .map_err(migrations::db_err)?;
        conn.execute(
            "DELETE FROM response_cache WHERE rowid IN ( \
               SELECT rowid FROM response_cache ORDER BY created_at ASC, rowid ASC \
               LIMIT max(0, (SELECT count(*) FROM response_cache) - ?1))",
            params![max_entries],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every cached entry, oldest first. Ops/debugging view: the bodies are exactly the
    /// responses their clients already received.
    pub async fn cache_entries(&self) -> Result<Vec<CacheEntry>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT key, body, created_at, expires_at, hits FROM response_cache \
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(CacheEntry {
                    key: r.get(0)?,
                    body: r.get(1)?,
                    created_at: r.get(2)?,
                    expires_at: r.get(3)?,
                    hits: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(u32::MAX),
                })
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    // ----- semantic response cache -------------------------------------------------

    /// Store (or refresh) one semantic entry and keep the table bounded.
    ///
    /// The unique `(embedding_model, provider, model, team, prompt_hash)` index means the
    /// same canonical prompt is stored once per scope, and re-storing it resets its age
    /// and hit count. Expired rows and over-cap rows are deleted with the same insert,
    /// so a reader in this process never observes a table above `max_entries`.
    pub async fn semantic_cache_put(
        &self,
        entry: &SemanticCacheEntry,
        max_entries: usize,
    ) -> Result<()> {
        let max_entries = i64::try_from(max_entries.max(1)).unwrap_or(i64::MAX);
        let conn = self.conn();
        conn.execute(
            "INSERT INTO semantic_cache \
             (prompt_hash, embedding_model, provider, model, team_id, embedding, body, \
              created_at, expires_at, hits) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0) \
             ON CONFLICT(embedding_model, provider, model, team_id, prompt_hash) DO UPDATE SET \
               embedding = excluded.embedding, body = excluded.body, \
               created_at = excluded.created_at, expires_at = excluded.expires_at, hits = 0",
            params![
                entry.prompt_hash,
                entry.embedding_model,
                entry.provider,
                entry.model,
                entry
                    .team_id
                    .map(|team| team.to_string())
                    .unwrap_or_default(),
                entry.embedding,
                entry.body,
                entry.created_at,
                entry.expires_at,
            ],
        )
        .map_err(migrations::db_err)?;
        conn.execute(
            "DELETE FROM semantic_cache WHERE expires_at <= ?1",
            params![entry.created_at],
        )
        .map_err(migrations::db_err)?;
        conn.execute(
            "DELETE FROM semantic_cache WHERE id IN ( \
               SELECT id FROM semantic_cache ORDER BY created_at ASC, id ASC \
               LIMIT max(0, (SELECT count(*) FROM semantic_cache) - ?1))",
            params![max_entries],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Un-expired entries visible to `scope`, newest first, bounded by `limit`.
    ///
    /// The filters are the scope contract, in SQL: a different embedding model is a
    /// different vector space, and a team row is invisible to the instance view (and
    /// vice versa). Expiry is filtered here too, so an expired row can never win a scan.
    pub async fn semantic_cache_scan(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
        limit: usize,
    ) -> Result<Vec<SemanticCacheCandidate>> {
        let limit = i64::try_from(limit.clamp(1, 4096)).unwrap_or(1024);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, prompt_hash, embedding, body, created_at FROM semantic_cache \
                 WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                   AND team_id = ?4 AND expires_at > ?5 \
                 ORDER BY id DESC LIMIT ?6",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(
                params![
                    scope.embedding_model,
                    scope.provider,
                    scope.model,
                    scope
                        .team_id
                        .map(|team| team.to_string())
                        .unwrap_or_default(),
                    now,
                    limit
                ],
                |r| {
                    Ok(SemanticCacheCandidate {
                        id: r.get(0)?,
                        prompt_hash: r.get(1)?,
                        embedding: r.get(2)?,
                        body: r.get(3)?,
                        created_at: r.get(4)?,
                    })
                },
            )
            .map_err(migrations::db_err)?;
        rows.map(|row| row.map_err(migrations::db_err)).collect()
    }

    /// Count one semantic hit. A missing row (evicted between scan and update) is a
    /// no-op: the response was already served.
    pub async fn semantic_cache_hit(&self, id: i64) -> Result<()> {
        self.conn()
            .execute(
                "UPDATE semantic_cache SET hits = hits + 1 WHERE id = ?1",
                params![id],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every semantic row's scope and age, for tests and ops. Bodies and vectors stay
    /// out of the view: nothing needs to read an operator's prompts from a debug tool.
    pub async fn semantic_cache_entries(&self) -> Result<Vec<(i64, String, String, String, i64)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, embedding_model, provider, model, expires_at FROM semantic_cache \
                 ORDER BY id ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(migrations::db_err)?;
        rows.map(|row| row.map_err(migrations::db_err)).collect()
    }

    // ----- usage -------------------------------------------------------------------
    /// Append one usage row. Only counters and error text are stored, never payloads.
    pub async fn record_usage(&self, r: &UsageRecord) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO usage \
             (ts, request_id, provider, model, connection_id, endpoint, key_id, input_tokens, \
              output_tokens, cache_read_tokens, cache_write_tokens, latency_ms, ttft_ms, status, \
              streamed, error, cost_micros, upstream_ms, trace_id, team_id, requested_model, \
              finish_reason, reasoning_effort, reasoning_tokens, session_id, fallback_reason, \
              unrouted_reason, resolved_ref, route_trail) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
                     ?19, (SELECT team_id FROM api_keys WHERE id = ?7), ?20, ?21, ?22, ?23, ?24, ?25, ?26, \
                     ?27, ?28)",
            params![
                r.ts,
                r.request_id.map(|u| u.to_string()).unwrap_or_default(),
                r.provider,
                folded_model(Some(&r.model)).unwrap_or_default(),
                r.connection_id.map(|u| u.to_string()),
                r.endpoint,
                r.key_id.map(|u| u.to_string()),
                r.input_tokens,
                r.output_tokens,
                r.cache_read_tokens,
                r.cache_write_tokens,
                r.latency_ms,
                r.ttft_ms,
                r.status,
                r.streamed as i64,
                r.error,
                sql_u64(r.cost_micros),
                r.upstream_ms,
                r.trace_id,
                folded_model(r.requested_model.as_deref()),
                r.finish_reason,
                r.reasoning_effort,
                r.reasoning_tokens,
                r.session_id,
                r.fallback_reason,
                r.unrouted_reason,
                r.resolved_ref,
                r.route_trail,
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Append one attempt row. Failures are recorded here and nowhere else, so this is
    /// the only per-candidate history the gateway keeps.
    pub async fn record_attempt(&self, a: &AttemptRecord) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO attempts \
             (request_id, ts, attempt, provider, model, connection_id, status, error, latency_ms, \
              key_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                a.request_id.to_string(),
                a.ts,
                a.attempt,
                a.provider,
                a.model,
                a.connection_id.map(|u| u.to_string()),
                a.status,
                a.error,
                a.latency_ms,
                a.key_id.map(|u| u.to_string()),
            ],
        )
        .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Every attempt for one request, in dispatch order.
    pub async fn attempts_for(&self, request_id: Uuid) -> Result<Vec<AttemptRecord>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, ts, attempt, provider, model, connection_id, status, error, \
                        latency_ms, key_id \
                 FROM attempts WHERE request_id = ?1 ORDER BY attempt ASC, id ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![request_id.to_string()], |r| {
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
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// The usage row a request id belongs to, when the request finished successfully.
    pub async fn usage_by_request(&self, request_id: Uuid) -> Result<Option<UsageRecord>> {
        let conn = self.conn();
        conn.query_row(
            &format!("SELECT {USAGE_COLUMNS} FROM usage WHERE request_id = ?1 ORDER BY id DESC"),
            params![request_id.to_string()],
            row_to_usage,
        )
        .optional()
        .map_err(migrations::db_err)
    }

    // ----- request capture ----------------------------------------------------------
    /// Store the client-side half of one capture: redacted headers and the request body.
    ///
    /// Upsert on `request_id` so a retried write cannot duplicate a row; the response half
    /// arrives later under the same key. Bodies arrive already capped by the proxy.
    pub async fn record_capture_request(
        &self,
        request_id: Uuid,
        ts: i64,
        headers: Option<&str>,
        body: &str,
        bytes: u64,
        truncated: bool,
    ) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_headers, request_body, request_bytes, \
                  request_truncated, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   ts = excluded.ts, request_headers = excluded.request_headers, \
                   request_body = excluded.request_body, \
                   request_bytes = excluded.request_bytes, \
                   request_truncated = excluded.request_truncated, \
                   updated_at = excluded.updated_at",
                params![
                    request_id.to_string(),
                    ts,
                    headers,
                    body,
                    sql_u64(bytes),
                    truncated as i64
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Store the response body for a request whose capture row already exists.
    pub async fn record_capture_response(
        &self,
        request_id: Uuid,
        body: &str,
        bytes: u64,
        truncated: bool,
    ) -> Result<()> {
        let now = now();
        self.conn()
            .execute(
                "INSERT INTO request_captures \
                 (request_id, ts, response_body, response_bytes, response_truncated, \
                  created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   response_body = excluded.response_body, \
                   response_bytes = excluded.response_bytes, \
                   response_truncated = excluded.response_truncated, \
                   updated_at = excluded.updated_at",
                params![
                    request_id.to_string(),
                    now,
                    body,
                    sql_u64(bytes),
                    truncated as i64
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// The captured bodies for one request id, or `None` when capture was off.
    pub async fn capture_by_request(&self, request_id: Uuid) -> Result<Option<CaptureRecord>> {
        self.conn()
            .query_row(
                "SELECT request_id, ts, request_headers, request_body, response_body, \
                        request_bytes, response_bytes, request_truncated, response_truncated \
                 FROM request_captures WHERE request_id = ?1",
                params![request_id.to_string()],
                |r| {
                    Ok(CaptureRecord {
                        request_id: uuid_col(r.get(0)?)?,
                        ts: r.get(1)?,
                        request_headers: r.get(2)?,
                        request_body: r.get(3)?,
                        response_body: r.get(4)?,
                        request_bytes: r.get_u64(5)?,
                        response_bytes: r.get_u64(6)?,
                        request_truncated: r.get::<_, i64>(7)? != 0,
                        response_truncated: r.get::<_, i64>(8)? != 0,
                    })
                },
            )
            .optional()
            .map_err(migrations::db_err)
    }

    // ----- compression --------------------------------------------------------------
    /// Append one compression row. Callers only write when the body changed, so a row's
    /// presence is itself the signal that something was removed or injected.
    ///
    /// `team_id` is resolved from the key in the same statement, exactly like `usage`, so
    /// attribution never depends on the caller having looked the key up.
    pub async fn record_compression(&self, event: &CompressionEvent) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO compression_events \
                 (ts, request_id, key_id, team_id, rtk_before, rtk_after, caveman) \
                 VALUES (?1, ?2, ?3, (SELECT team_id FROM api_keys WHERE id = ?3), ?4, ?5, ?6)",
                params![
                    event.ts,
                    event.request_id.map(|id| id.to_string()),
                    event.key_id.map(|id| id.to_string()),
                    sql_u64(event.rtk_before),
                    sql_u64(event.rtk_after),
                    event.caveman as i64,
                ],
            )
            .map_err(migrations::db_err)?;
        Ok(())
    }

    /// Totals over `compression_events`, optionally restricted to rows at or after
    /// `since` (unix seconds) and to `teams`.
    ///
    /// `team_filter` works unchanged because this table carries the same `team_id`
    /// column as `usage`; `None` is every team and `Some(&[])` is none.
    pub async fn compression_summary(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<CompressionSummary> {
        let (team_sql, team_args) = team_filter(teams, 2);
        let mut args: Vec<SqlValue> = vec![since.into()];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT count(*), \
                        coalesce(sum(CASE WHEN rtk_before > 0 THEN 1 ELSE 0 END), 0), \
                        coalesce(sum(rtk_before), 0), coalesce(sum(rtk_after), 0), \
                        coalesce(sum(caveman), 0) \
                 FROM compression_events \
                 WHERE {} {team_sql}",
                since_filter(1)
            ))
            .map_err(migrations::db_err)?;
        stmt.query_row(params_from_iter(args), |r| {
            Ok(CompressionSummary {
                requests: r.get_u64(0)?,
                rtk_requests: r.get_u64(1)?,
                rtk_before: r.get_u64(2)?,
                rtk_after: r.get_u64(3)?,
                caveman_requests: r.get_u64(4)?,
            })
        })
        .map_err(migrations::db_err)
    }

    /// Most recent records first, ordered `(ts, id)` descending. Every filter in `query`
    /// is applied in one SQL statement, so a filtered walk over history pages correctly.
    ///
    /// `before_ts` is an exclusive cursor. With `before_id` as well, the cursor is the
    /// pair: rows strictly after `(before_ts, before_id)` in that order are excluded, so
    /// rows sharing a timestamp across a page boundary are neither dropped nor repeated.
    /// Without `before_id`, only `ts < before_ts` is kept. `since` filters `ts >= since`.
    pub async fn recent_usage(&self, query: &UsageQuery) -> Result<Vec<UsageRecord>> {
        let limit = i64::try_from(query.limit).unwrap_or(i64::MAX);
        let key_id = query.key_id.map(|k| k.to_string());
        let status = query.status.map(StatusFilter::as_sql);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {USAGE_COLUMNS} FROM usage \
                 WHERE {} \
                 AND (?3 IS NULL OR ts < ?3 OR (?4 IS NOT NULL AND ts = ?3 AND id < ?4)) \
                 AND (?5 IS NULL OR provider = ?5) \
                 AND (?6 IS NULL OR model = ?6 OR (?7 IS NOT NULL AND model = ?7)) \
                 AND (?8 IS NULL OR key_id = ?8) \
                 AND (?9 IS NULL \
                      OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                      OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                 ORDER BY ts DESC, id DESC LIMIT ?1",
                since_filter(2)
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(
                params![
                    limit,
                    query.since,
                    query.before_ts,
                    query.before_id,
                    query.provider.as_deref(),
                    query.model.as_deref(),
                    query.bare_model.as_deref(),
                    key_id.as_deref(),
                    status,
                ],
                row_to_usage,
            )
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Totals per provider+model, optionally restricted to rows at or after `since`.
    /// A request is an error when `status >= 400` or the row carries an error message.
    pub async fn usage_summary(&self, since: Option<i64>) -> Result<Vec<UsageSummary>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT provider, model, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE {} \
                 GROUP BY provider, model ORDER BY provider ASC, model ASC",
                since_filter(1)
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since], |r| {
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
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }
}

impl Store {
    /// Aggregate usage into fixed-width buckets starting at `since`.
    ///
    /// Counters are grouped in SQL so a dashboard never has to fetch every event to
    /// draw a chart; `recent_usage` is capped at 1000 rows and cannot answer a week.
    pub async fn usage_series(&self, since: i64, bucket_secs: i64) -> Result<Vec<UsageBucket>> {
        let bucket_secs = bucket_secs.max(60);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT (ts / ?2) * ?2 AS bucket, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE ts >= ?1 GROUP BY bucket ORDER BY bucket ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since, bucket_secs], |r| {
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
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    /// Per-model buckets, for a traffic chart that stacks one segment per model.
    ///
    /// The chart needs at most a few thousand rows (30 days × models in use), which is
    /// why this groups in SQL instead of shipping every event to the browser.
    pub async fn usage_series_by_model(
        &self,
        since: i64,
        bucket_secs: i64,
    ) -> Result<Vec<UsageModelBucket>> {
        let bucket_secs = bucket_secs.max(60);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT (ts / ?2) * ?2 AS bucket, provider, model, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE ts >= ?1 \
                 GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC",
            )
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params![since, bucket_secs], |r| {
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
            })
            .map_err(migrations::db_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(migrations::db_err)?);
        }
        Ok(out)
    }

    // ----- team reporting -----------------------------------------------------------

    /// The request log restricted to `teams`.
    ///
    /// `None` is instance-wide (an admin), `Some(&[])` is deliberately empty (a signed-in
    /// account with no team must not fall back to "everything"), and a non-empty slice
    /// restricts to those teams. `usage.team_id` is attributed from the key at write time,
    /// so anonymous traffic and keys without a team stay out of every team view.
    pub async fn recent_usage_in_teams(
        &self,
        query: &UsageQuery,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageRecord>> {
        let (team_sql, team_args) = team_filter(teams, 10);
        let key_id = query.key_id.map(|k| k.to_string());
        let status = query
            .status
            .map(|status| SqlValue::Text(StatusFilter::as_sql(status).to_string()))
            .unwrap_or(SqlValue::Null);
        let mut args: Vec<SqlValue> = vec![
            i64::try_from(query.limit).unwrap_or(i64::MAX).into(),
            query.since.into(),
            query.before_ts.into(),
            query.before_id.into(),
            query.provider.clone().into(),
            query.model.clone().into(),
            query.bare_model.clone().into(),
            key_id.into(),
            status,
        ];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {USAGE_COLUMNS} FROM usage \
                 WHERE {} \
                 AND (?3 IS NULL OR ts < ?3 OR (?4 IS NOT NULL AND ts = ?3 AND id < ?4)) \
                 AND (?5 IS NULL OR provider = ?5) \
                 AND (?6 IS NULL OR model = ?6 OR (?7 IS NOT NULL AND model = ?7)) \
                 AND (?8 IS NULL OR key_id = ?8) \
                 AND (?9 IS NULL \
                      OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                      OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                 {team_sql} \
                 ORDER BY ts DESC, id DESC LIMIT ?1",
                since_filter(2)
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), row_to_usage)
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Per provider+model totals restricted to `teams`; see [`Store::recent_usage_in_teams`].
    pub async fn usage_summary_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummary>> {
        let (team_sql, team_args) = team_filter(teams, 2);
        let mut args: Vec<SqlValue> = vec![since.into()];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT provider, model, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE {} {team_sql} \
                 GROUP BY provider, model ORDER BY provider ASC, model ASC",
                since_filter(1)
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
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
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Per-reason totals of requests that failed before any provider was dispatched
    /// (`provider` empty), restricted to `teams`. The dashboard buckets the otherwise
    /// undifferentiated "unrouted" pile by the stable [`UsageRecord::unrouted_reason`].
    ///
    /// `sample_model` and `sample_error` are a representative row's values from the group
    /// (SQLite returns an arbitrary member); they are hints for the dashboard, not a
    /// guarantee of the most recent failure. `last_ts` is exact.
    pub async fn unrouted_reasons_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UnroutedReason>> {
        let (team_sql, team_args) = team_filter(teams, 2);
        let mut args: Vec<SqlValue> = vec![since.into()];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT coalesce(unrouted_reason, 'other'), count(*), max(ts), \
                        requested_model, error \
                 FROM usage WHERE provider = '' AND {}{team_sql} \
                 GROUP BY coalesce(unrouted_reason, 'other') \
                 ORDER BY count(*) DESC",
                since_filter(1),
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
                Ok(UnroutedReason {
                    reason: r.get(0)?,
                    requests: r.get_u64(1)?,
                    last_ts: r.get(2)?,
                    sample_model: r.get(3)?,
                    sample_error: r.get(4)?,
                })
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Per connection+provider+model totals restricted to `teams`.
    ///
    /// Same counters and team scoping as [`Store::usage_summary_in_teams`]; the extra
    /// `connection_id` dimension is what separates two accounts serving the same model.
    /// `connection_id` sorts NULL first and the text order is the UUID's, so the row
    /// order is stable without a second sort key.
    pub async fn usage_summary_by_connection(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummaryByConnection>> {
        let (team_sql, team_args) = team_filter(teams, 2);
        let mut args: Vec<SqlValue> = vec![since.into()];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT connection_id, provider, model, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE {} {team_sql} \
                 GROUP BY connection_id, provider, model \
                 ORDER BY provider ASC, model ASC, connection_id ASC",
                since_filter(1)
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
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
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Time buckets restricted to `teams`; see [`Store::recent_usage_in_teams`].
    ///
    /// `connection_id` narrows the series to one account when the dashboard asks for
    /// an operator's spend; `None` keeps every connection, including unattributed rows.
    pub async fn usage_series_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageBucket>> {
        let bucket_secs = bucket_secs.max(60);
        let (team_sql, team_args) = team_filter(teams, 4);
        let mut args: Vec<SqlValue> = vec![
            bucket_secs.into(),
            since.into(),
            connection_id.map(|id| id.to_string()).into(),
        ];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT (ts / ?1) * ?1 AS bucket, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE ts >= ?2 AND (?3 IS NULL OR connection_id = ?3) {team_sql} \
                 GROUP BY bucket ORDER BY bucket ASC"
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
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
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    /// Per-model buckets restricted to `teams`; see [`Store::recent_usage_in_teams`].
    /// `connection_id` filters to one account, matching [`Store::usage_series_in_teams`].
    pub async fn usage_series_by_model_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageModelBucket>> {
        let bucket_secs = bucket_secs.max(60);
        let (team_sql, team_args) = team_filter(teams, 4);
        let mut args: Vec<SqlValue> = vec![
            bucket_secs.into(),
            since.into(),
            connection_id.map(|id| id.to_string()).into(),
        ];
        args.extend(team_args);
        let conn = self.conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT (ts / ?1) * ?1 AS bucket, provider, model, count(*), \
                        sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), \
                        sum(input_tokens), sum(output_tokens), \
                        sum(cache_read_tokens), sum(cache_write_tokens), \
                        sum(cost_micros), avg(latency_ms) \
                 FROM usage WHERE ts >= ?2 AND (?3 IS NULL OR connection_id = ?3) {team_sql} \
                 GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC"
            ))
            .map_err(migrations::db_err)?;
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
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
            })
            .map_err(migrations::db_err)?;
        rows.map(|r| r.map_err(migrations::db_err)).collect()
    }

    // ----- maintenance --------------------------------------------------------------

    /// Delete one request-log row and everything hanging off it.
    ///
    /// One immediate transaction removes the usage row, its attempt trail and its captured
    /// bodies, so a deleted request cannot still be inspected through the detail view. The
    /// request id is read before the delete because attempts and captures are keyed by it;
    /// a pre-v8 row with no id has neither and still deletes. Returns `false` when the id
    /// names no row, which is the handler's 404.
    pub async fn delete_usage(&self, id: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let request_id: Option<String> = tx
            .query_row(
                "SELECT request_id FROM usage WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(migrations::db_err)?;
        let Some(request_id) = request_id else {
            return Ok(false);
        };
        tx.execute("DELETE FROM usage WHERE id = ?1", params![id])
            .map_err(migrations::db_err)?;
        if !request_id.is_empty() {
            tx.execute(
                "DELETE FROM attempts WHERE request_id = ?1",
                params![request_id],
            )
            .map_err(migrations::db_err)?;
            tx.execute(
                "DELETE FROM request_captures WHERE request_id = ?1",
                params![request_id],
            )
            .map_err(migrations::db_err)?;
        }
        tx.commit().map_err(migrations::db_err)?;
        Ok(true)
    }

    /// Delete `usage` rows older than `cutoff` (unix seconds).
    ///
    /// `usage` is the accounting ledger: budgets, quotas and the activity page read it, so
    /// its retention is the operator's call and nothing else is pruned with it. Attempt
    /// trails, captured bodies and the audit trail have their own switches and cutoffs —
    /// one store going quiet must not decide the life of another.
    /// Rows exactly at `cutoff` survive — retention is "keep this many days", inclusive
    /// at the boundary.
    pub async fn prune_usage(&self, cutoff: i64) -> Result<usize> {
        self.conn()
            .execute("DELETE FROM usage WHERE ts < ?1", params![cutoff])
            .map_err(migrations::db_err)
    }

    /// Delete per-attempt traces older than `cutoff`, independently of their usage row.
    pub async fn prune_attempts(&self, cutoff: i64) -> Result<usize> {
        self.conn()
            .execute("DELETE FROM attempts WHERE ts < ?1", params![cutoff])
            .map_err(migrations::db_err)
    }

    /// Delete captured request/response bodies older than `cutoff`.
    pub async fn prune_captures(&self, cutoff: i64) -> Result<usize> {
        self.conn()
            .execute(
                "DELETE FROM request_captures WHERE ts < ?1",
                params![cutoff],
            )
            .map_err(migrations::db_err)
    }

    /// Delete compression counters older than `cutoff`.
    ///
    /// Compression rows have no retention switch of their own: they are the same
    /// request-shaped counters as `usage` and are meaningless once their request is gone,
    /// so the sweep passes the usage cutoff. The caller wires it into the retention pass
    /// next to [`Store::prune_usage`].
    pub async fn prune_compression(&self, cutoff: i64) -> Result<usize> {
        self.conn()
            .execute(
                "DELETE FROM compression_events WHERE ts < ?1",
                params![cutoff],
            )
            .map_err(migrations::db_err)
    }

    /// Delete every response-cache row that can no longer be served at `now`.
    ///
    /// Independent of usage retention: a cache entry's life is its own TTL, so expired
    /// rows go even when the operator keeps history forever. The expiry index makes
    /// this one range delete. The semantic cache follows the same rule in the same
    /// transaction — one sweep, two tables, so an operator sees one retention policy.
    pub async fn prune_expired_cache(&self, now: i64) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(migrations::db_err)?;
        let deleted = tx
            .execute(
                "DELETE FROM response_cache WHERE expires_at < ?1",
                params![now],
            )
            .map_err(migrations::db_err)?;
        tx.execute(
            "DELETE FROM semantic_cache WHERE expires_at < ?1",
            params![now],
        )
        .map_err(migrations::db_err)?;
        tx.commit().map_err(migrations::db_err)?;
        Ok(deleted)
    }

    /// Let SQLite refresh its query-planner statistics.
    ///
    /// `PRAGMA optimize` is cheap when it has nothing to do — it checks whether the
    /// schema or workload changed since the last run — and is the documented way to
    /// keep plans sane after the large deletes a retention sweep performs.
    /// Consistent online backup to a new file (`VACUUM INTO`). The target must not
    /// exist, so a mistaken path cannot overwrite another database.
    pub async fn backup_to(&self, path: &std::path::Path) -> Result<()> {
        if path.exists() {
            return Err(Error::BadRequest(format!(
                "{} already exists; choose a new path",
                path.display()
            )));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        self.conn()
            .execute("VACUUM INTO ?1", params![path.to_string_lossy()])
            .map_err(migrations::db_err)?;
        Ok(())
    }

    pub async fn optimize(&self) -> Result<()> {
        let conn = self.conn();
        conn.execute_batch("PRAGMA optimize")
            .map_err(migrations::db_err)
    }
}

impl CredentialStore for Store {
    fn load<'a>(
        &'a self,
        id: Uuid,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move {
            self.get_connection(id)
                .await?
                .map(|c| c.credentials)
                .ok_or_else(|| Error::NotFound(format!("connection {id}")))
        })
    }

    fn merge<'a>(
        &'a self,
        id: Uuid,
        patch: Credentials,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + 'a>> {
        Box::pin(async move { Ok(self.merge_credentials(id, patch).await?.credentials) })
    }
}

// ----- helpers ---------------------------------------------------------------------

const CONN_COLUMNS: &str = "id, provider, auth_type, name, email, priority, is_active, data, \
                            backoff_level, last_error, last_error_code, last_error_at, \
                            created_at, updated_at, weight, team_id, owner_user_id, refusal";

/// Columns of a [`PromptTemplate`], in the order [`row_to_template`] reads them. Shared
/// by every reader so a new column cannot desynchronize one query from the rest.
const TEMPLATE_COLUMNS: &str = "id, name, body, version, created_at, updated_at";

/// Operator-facing limits. A template is a prompt, not a document store: 100 characters
/// of name is a label, and 100k characters of body covers every published system prompt
/// while keeping one admin response small enough to inline.
const TEMPLATE_NAME_MAX: usize = 100;
const TEMPLATE_BODY_MAX: usize = 100_000;

/// Reject a template the API would accept but the product cannot render. Counted in
/// characters, not bytes, so a non-ASCII prompt is not penalised.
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

fn row_to_template(r: &Row<'_>) -> rusqlite::Result<PromptTemplate> {
    Ok(PromptTemplate {
        id: r.get(0)?,
        name: r.get(1)?,
        body: r.get(2)?,
        version: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

/// Append one revision. Callers own the transaction, so the history row and the live row
/// commit together.
fn insert_template_version(
    tx: &rusqlite::Transaction<'_>,
    template_id: &str,
    version: i64,
    body: &str,
    created_at: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO prompt_template_versions (template_id, version, body, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![template_id, version, body, created_at],
    )
    .map_err(migrations::db_err)?;
    Ok(())
}

/// Weighted-strategy bounds. The column is clamped on read and write so a hand-edited
/// database cannot produce a zero-traffic account or an unbounded weighted cycle.
const MIN_WEIGHT: u32 = 1;
const MAX_WEIGHT: u32 = 1000;

/// Row with the credential blob still sealed.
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

/// `ts >= since` range predicate for a query whose `since` parameter is optional.
///
/// The `coalesce` keeps the comparison a plain range constraint, so SQLite searches
/// `idx_usage_ts` (or `(team_id, ts)`) instead of scanning the table — the
/// `(?n IS NULL OR ts >= ?n)` form this replaces disabled that index.
fn since_filter(param: usize) -> String {
    format!("ts >= coalesce(?{param}, -9223372036854775808)")
}

/// `(sql, args)` restricting a `usage` scan to `teams`, with numbered placeholders that
/// start at `first`.
///
/// `None` means "no restriction" (an admin's view). `Some(&[])` becomes `AND 0`, so an
/// account with no team gets an empty report instead of everybody else's traffic — the
/// difference between "unscoped" and "scoped to nothing" must never be a typo away.
fn team_filter(teams: Option<&[Uuid]>, first: usize) -> (String, Vec<SqlValue>) {
    match teams {
        None => (String::new(), Vec::new()),
        Some([]) => (" AND 0".to_string(), Vec::new()),
        Some(ids) => {
            let holes = (first..first + ids.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            (
                format!(" AND team_id IN ({holes})"),
                ids.iter()
                    .map(|id| SqlValue::Text(id.to_string()))
                    .collect(),
            )
        }
    }
}

/// Store a `u64` counter in SQLite's signed integer column, saturating at `i64::MAX`.
/// rusqlite 0.41 no longer implements `ToSql`/`FromSql` for `u64`; every counter in this
/// schema is non-negative, so the conversion is total in the supported range.
pub(crate) fn sql_u64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Read a non-negative counter stored as SQLite `INTEGER`.
pub(crate) trait RowExt {
    fn get_u64(&self, idx: usize) -> rusqlite::Result<u64>;
}

impl RowExt for Row<'_> {
    fn get_u64(&self, idx: usize) -> rusqlite::Result<u64> {
        let value: i64 = self.get(idx)?;
        Ok(value.max(0) as u64)
    }
}

fn uuid_col(s: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

/// A nullable UUID column. `NULL` stays `None`; a malformed value is a storage failure,
/// never a silent `None` — for `connections.team_id`, `None` means "shared with every
/// global key", so a corrupt id must fail the read rather than widen visibility.
fn opt_uuid_col(raw: Option<String>) -> rusqlite::Result<Option<Uuid>> {
    raw.map(uuid_col).transpose()
}

/// Columns of a [`UsageRecord`], in the order [`row_to_usage`] reads them. Shared by
/// every reader so a new column cannot desynchronize one query from the rest.
const USAGE_COLUMNS: &str = "id, ts, request_id, provider, model, connection_id, endpoint, \
     input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, latency_ms, ttft_ms, \
     status, streamed, error, key_id, cost_micros, upstream_ms, trace_id, requested_model, \
     finish_reason, reasoning_effort, reasoning_tokens, session_id, fallback_reason, \
     unrouted_reason, resolved_ref, route_trail";

/// Empty `request_id` is the v8 "unknown" default written before request ids existed.
fn row_to_usage(r: &Row<'_>) -> rusqlite::Result<UsageRecord> {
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
        streamed: r.get::<_, i64>(14)? != 0,
        error: r.get(15)?,
        key_id: kid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
        cost_micros: r.get_u64(17)?,
        upstream_ms: r.get(18)?,
        requested_model: r.get(20)?,
        finish_reason: r.get(21)?,
        reasoning_effort: r.get(22)?,
        reasoning_tokens: r.get(23)?,
        session_id: r.get(24)?,
        fallback_reason: r.get(25)?,
        unrouted_reason: r.get(26)?,
        resolved_ref: r.get(27)?,
        route_trail: r.get(28)?,
    })
}

fn row_to_connection(r: &Row<'_>) -> rusqlite::Result<RawConnection> {
    Ok(RawConnection {
        id: uuid_col(r.get(0)?)?,
        provider: r.get(1)?,
        auth_type: r.get(2)?,
        name: r.get(3)?,
        email: r.get(4)?,
        priority: r.get(5)?,
        is_active: r.get::<_, i64>(6)? != 0,
        data: r.get(7)?,
        backoff_level: r.get(8)?,
        last_error: r.get(9)?,
        last_error_code: r.get(10)?,
        last_error_at: r.get(11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
        weight: (r.get::<_, i64>(14)?).clamp(i64::from(MIN_WEIGHT), i64::from(MAX_WEIGHT)) as u32,
        team_id: opt_uuid_col(r.get(15)?)?,
        owner_user_id: opt_uuid_col(r.get(16)?)?,
        refusal: r.get(17)?,
    })
}

fn row_to_api_key(r: &Row<'_>) -> rusqlite::Result<ApiKey> {
    // `allowed_models` is a JSON array of refs; a malformed blob is a storage failure
    // rather than a silent "allow everything".
    let raw_models: Option<String> = r.get(8)?;
    let allowed_models = match raw_models {
        Some(text) => Some(serde_json::from_str(&text).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    let raw_guardrails: Option<String> = r.get(12)?;
    // A malformed policy is a storage failure, never a silent "no policy": the key's
    // traffic would then run unfiltered while the operator believes otherwise.
    let guardrails = match raw_guardrails {
        Some(text) => Some(serde_json::from_str(&text).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    Ok(ApiKey {
        id: uuid_col(r.get(0)?)?,
        key_hash: r.get(1)?,
        name: r.get(2)?,
        is_active: r.get::<_, i64>(3)? != 0,
        created_at: r.get(4)?,
        rpm: r.get(5)?,
        tpm: r.get(6)?,
        budget_tokens: r.get_u64(7)?,
        allowed_models,
        expires_at: r.get(9)?,
        budget_micros: r.get_u64(10)?,
        budget_window: BudgetWindow::from_stored(&r.get::<_, String>(11)?),
        guardrails,
        scope: KeyScope::from_stored(&r.get::<_, String>(13)?),
        team_id: opt_uuid_col(r.get(14)?)?,
        owner_user_id: opt_uuid_col(r.get(15)?)?,
        kind: KeyKind::from_stored(&r.get::<_, String>(16)?),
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
}

fn row_to_quota_ping(r: &Row<'_>) -> rusqlite::Result<QuotaPing> {
    Ok(QuotaPing {
        connection_id: uuid_col(r.get(0)?)?,
        mode: QuotaPingMode::from_stored(&r.get::<_, String>(1)?),
        anchor: r.get(2)?,
        timezone: r.get(3)?,
        window_hours: r.get(4)?,
        slots_per_day: r.get::<_, i64>(5)?.max(0) as u32,
        ping_model: r.get(6)?,
        last_ping_at: r.get(7)?,
        last_ping_reset_at: r.get(8)?,
        last_ping_slot: r.get(9)?,
        last_error: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

/// `HH:MM` in 24-hour form, exactly two digits each.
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

fn row_to_combo(r: &Row<'_>) -> rusqlite::Result<RawCombo> {
    Ok(RawCombo {
        id: uuid_col(r.get(0)?)?,
        name: r.get(1)?,
        models: r.get(2)?,
        strategy: r.get(3)?,
        router_model: r.get(4)?,
        cursor: r.get(5)?,
        created_at: r.get(6)?,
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
        cursor: raw.cursor,
        created_at: raw.created_at,
    })
}

/// Does `reference` name or resolve (through one alias hop) to a combo other than
/// `self_name`? Smart combos use this to reject a router model that would re-enter a
/// combo. Mirrors the planner's one-hop alias rule.
fn combo_reference(
    tx: &rusqlite::Transaction<'_>,
    reference: &str,
    self_name: &str,
) -> Result<bool> {
    let mut current = reference.trim().to_string();
    if let Some(target) = tx
        .query_row(
            "SELECT target FROM model_aliases WHERE alias = ?1",
            params![current],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(migrations::db_err)?
    {
        current = target;
    }
    if current.strip_prefix("combo:").is_some() {
        return Ok(true);
    }
    if current == self_name {
        return Ok(true);
    }
    tx.query_row(
        "SELECT 1 FROM combos WHERE name = ?1",
        params![current],
        |r| r.get::<_, i64>(0),
    )
    .optional()
    .map(|hit| hit.is_some())
    .map_err(migrations::db_err)
}

/// Field-wise merge: every `Some` in `patch` overwrites; `None` never erases.
/// `extra` is merged key by key and a `null` value deletes a key.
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
    // A proxy is set or cleared, never half-merged: an empty string is the clear marker
    // because this merge cannot remove a key, and `routes/connections.rs` sends it for
    // `""` / `null`. An empty proxy must not survive as `Some("")`: routing reads
    // `has_proxy()`, and a blank value there would silently send the account direct while
    // the admin view still claimed a proxy was configured.
    if let Some(proxy) = patch.proxy_url {
        dst.proxy_url = (!proxy.trim().is_empty()).then_some(proxy);
    }
    // A cap of zero would park the account forever, so it is the clear sentinel rather
    // than a real rate: `Some(0)` drops the cap instead of storing an impossible one.
    if let Some(rpm) = patch.free_rpm {
        dst.free_rpm = (rpm != 0).then_some(rpm);
    }
    // Free-mode membership is hop-on only here. `false` cannot mean "unchanged" and
    // "off" at once, and every other merge patches (a token refresh) carries the default
    // `false`, so clearing has its own verb: [`Store::set_connection_free_mode`].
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

/// The routing knobs a fresh install starts from; a teardown keeps the previous ones.
///
/// These values are the ones the gateway's `DEFAULT_MAX_ATTEMPTS`/`DEFAULT_PREFER` fall back
/// to, so a zero-config row is what a reader with no row would have seen.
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

/// Stored names of `table`'s rows whose `legacy_names` list contains `name` case-insensitively.
///
/// The V49 backfill moved operator-typed names to their canonical spelling and parked the
/// old one on the row; this is how a client still calling that spelling finds the row.
/// A model name as it is stored: case and whitespace runs collapsed, nothing else.
///
/// `usage` repeats whatever the client typed in `requested_model` and `model`, and the V49
/// backfill folded the rows written before it. Folding the name on the way in keeps old
/// and new rows in one spelling, so a dashboard filter matches both; routing never
/// compared these case-sensitively, so nothing is lost.
fn folded_model(raw: Option<&str>) -> Option<String> {
    raw.map(|name| {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    })
    .filter(|name| !name.is_empty())
}

fn legacy_named(
    conn: &rusqlite::Connection,
    table: &str,
    name_column: &str,
    name: &str,
) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT {name_column}, legacy_names FROM {table} WHERE instr(lower(legacy_names), ?1) > 0"
    );
    let mut stmt = conn.prepare(&sql).map_err(migrations::db_err)?;
    let rows = stmt
        .query_map(
            rusqlite::params![format!("\"{}\"", name.to_lowercase())],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .map_err(migrations::db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(migrations::db_err)?;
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

/// `sk-rr-` + 32 hex chars from the OS CSPRNG.
fn generate_api_key() -> String {
    let mut raw = [0u8; API_KEY_SECRET_HEX_LEN / 2];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
    let mut key = String::with_capacity(API_KEY_PREFIX.len() + API_KEY_SECRET_HEX_LEN);
    key.push_str(API_KEY_PREFIX);
    key.push_str(&hex::encode(raw));
    key
}

/// Key for one response-cache entry: SHA-256 hex of the canonical request payload.
///
/// Derived here, next to the table it keys, so a caller cannot store under one key and
/// read under another. The payload is the full canonical request (unbounded in length);
/// the stored key stays 64 hex characters.
pub fn cache_key(payload: &str) -> String {
    hex::encode(Sha256::digest(payload.as_bytes()))
}

fn hash_api_key(plaintext: &str) -> String {
    hex::encode(Sha256::digest(plaintext.as_bytes()))
}

/// Upsert that never lowers a row's source precedence. Kept as one statement so the
/// read-compare-write happens under SQLite's write lock.
const UPSERT_MODEL_SQL: &str = r#"
INSERT INTO models (provider, model, display, context, max_output, caps, cost, source, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(provider, model) DO UPDATE SET
  display    = excluded.display,
  context    = excluded.context,
  max_output = excluded.max_output,
  caps       = excluded.caps,
  cost       = coalesce(excluded.cost, models.cost),
  source     = excluded.source,
  updated_at = excluded.updated_at
WHERE CASE excluded.source WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
   >= CASE models.source   WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
"#;

/// The stored `cost` blob is JSON this crate wrote; a hand-edited value that does not
/// parse reads as "no price" instead of failing the accounting read.
fn parse_cost_blob(raw: String) -> serde_json::Value {
    serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null)
}

/// Capability blob as a JSON object. Only this crate writes the column, so a malformed
/// value means a hand-edited database; treat it as "no overrides" rather than failing
/// the whole registry listing.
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

    /// `sync_public_catalog` replaces only stale public-catalog rows for the provider and
    /// leaves document/account rows and other providers untouched, in one transaction.
    #[test]
    fn sync_public_catalog_replaces_only_stale_public_rows() {
        let store = Store::open_in_memory().expect("store");
        // A prior sync left two public rows plus a document row and an unusable row.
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

        // The fresh catalog keeps `keep` and drops `stale`/`stale-unusable`.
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

    /// An empty live set is a no-op: it never wipes the pool (the caller treats an empty
    /// parse as a fetch failure).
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

    /// Unix seconds of a UTC wall-clock instant, written out so the expected values are
    /// independent of the code under test.
    const fn ts(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        // Hinnant days-from-civil, duplicated here on purpose (not the code under test).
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
        // Sun 2025-06-15 12:34 UTC -> Sun 2025-06-15 00:00 UTC.
        let now = ts(2025, 6, 15, 12, 34);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 6, 15, 0, 0))
        );
        // Exactly midnight belongs to the new day.
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        // One second before midnight is still the previous day.
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0) - 1),
            Some(ts(2025, 6, 15, 0, 0))
        );
    }

    #[test]
    fn weekly_starts_on_monday() {
        // 2025-06-16 is a Monday; a Monday mid-day starts its own week.
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 16, 9, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        // Sunday 2025-06-22 belongs to the week that began Monday 2025-06-16.
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 22, 23, 59)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        // Monday 00:00 starts a new week, Sunday 23:59:59 before it closes the old one.
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0)),
            Some(ts(2025, 6, 23, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0) - 1),
            Some(ts(2025, 6, 16, 0, 0))
        );
    }

    /// The reset is the end of the window that starts at `window_start`: daily and
    /// weekly add a fixed span, monthly rolls to the first day of the next month
    /// (including a 31-day month and a year boundary).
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
        // June has 30 days; December rolls into the next year.
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 6, 1, 0, 0)),
            Some(ts(2025, 7, 1, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 12, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
        // A month's reset is exactly where the next month's window starts.
        let start = window_start(BudgetWindow::Monthly, ts(2025, 1, 31, 23, 0)).expect("start");
        assert_eq!(
            window_reset(BudgetWindow::Monthly, start),
            window_start(BudgetWindow::Monthly, ts(2025, 2, 1, 0, 0))
        );
    }

    #[test]
    fn weekly_handles_the_unix_epoch_weekday() {
        // 1970-01-01 was a Thursday, so the week of Mon 1969-12-29 is the epoch's week.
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
        // The 1st itself opens the month; the last second of the previous month does not.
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
        // Wed 2025-12-31 is the last day of 2025; its day and week start in 2025.
        let now = ts(2025, 12, 31, 18, 0);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 12, 31, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, now),
            Some(ts(2025, 12, 29, 0, 0))
        );
        // The next day crosses into 2026 without a gap.
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2026, 1, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
    }

    #[test]
    fn leap_day_is_a_real_month_boundary() {
        // 2024 is a leap year: Feb has 29 days, so Mar 1 opens after Feb 29.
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

    /// The playground key keeps one plaintext across a reopen, is never stored in the
    /// clear, is not counted as an operator key, and is recreated after a delete.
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

    /// A different master key cannot unseal the secret: it fails loudly, never as a key.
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

    /// Limits stay editable, admin scope does not, and a user kind cannot be ensured.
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

    fn usage(request_id: Uuid, ts: i64) -> UsageRecord {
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

    /// One row per request id, the response half lands on the same row, and reading back
    /// returns exactly what was written including the truncation flag.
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
        ))
        .expect("request half");
        // A retried write replaces, never duplicates.
        block(store.record_capture_request(rid, ts, None, r#"{"messages":[1]}"#, 16, true))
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

        let rows: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM request_captures", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 1);
    }

    /// The response half can arrive for a request whose row does not exist yet; the
    /// insert path fills the mandatory columns.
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

    /// Deleting the log row removes the capture and the attempt trail with it; a second
    /// delete reports "nothing there" instead of pretending to succeed.
    #[test]
    fn delete_usage_removes_capture_and_attempts() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_usage(&usage(rid, ts))).expect("usage");
        block(store.record_attempt(&attempt(rid, ts))).expect("attempt");
        block(store.record_capture_request(rid, ts, None, "prompt", 6, false)).expect("capture");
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

    /// Retention prunes captured bodies by the same cutoff as the usage rows, and keeps
    /// the ones inside the window.
    #[test]
    fn retention_prunes_captures_with_usage() {
        let store = Store::open_in_memory().expect("store");
        let old = Uuid::new_v4();
        let kept = Uuid::new_v4();
        for (rid, ts) in [(old, 100), (kept, 10_000)] {
            block(store.record_usage(&usage(rid, ts))).expect("usage");
            block(store.record_capture_request(rid, ts, None, "body", 4, false)).expect("capture");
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
    ) -> CompressionEvent {
        CompressionEvent {
            ts,
            request_id: Some(Uuid::new_v4()),
            key_id: key,
            rtk_before: before,
            rtk_after: after,
            caveman,
        }
    }

    /// Rows are summed per column, not per request: a request where RTK changed nothing
    /// but Caveman injected still counts once as a request and once as a Caveman request.
    #[test]
    fn records_and_sums_compression() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 1000, 400, false))).expect("rtk");
        block(store.record_compression(&event(200, None, 0, 0, true))).expect("caveman");
        block(store.record_compression(&event(300, None, 800, 700, true))).expect("both");

        let all = block(store.compression_summary(None, None)).expect("summary");
        assert_eq!(all.requests, 3);
        assert_eq!(all.rtk_requests, 2, "only rows where RTK removed something");
        assert_eq!((all.rtk_before, all.rtk_after), (1800, 1100));
        assert_eq!(all.caveman_requests, 2);

        // `since` is inclusive and team scoping is a separate axis.
        let recent = block(store.compression_summary(Some(200), None)).expect("recent");
        assert_eq!(recent.requests, 2);
        assert_eq!(recent.rtk_before, 800);

        let none = block(store.compression_summary(None, Some(&[]))).expect("scoped to none");
        assert_eq!(none, super::CompressionSummary::default());
    }

    /// Attribution is resolved at insert time from the key, exactly like `usage`, so a
    /// team filter is a plain column test and never a join.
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

        block(store.record_compression(&event(100, Some(alpha_key.id), 100, 50, false)))
            .expect("alpha row");
        block(store.record_compression(&event(100, Some(beta_key.id), 10, 5, true)))
            .expect("beta row");
        block(store.record_compression(&event(100, Some(global_key.id), 1, 1, true)))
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

    /// Compression rows follow the usage cutoff: one sweep deletes both tables.
    #[test]
    fn retention_prunes_compression_by_cutoff() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 10, 5, false))).expect("old");
        block(store.record_compression(&event(10_000, None, 10, 5, false))).expect("kept");
        assert_eq!(block(store.prune_compression(500)).expect("prune"), 1);
        assert_eq!(
            block(store.compression_summary(None, None))
                .expect("summary")
                .requests,
            1
        );
    }
}
