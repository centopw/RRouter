use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const BREAKER_THRESHOLD: u32 = 3;
pub const QUARANTINE_SECS: i64 = 60;
pub const AUTH_QUARANTINE_SECS: i64 = 900;
pub const MAX_MEMBERS: usize = 128;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const MINUTE: i64 = 60;
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EgressKind {
    #[default]
    Worker,
    Vercel,
    Netlify,
    Deno,
    Vps,
    Custom,
}

impl EgressKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Vercel => "vercel",
            Self::Netlify => "netlify",
            Self::Deno => "deno",
            Self::Vps => "vps",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "worker" | "cloudflare" => Some(Self::Worker),
            "vercel" => Some(Self::Vercel),
            "netlify" => Some(Self::Netlify),
            "deno" => Some(Self::Deno),
            "vps" => Some(Self::Vps),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

impl std::fmt::Display for EgressKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EgressMode {
    #[default]
    Passthrough,
    Rewrite,
}

impl EgressMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passthrough => "passthrough",
            Self::Rewrite => "rewrite",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "passthrough" => Some(Self::Passthrough),
            "rewrite" => Some(Self::Rewrite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressDeploy {
    pub provider: String,
    #[serde(default)]
    pub account_ref: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub token_ref: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EgressDeployView {
    pub provider: String,
    pub account_ref: Option<String>,
    pub project: Option<String>,
    pub source: Option<String>,
}

impl EgressDeployView {
    fn of(deploy: &EgressDeploy) -> Self {
        Self {
            provider: deploy.provider.clone(),
            account_ref: deploy.account_ref.clone(),
            project: deploy.project.clone(),
            source: deploy.source.clone(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_visibility() -> String {
    "private".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressSpec {
    pub id: String,
    #[serde(default)]
    pub kind: EgressKind,
    pub base_url: String,
    #[serde(default)]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub mode: EgressMode,
    #[serde(default)]
    pub max_rps: Option<f64>,
    #[serde(default)]
    pub max_rpd: Option<u32>,
    #[serde(default)]
    pub region_hint: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default)]
    pub deploy: Option<EgressDeploy>,
    #[serde(default)]
    pub owner_ref: Option<String>,
    #[serde(default = "default_visibility")]
    pub visibility: String,
}

impl EgressSpec {
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.id)?;
        let url = reqwest::Url::parse(self.base_url.trim())
            .map_err(|e| format!("base_url {:?}: {e}", self.base_url))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!(
                "base_url {:?} must be http or https",
                self.base_url
            ));
        }
        if url.host_str().is_none() {
            return Err(format!("base_url {:?} has no host", self.base_url));
        }
        if self.base_url.contains(char::is_whitespace) {
            return Err("base_url must not contain whitespace".to_string());
        }
        for platform in &self.platforms {
            if platform.trim().is_empty() {
                return Err("platforms entries must not be empty".to_string());
            }
        }
        if let Some(rps) = self.max_rps {
            if !rps.is_finite() || rps <= 0.0 || rps > 1_000_000.0 {
                return Err(format!("max_rps {rps} must be a positive finite number"));
            }
        }
        if let Some(rpd) = self.max_rpd {
            if rpd == 0 {
                return Err("max_rpd must be at least 1".to_string());
            }
        }
        if let Some(deploy) = &self.deploy {
            if deploy.provider.trim().is_empty() {
                return Err("deploy.provider must not be empty".to_string());
            }
        }
        if self
            .secret_ref
            .as_deref()
            .is_some_and(|r| r.trim().is_empty())
        {
            return Err("secret_ref must not be empty".to_string());
        }
        Ok(())
    }

    fn is_applicable(&self, provider: &str) -> bool {
        self.platforms.is_empty()
            || self
                .platforms
                .iter()
                .any(|platform| platform.eq_ignore_ascii_case(provider))
    }
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err("id must be 1–64 characters".to_string());
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "id {id:?} may only contain letters, digits, '.', '-', '_'"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
struct Windows {
    minute_start: i64,
    minute_count: u32,
    day_start: i64,
    day_count: u32,
}

struct HealthReport {
    ok: bool,
    ip: Option<String>,
    colo: Option<String>,
    latency_ms: Option<u64>,
    error: Option<String>,
    keys: bool,
}

impl HealthReport {
    fn failed(latency_ms: u64, error: String) -> Self {
        Self {
            ok: false,
            ip: None,
            colo: None,
            latency_ms: Some(latency_ms),
            error: Some(error),
            keys: false,
        }
    }
}

#[derive(Debug, Clone)]
struct Member {
    spec: EgressSpec,
    secret: Option<String>,
    ok_count: u64,
    fail_count: u64,
    consecutive_failures: u32,
    last_error: Option<String>,
    quarantined_until: i64,
    windows: Windows,
    last_used: i64,
    health_ok: Option<bool>,
    checked_at: Option<i64>,
    egress_ip: Option<String>,
    colo: Option<String>,
    latency_ms: Option<u64>,
    health_error: Option<String>,
    duplicate_bucket: bool,
    keys: bool,
}

impl Member {
    fn new(spec: EgressSpec, secret: Option<String>, now: i64) -> Self {
        Self {
            spec,
            secret,
            ok_count: 0,
            fail_count: 0,
            consecutive_failures: 0,
            last_error: None,
            quarantined_until: 0,
            windows: Windows {
                minute_start: now,
                day_start: now,
                ..Windows::default()
            },
            last_used: 0,
            health_ok: None,
            checked_at: None,
            egress_ip: None,
            colo: None,
            latency_ms: None,
            health_error: None,
            duplicate_bucket: false,
            keys: false,
        }
    }

    fn recount(&mut self, now: i64) {
        if now - self.windows.minute_start >= MINUTE {
            self.windows.minute_start = now;
            self.windows.minute_count = 0;
        }
        if now - self.windows.day_start >= DAY {
            self.windows.day_start = now;
            self.windows.day_count = 0;
        }
    }

    fn quarantined(&mut self, now: i64) -> bool {
        if self.quarantined_until > now {
            return true;
        }
        self.quarantined_until = 0;
        false
    }

    fn under_limits(&mut self, now: i64) -> bool {
        self.recount(now);
        if let Some(rps) = self.spec.max_rps {
            let allowed = (rps * MINUTE as f64).floor().max(1.0);
            if f64::from(self.windows.minute_count) >= allowed {
                return false;
            }
        }
        if let Some(rpd) = self.spec.max_rpd {
            if self.windows.day_count >= rpd {
                return false;
            }
        }
        true
    }

    fn consume(&mut self, now: i64) {
        self.recount(now);
        self.windows.minute_count = self.windows.minute_count.saturating_add(1);
        self.windows.day_count = self.windows.day_count.saturating_add(1);
        self.last_used = now;
    }

    fn keyed_allowed(&self) -> bool {
        self.spec.trusted
            && self
                .spec
                .base_url
                .trim()
                .to_ascii_lowercase()
                .starts_with("https://")
    }

    fn bucket(&self) -> String {
        self.egress_ip.clone().unwrap_or_else(|| {
            format!(
                "{}/{}",
                self.spec.kind.as_str(),
                self.spec.region_hint.as_deref().unwrap_or("-")
            )
        })
    }

    fn succeed(&mut self, now: i64) {
        self.ok_count = self.ok_count.saturating_add(1);
        self.consecutive_failures = 0;
        self.last_error = None;
        self.quarantined_until = 0;
        self.health_ok = Some(true);
        let _ = now;
    }

    fn fail(&mut self, now: i64, status: Option<u16>, message: &str) {
        self.fail_count = self.fail_count.saturating_add(1);
        self.last_error = Some(message.to_string());
        let trips = matches!(status, None | Some(429) | Some(500..=599));
        if trips {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            if self.consecutive_failures >= BREAKER_THRESHOLD {
                self.consecutive_failures = 0;
                self.quarantined_until = now + QUARANTINE_SECS;
                tracing::warn!(
                    egress = %self.spec.id,
                    until = self.quarantined_until,
                    "egress quarantined after repeated failures"
                );
            }
        }
    }

    fn view(&self) -> MemberView {
        MemberView {
            id: self.spec.id.clone(),
            kind: self.spec.kind,
            platform: self.spec.kind.as_str().to_string(),
            base_url: self.spec.base_url.clone(),
            secret_ref: self.spec.secret_ref.clone(),
            platforms: self.spec.platforms.clone(),
            region_hint: self.spec.region_hint.clone(),
            mode: self.spec.mode,
            enabled: self.spec.enabled,
            trusted: self.spec.trusted,
            max_rps: self.spec.max_rps,
            max_rpd: self.spec.max_rpd,
            usage: UsageView {
                rps: self.windows.minute_count,
                rpd: self.windows.day_count,
            },
            ok_count: self.ok_count,
            fail_count: self.fail_count,
            consecutive_failures: self.consecutive_failures,
            last_error: self.last_error.clone(),
            duplicate_bucket: self.duplicate_bucket,
            egress_ip: self.egress_ip.clone(),
            quarantined_until: (self.quarantined_until > 0).then_some(self.quarantined_until),
            deploy: self.spec.deploy.as_ref().map(EgressDeployView::of),
            owner_ref: self.spec.owner_ref.clone(),
            visibility: self.spec.visibility.clone(),
            health: HealthView {
                ok: self.health_ok,
                checked_at: self.checked_at,
                egress_ip: self.egress_ip.clone(),
                colo: self.colo.clone(),
                latency_ms: self.latency_ms,
                last_error: self.health_error.clone(),
                keys: self.keys,
            },
        }
    }

    fn seeded(spec: EgressSpec, now: i64) -> Self {
        let (secret, error) = match spec.secret_ref.as_deref() {
            None => (None, None),
            Some(reference) => match resolve_secret_ref(reference) {
                Ok(value) => (Some(value), None),
                Err(error) => (None, Some(error)),
            },
        };
        let mut member = Self::new(spec, secret, now);
        member.last_error = error;
        member
    }

    fn has_id(&self, id: &str) -> bool {
        self.spec.id == id
    }

    fn same_as(&self, other: &Self) -> bool {
        self.spec.id == other.spec.id
    }

    fn declaration(&self) -> EgressSpec {
        self.spec.clone()
    }

    fn redeclare(&mut self, spec: EgressSpec, secret: Option<String>) {
        self.spec = spec;
        if secret.is_some() {
            self.secret = secret;
        }
    }

    fn selectable(&mut self, provider: &str, keyed: bool, now: i64) -> bool {
        self.spec.enabled
            && self.spec.is_applicable(provider)
            && self.keys
            && self
                .secret
                .as_deref()
                .is_some_and(|secret| !secret.trim().is_empty())
            && (!keyed || self.keyed_allowed())
            && !self.quarantined(now)
            && self.under_limits(now)
    }

    fn precedes(&self, other: &Self) -> Ordering {
        self.duplicate_bucket
            .cmp(&other.duplicate_bucket)
            .then_with(|| self.bucket().cmp(&other.bucket()))
            .then_with(|| self.last_used.cmp(&other.last_used))
            .then_with(|| self.spec.id.cmp(&other.spec.id))
    }

    fn shares_egress(&self) -> bool {
        self.duplicate_bucket
    }

    fn dispatch(&mut self, now: i64) -> EgressLease {
        self.consume(now);
        EgressLease {
            id: self.spec.id.clone(),
            base_url: self.spec.base_url.clone(),
            secret: self.secret.clone(),
            kind: self.spec.kind,
            mode: self.spec.mode,
        }
    }

    fn selected(&self, ids: Option<&[String]>) -> bool {
        ids.is_none_or(|ids| ids.contains(&self.spec.id))
    }

    async fn check(&self, http: &reqwest::Client) -> HealthReport {
        let started = Instant::now();
        let mut request = http
            .get(health_url(&self.spec.base_url))
            .timeout(HEALTH_TIMEOUT);
        if let Some(secret) = self.secret.as_deref().filter(|secret| !secret.is_empty()) {
            request = request.bearer_auth(secret);
        }
        let outcome = request.send().await;
        let elapsed = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let response = match outcome {
            Ok(response) => response,
            Err(error) => return HealthReport::failed(elapsed, error.without_url().to_string()),
        };
        let status = response.status().as_u16();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return HealthReport::failed(elapsed, format!("health returned HTTP {status}"));
        }
        let (ip, colo) = health_facts(&body);
        let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(true);
        HealthReport {
            ok,
            ip,
            colo,
            latency_ms: Some(elapsed),
            error: (!ok).then(|| "member reports not ok".to_string()),
            keys: key_capability(&body),
        }
    }

    fn apply_health(&mut self, report: HealthReport, now: i64) {
        self.health_ok = Some(report.ok);
        self.checked_at = Some(now);
        self.latency_ms = report.latency_ms;
        self.duplicate_bucket = false;
        if let Some(ip) = report.ip {
            self.egress_ip = Some(ip);
        }
        if let Some(colo) = report.colo {
            self.colo = Some(colo);
        }
        self.health_error = report.error;
        self.keys = report.keys;
    }

    fn refuse(&mut self, now: i64) {
        self.fail_count = self.fail_count.saturating_add(1);
        self.consecutive_failures = 0;
        self.last_error = Some("relay refused the credential".to_string());
        self.health_ok = Some(false);
        self.health_error = Some(
            "relay rejected the x-edge-key / PROXY_KEY hop (401/403); check its secret".to_string(),
        );
        self.keys = false;
        self.quarantined_until = now + AUTH_QUARANTINE_SECS;
        tracing::warn!(
            egress = %self.spec.id,
            until = self.quarantined_until,
            "egress rejected the relay credential; quarantined and skipped"
        );
    }

    fn tally(&self, now: i64, summary: &mut PoolSummary, ips: &mut BTreeSet<String>) {
        let quarantined = self.quarantined_until > now;
        if quarantined {
            summary.quarantined += 1;
        }
        match self.health_ok {
            Some(true) if !quarantined => summary.healthy += 1,
            Some(true) => summary.unhealthy += 1,
            Some(false) => summary.unhealthy += 1,
            None if quarantined => {}
            None => summary.unknown += 1,
        }
        if self.duplicate_bucket {
            summary.duplicate_buckets += 1;
        }
        if let Some(ip) = &self.egress_ip {
            ips.insert(ip.clone());
        }
    }

    fn mark_duplicate<'a>(&mut self, peers: impl Iterator<Item = &'a Self>) {
        let Some(ip) = self.egress_ip.as_deref() else {
            self.duplicate_bucket = false;
            return;
        };
        self.duplicate_bucket = peers
            .into_iter()
            .any(|peer| peer.egress_ip.as_deref() == Some(ip));
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberView {
    pub id: String,
    pub kind: EgressKind,
    pub platform: String,
    pub base_url: String,
    pub secret_ref: Option<String>,
    pub platforms: Vec<String>,
    pub region_hint: Option<String>,
    pub mode: EgressMode,
    pub enabled: bool,
    pub trusted: bool,
    pub max_rps: Option<f64>,
    pub max_rpd: Option<u32>,
    pub usage: UsageView,
    pub ok_count: u64,
    pub fail_count: u64,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    pub duplicate_bucket: bool,
    pub egress_ip: Option<String>,
    pub quarantined_until: Option<i64>,
    pub deploy: Option<EgressDeployView>,
    pub owner_ref: Option<String>,
    pub visibility: String,
    pub health: HealthView,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct UsageView {
    pub rps: u32,
    pub rpd: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthView {
    pub ok: Option<bool>,
    pub checked_at: Option<i64>,
    pub egress_ip: Option<String>,
    pub colo: Option<String>,
    pub latency_ms: Option<u64>,
    pub last_error: Option<String>,
    pub keys: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PoolSummary {
    pub total: usize,
    pub healthy: usize,
    pub unhealthy: usize,
    pub unknown: usize,
    pub quarantined: usize,
    pub duplicate_buckets: usize,
    pub distinct_ips: usize,
}

#[derive(Debug, Clone)]
pub struct EgressLease {
    pub id: String,
    pub base_url: String,
    pub secret: Option<String>,
    pub kind: EgressKind,
    pub mode: EgressMode,
}

impl EgressLease {
    pub fn chat_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    pub fn request_headers(&self, target: &str, credential: Option<&str>) -> HeaderMap {
        let mut headers = self.headers();
        if let Ok(value) = HeaderValue::from_str(target) {
            headers.insert("x-edge-target", value);
        }
        if let Some(credential) = credential {
            if let Ok(value) = HeaderValue::from_str(credential) {
                headers.insert("x-edge-key", value);
            }
        }
        headers
    }

    pub fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(secret) = self.secret.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {secret}")) {
                headers.insert(header::AUTHORIZATION, value);
            }
        }
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_static("rrouter-egress/1.0"),
        );
        headers
    }
}

#[derive(Debug, Default)]
struct PoolState {
    members: Vec<Member>,
    cursor: usize,
}

#[derive(Debug)]
pub struct EgressPool {
    state: RwLock<PoolState>,
    data_dir: Option<PathBuf>,
}

impl Default for EgressPool {
    fn default() -> Self {
        Self {
            state: RwLock::new(PoolState::default()),
            data_dir: None,
        }
    }
}

impl EgressPool {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn seeded(data_dir: &Path) -> Self {
        let pool = Self {
            state: RwLock::new(PoolState::default()),
            data_dir: Some(data_dir.to_path_buf()),
        };
        let specs = match read_persisted(data_dir) {
            Ok(Some(specs)) => specs,
            Ok(None) => specs_from_env().unwrap_or_default(),
            Err(error) => {
                tracing::warn!(error = %error, "persisted egress pool unreadable; using file seeds");
                specs_from_env().unwrap_or_default()
            }
        };
        pool.install(specs);
        pool
    }

    fn read(&self) -> RwLockReadGuard<'_, PoolState> {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, PoolState> {
        self.state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn install(&self, specs: Vec<EgressSpec>) {
        let now = crate::now_unix();
        let mut state = self.write();
        for spec in specs {
            if let Err(error) = spec.validate() {
                tracing::warn!(error = %error, "ignoring invalid egress member");
                continue;
            }
            if state.members.iter().any(|member| member.has_id(&spec.id)) {
                tracing::warn!(id = %spec.id, "duplicate egress id ignored");
                continue;
            }
            if state.members.len() >= MAX_MEMBERS {
                tracing::warn!("egress pool is full; remaining seeds ignored");
                break;
            }
            state.members.push(Member::seeded(spec, now));
        }
        drop(state);
        self.recompute_duplicates();
    }

    pub fn len(&self) -> usize {
        self.read().members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.read().members.is_empty()
    }

    pub fn list(&self) -> Vec<MemberView> {
        let mut views: Vec<MemberView> = self.read().members.iter().map(Member::view).collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }

    pub fn get(&self, id: &str) -> Option<MemberView> {
        self.read()
            .members
            .iter()
            .find(|member| member.has_id(id))
            .map(Member::view)
    }

    pub fn summary(&self) -> PoolSummary {
        let now = crate::now_unix();
        let state = self.read();
        let mut summary = PoolSummary {
            total: state.members.len(),
            ..PoolSummary::default()
        };
        let mut ips = BTreeSet::new();
        for member in &state.members {
            member.tally(now, &mut summary, &mut ips);
        }
        summary.distinct_ips = ips.len();
        summary
    }

    pub fn apply(&self, input: MemberInput, now: i64) -> Result<(MemberView, bool), String> {
        let existing_id = input.id.clone().filter(|id| !id.trim().is_empty());
        let mut state = self.write();
        let position = existing_id
            .as_deref()
            .and_then(|id| state.members.iter().position(|member| member.has_id(id)));

        let mut spec = match position {
            Some(index) => state.members[index].declaration(),
            None => EgressSpec::blank(input.kind.unwrap_or_default()),
        };
        let mut created = position.is_none();
        if let Some(id) = &existing_id {
            if created {
                spec.id = id.clone();
            }
        }
        if let Some(kind) = input.kind {
            spec.kind = kind;
        }
        if let Some(base_url) = input.base_url {
            spec.base_url = base_url.trim().trim_end_matches('/').to_string();
        }
        if spec.id.trim().is_empty() {
            spec.id = derive_id(&spec);
            created = true;
        }
        if created && state.members.iter().any(|member| member.has_id(&spec.id)) {
            spec.id = format!("{}-{}", spec.id, short_uuid());
        }
        if let Some(platforms) = input.platforms {
            spec.platforms = platforms
                .into_iter()
                .map(|platform| platform.trim().to_string())
                .filter(|platform| !platform.is_empty())
                .collect();
        }
        if let Some(mode) = input.mode {
            spec.mode = mode;
        }
        if let Some(region) = input.region_hint {
            spec.region_hint = Some(region).filter(|region| !region.trim().is_empty());
        }
        if let Some(max_rps) = input.max_rps {
            spec.max_rps = Some(max_rps);
        }
        if let Some(max_rpd) = input.max_rpd {
            spec.max_rpd = Some(max_rpd);
        }
        if let Some(enabled) = input.enabled {
            spec.enabled = enabled;
        }
        if let Some(trusted) = input.trusted {
            spec.trusted = trusted;
        }
        if let Some(deploy) = input.deploy {
            spec.deploy = Some(deploy);
        }
        if let Some(owner) = input.owner_ref {
            spec.owner_ref = Some(owner).filter(|owner| !owner.trim().is_empty());
        }
        if let Some(visibility) = input.visibility {
            spec.visibility = visibility;
        }

        let mut secret = None;
        if let Some(raw) = input.secret.filter(|raw| !raw.trim().is_empty()) {
            let reference = self.store_secret(&spec.id, raw.trim())?;
            spec.secret_ref = (!reference.is_empty()).then_some(reference);
            secret = Some(raw.trim().to_string());
        } else if let Some(reference) = input.secret_ref {
            let reference = reference.trim().to_string();
            if reference.is_empty() {
                return Err("secret_ref must not be empty".to_string());
            }
            secret = Some(resolve_secret_ref(&reference)?);
            spec.secret_ref = Some(reference);
        }

        spec.validate()?;
        if created && state.members.len() >= MAX_MEMBERS {
            return Err(format!("egress pool is limited to {MAX_MEMBERS} members"));
        }

        let view = match position {
            Some(index) => {
                let member = &mut state.members[index];
                member.redeclare(spec, secret);
                member.view()
            }
            None => {
                let resolved = match secret {
                    Some(secret) => Some(secret),
                    None => spec
                        .secret_ref
                        .as_deref()
                        .and_then(|reference| resolve_secret_ref(reference).ok()),
                };
                let member = Member::new(spec, resolved, now);
                let view = member.view();
                state.members.push(member);
                view
            }
        };
        drop(state);
        self.recompute_duplicates();
        self.persist();
        Ok((view, created))
    }

    pub fn remove(&self, id: &str) -> bool {
        let removed = {
            let mut state = self.write();
            let Some(index) = state.members.iter().position(|member| member.has_id(id)) else {
                return false;
            };
            Some(state.members.remove(index).declaration())
        };
        let Some(spec) = removed else {
            return false;
        };
        self.remove_own_secret(&spec);
        self.recompute_duplicates();
        self.persist();
        true
    }

    fn remove_own_secret(&self, spec: &EgressSpec) {
        let Some(dir) = self.data_dir.as_ref() else {
            return;
        };
        let Some(reference) = spec
            .secret_ref
            .as_deref()
            .and_then(|r| r.strip_prefix("file:"))
        else {
            return;
        };
        let own = dir.join("egress-secrets").join(&spec.id);
        if Path::new(reference) == own {
            if let Err(error) = std::fs::remove_file(&own) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(error = %error, path = %own.display(), "egress secret could not be removed");
                }
            }
        }
    }

    pub fn acquire(&self, provider: &str, keyed: bool, now: i64) -> Option<EgressLease> {
        let mut state = self.write();
        if state.members.is_empty() {
            return None;
        }
        let mut eligible: Vec<usize> = Vec::new();
        for (index, member) in state.members.iter_mut().enumerate() {
            if member.selectable(provider, keyed, now) {
                eligible.push(index);
            }
        }
        if eligible.is_empty() {
            return None;
        }
        eligible.sort_by(|left, right| state.members[*left].precedes(&state.members[*right]));
        let count = eligible.len();
        let start = state.cursor % count;
        let mut chosen = eligible[start];
        for offset in 0..count {
            let index = eligible[(start + offset) % count];
            if !state.members[index].shares_egress() {
                chosen = index;
                break;
            }
        }
        state.cursor = (start + 1) % count;
        Some(state.members[chosen].dispatch(now))
    }

    pub fn record_success(&self, id: &str, now: i64) {
        if let Some(member) = self
            .write()
            .members
            .iter_mut()
            .find(|member| member.has_id(id))
        {
            member.succeed(now);
        }
    }

    pub fn record_refusal(&self, id: &str, now: i64) {
        if let Some(member) = self
            .write()
            .members
            .iter_mut()
            .find(|member| member.has_id(id))
        {
            member.refuse(now);
        }
    }

    pub fn record_failure(&self, id: &str, status: Option<u16>, message: &str, now: i64) {
        if let Some(member) = self
            .write()
            .members
            .iter_mut()
            .find(|member| member.has_id(id))
        {
            member.fail(now, status, message);
        }
    }

    pub async fn probe(
        &self,
        http: &reqwest::Client,
        ids: Option<&[String]>,
        now: i64,
    ) -> Vec<MemberView> {
        let checked: Vec<Member> = {
            let state = self.read();
            state
                .members
                .iter()
                .filter(|member| member.selected(ids))
                .cloned()
                .collect()
        };
        for member in &checked {
            let report = member.check(http).await;
            if let Some(target) = self
                .write()
                .members
                .iter_mut()
                .find(|target| target.same_as(member))
            {
                target.apply_health(report, now);
            }
        }
        self.recompute_duplicates();
        self.persist();
        let state = self.read();
        let mut views: Vec<MemberView> = state
            .members
            .iter()
            .filter(|member| member.selected(ids))
            .map(Member::view)
            .collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }

    fn recompute_duplicates(&self) {
        let mut state = self.write();
        let members = &mut state.members;
        for index in 0..members.len() {
            let (before, rest) = members.split_at_mut(index);
            if let Some((member, after)) = rest.split_first_mut() {
                member.mark_duplicate(before.iter().chain(after.iter()));
            }
        }
    }

    fn persist(&self) {
        let Some(dir) = self.data_dir.as_ref() else {
            return;
        };
        let specs: Vec<EgressSpec> = self
            .read()
            .members
            .iter()
            .map(Member::declaration)
            .collect();
        let payload = json!({ "version": 1, "members": specs });
        if let Err(error) = write_atomic(&dir.join(PERSIST_FILE), &payload.to_string()) {
            tracing::warn!(error = %error, "egress pool could not be persisted");
        }
    }

    fn store_secret(&self, id: &str, secret: &str) -> Result<String, String> {
        let Some(dir) = self.data_dir.as_ref() else {
            return Ok(String::new());
        };
        let secrets = dir.join("egress-secrets");
        std::fs::create_dir_all(&secrets)
            .map_err(|e| format!("egress secret directory {}: {e}", secrets.display()))?;
        let path = secrets.join(id);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|e| format!("egress secret {}: {e}", path.display()))?;
        file.write_all(secret.as_bytes())
            .map_err(|e| format!("egress secret {}: {e}", path.display()))?;
        Ok(format!("file:{}", path.display()))
    }
}

impl EgressSpec {
    fn blank(kind: EgressKind) -> Self {
        Self {
            id: String::new(),
            kind,
            base_url: String::new(),
            secret_ref: None,
            platforms: Vec::new(),
            mode: EgressMode::Passthrough,
            max_rps: None,
            max_rpd: None,
            region_hint: None,
            enabled: true,
            trusted: false,
            deploy: None,
            owner_ref: None,
            visibility: default_visibility(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: Option<EgressKind>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub secret_ref: Option<String>,
    #[serde(default)]
    pub platforms: Option<Vec<String>>,
    #[serde(default)]
    pub mode: Option<EgressMode>,
    #[serde(default)]
    pub region_hint: Option<String>,
    #[serde(default)]
    pub max_rps: Option<f64>,
    #[serde(default)]
    pub max_rpd: Option<u32>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub trusted: Option<bool>,
    #[serde(default)]
    pub deploy: Option<EgressDeploy>,
    #[serde(default)]
    pub owner_ref: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub replace: Option<bool>,
}

fn derive_id(spec: &EgressSpec) -> String {
    let host = reqwest::Url::parse(&spec.base_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let slug: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        format!("egress-{}", short_uuid())
    } else {
        format!("{}-{slug}", spec.kind.as_str())
    }
}

fn short_uuid() -> String {
    uuid::Uuid::new_v4().to_string()[..8].to_string()
}

pub fn resolve_secret_ref(reference: &str) -> Result<String, String> {
    let reference = reference.trim();
    if let Some(path) = reference.strip_prefix("file:") {
        let value =
            std::fs::read_to_string(path).map_err(|e| format!("secret_ref {reference:?}: {e}"))?;
        let value = value.trim().to_string();
        return (!value.is_empty())
            .then_some(value)
            .ok_or_else(|| format!("secret_ref {reference:?}: file is empty"));
    }
    let name = reference.strip_prefix("env:").unwrap_or(reference);
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("secret_ref {reference:?}: environment variable {name} is not set"))
}

const PERSIST_FILE: &str = "egress.json";

fn read_persisted(data_dir: &Path) -> Result<Option<Vec<EgressSpec>>, String> {
    let path = data_dir.join(PERSIST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    parse_pool(&value).map(Some)
}

pub fn parse_pool(value: &Value) -> Result<Vec<EgressSpec>, String> {
    let pool = value
        .get("pool")
        .or_else(|| value.get("members"))
        .unwrap_or(value);
    let entries = pool
        .as_array()
        .ok_or_else(|| "egress must be an object with a \"pool\" array".to_string())?;
    if entries.len() > MAX_MEMBERS {
        return Err(format!("egress pool is limited to {MAX_MEMBERS} members"));
    }
    let mut specs = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let spec: EgressSpec = serde_json::from_value(entry.clone())
            .map_err(|error| format!("egress.pool[{index}]: {error}"))?;
        spec.validate()
            .map_err(|error| format!("egress.pool[{index}]: {error}"))?;
        specs.push(spec);
    }
    for (index, spec) in specs.iter().enumerate() {
        if specs[..index].iter().any(|seen| seen.id == spec.id) {
            return Err(format!("egress.pool[{index}]: duplicate id {:?}", spec.id));
        }
    }
    Ok(specs)
}

pub fn pool_problem() -> Option<String> {
    let raw = std::env::var("RROUTER_EGRESS_POOL").ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    pool_problem_for(&specs_from_env())
}

fn pool_problem_for(specs: &Result<Vec<EgressSpec>, String>) -> Option<String> {
    specs.as_ref().err().map(|_| {
        "RROUTER_EGRESS_POOL did not parse as an egress pool, which is an object with one \
         \"pool\" array of members holding id and base_url; rrouter starts with no egress \
         proxies; example: {\"pool\":[{\"id\":\"proxy\",\"base_url\":\"http://127.0.0.1:8080\"}]}"
            .to_string()
    })
}

fn specs_from_env() -> Result<Vec<EgressSpec>, String> {
    if let Ok(raw) = std::env::var("RROUTER_EGRESS_POOL") {
        let value: Value =
            serde_json::from_str(&raw).map_err(|error| format!("RROUTER_EGRESS_POOL: {error}"))?;
        return parse_pool(&value);
    }
    let Ok(path) = std::env::var("RROUTER_CONFIG") else {
        return Ok(Vec::new());
    };
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("config file {path}: {error}"))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("config file {path}: {error}"))?;
    match value.get("egress") {
        Some(egress) => parse_pool(egress),
        None => Ok(Vec::new()),
    }
}

fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("json.tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)
}

fn health_url(base_url: &str) -> String {
    let mut root = base_url.trim().trim_end_matches('/');
    if let Some(stripped) = root.strip_suffix("/v1") {
        root = stripped.trim_end_matches('/');
    }
    format!("{root}/health")
}

fn key_capability(body: &Value) -> bool {
    let keys = ["keys", "key_passthrough", "key_forwarding"]
        .iter()
        .find_map(|name| body.get(*name).and_then(Value::as_bool))
        .unwrap_or(false);
    let configured = body
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let targets = body.get("targets").and_then(Value::as_bool).unwrap_or(true);
    keys && targets && configured
}

pub fn is_relay_refusal(status: u16, body: &[u8]) -> bool {
    if !matches!(status, 401 | 403 | 503) {
        return false;
    }
    std::str::from_utf8(body)
        .map(|text| text.contains("edge_relay_"))
        .unwrap_or(false)
}

fn health_facts(body: &Value) -> (Option<String>, Option<String>) {
    let first = |paths: &[&str]| -> Option<String> {
        paths
            .iter()
            .find_map(|path| body.pointer(path).and_then(Value::as_str))
            .map(str::to_string)
            .filter(|value| !value.trim().is_empty())
    };
    let ip = first(&[
        "/egress/0/ip",
        "/egress_ip",
        "/egress/ip",
        "/ip",
        "/address",
    ]);
    let colo = first(&["/egress/0/colo", "/colo", "/region", "/egress/colo"]);
    (ip, colo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_pool_names_the_setting_and_never_echoes_it() {
        let raw = "{\"pool\":[{\"id\":\"a\",\"base_url\":\"http://h:1\",\"secret_ref\":\"pw\"}]}x";
        let broken: Result<Vec<EgressSpec>, String> = Err(format!("RROUTER_EGRESS_POOL: {raw}"));
        let problem = pool_problem_for(&broken).expect("a broken pool warns");
        assert!(problem.contains("RROUTER_EGRESS_POOL"), "{problem}");
        assert!(problem.contains("\"pool\""), "{problem}");
        assert!(problem.contains("http://127.0.0.1:8080"), "{problem}");
        assert!(
            !problem.contains("pw"),
            "the value must not be echoed: {problem}"
        );

        let value: Value =
            serde_json::from_str("{\"pool\":[{\"id\":\"a\",\"base_url\":\"http://h:1\"}]}")
                .expect("json");
        assert_eq!(pool_problem_for(&parse_pool(&value)), None);
    }

    fn lease() -> EgressLease {
        EgressLease {
            id: "edge-a".to_string(),
            base_url: "https://relay.example/v1".to_string(),
            secret: Some("proxy-key".to_string()),
            kind: EgressKind::Worker,
            mode: EgressMode::Passthrough,
        }
    }

    fn member(base_url: &str, trusted: bool) -> Member {
        let mut spec = EgressSpec::blank(EgressKind::Worker);
        spec.id = "m".to_string();
        spec.base_url = base_url.to_string();
        spec.trusted = trusted;
        let mut member = Member::new(spec, None, 0);
        member.keys = true;
        member
    }

    #[test]
    fn relay_headers_carry_target_and_attempt_credential() {
        let headers =
            lease().request_headers("https://api.groq.com/openai/v1", Some("Bearer sk-account"));
        assert_eq!(
            headers.get(header::AUTHORIZATION).unwrap(),
            "Bearer proxy-key"
        );
        assert_eq!(
            headers.get("x-edge-target").unwrap(),
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(headers.get("x-edge-key").unwrap(), "Bearer sk-account");

        let keyless = lease().request_headers("https://api.groq.com/openai/v1", None);
        assert!(keyless.get("x-edge-key").is_none());
        assert_eq!(
            keyless.get(header::AUTHORIZATION).unwrap(),
            "Bearer proxy-key"
        );
    }

    #[test]
    fn key_capability_requires_keys_and_targets() {
        assert!(key_capability(&json!({"keys": true, "targets": true})));
        assert!(
            key_capability(&json!({"keys": true})),
            "older relays omit targets"
        );
        assert!(!key_capability(&json!({"keys": true, "targets": false})));
        assert!(!key_capability(&json!({"keys": false, "targets": true})));
        assert!(!key_capability(&json!({})));
    }

    #[test]
    fn keyed_members_must_be_trusted_and_https() {
        assert!(member("https://relay.example/v1", true).keyed_allowed());
        assert!(!member("https://relay.example/v1", false).keyed_allowed());
        assert!(!member("http://relay.example/v1", true).keyed_allowed());
        assert!(!member("http://127.0.0.1:8080/v1", true).keyed_allowed());
    }

    #[test]
    fn relay_refusals_are_recognized_by_their_type_not_their_status() {
        assert!(is_relay_refusal(
            401,
            br#"{"error":{"type":"edge_relay_unauthorized"}}"#
        ));
        assert!(is_relay_refusal(
            503,
            br#"{"error":{"type":"edge_relay_unconfigured"}}"#
        ));
        assert!(!is_relay_refusal(
            401,
            br#"{"error":{"type":"invalid_api_key"}}"#
        ));
        assert!(!is_relay_refusal(429, b"edge_relay_unauthorized"));
        assert!(!is_relay_refusal(200, b"edge_relay_unauthorized"));
    }

    #[test]
    fn config_and_api_accept_the_trusted_field() {
        let parsed = parse_pool(&json!({"pool": [{
            "id": "cf-a",
            "base_url": "https://relay.example/v1",
            "trusted": true,
        }]}))
        .expect("pool");
        assert!(parsed[0].trusted);
        assert!(serde_json::to_value(&parsed[0]).expect("json")["trusted"] == true);
    }
}
