//! Automatic deployment of the bundled edge relay (`builtin:edge-worker`).
//!
//! The relay source is compiled into the binary from `edge/` — one core plus one ~10-line
//! adapter per platform — so `POST /api/egress/deploy` can push a working relay without
//! the operator cloning anything. Three platforms are deployable through their HTTP APIs
//! (Cloudflare Workers, Vercel, Netlify Edge); Deno, VPS and anything else is
//! "connect an existing URL" only, which is [`PoolApi`]'s onboarding path, not this one.
//!
//! Shape of one deploy:
//!
//! 1. compose the platform artifact from [`relay_source`];
//! 2. create or refresh it through the platform API ([`PlatformApis`] — every base URL is
//!    injectable, which is how the tests run against local mocks and never touch the
//!    network);
//! 3. probe the new deployment's `/health`, which self-reports its *egress* address, and
//!    compare that address with every registered member ([`duplicate_bucket`]) — two
//!    Workers in one account leave from the same IPv6, so "one more script" is not "one
//!    more bucket";
//! 4. register the member through `POST /api/egress` ([`PoolApi::upsert`]), which is the
//!    public admin contract and the only coupling to the egress store.
//!
//! Secrets: the platform token comes from a reference (`env:NAME`, `file:PATH`, or a bare
//! environment variable) resolved by [`resolve_secret_ref`]; the relay's own bearer is
//! generated once and handed to the pool as an inline `secret`, which the pool writes
//! 0600 and reports back only as `secret_ref`. Neither value is ever logged or echoed.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::state::AppState;

/// The `source` every bundled relay declares. Also the token the API accepts for it.
pub const BUILTIN_SOURCE: &str = "builtin:edge-worker";

const RELAY_CORE: &str = include_str!("../../../edge/relay.js");
const ADAPTER_CLOUDFLARE: &str = include_str!("../../../edge/adapters/cloudflare.js");
const ADAPTER_VERCEL: &str = include_str!("../../../edge/adapters/vercel.js");
const ADAPTER_NETLIFY: &str = include_str!("../../../edge/adapters/netlify.js");

/// Cloudflare refuses a script upload without one; dated, not "latest", so a redeploy
/// years later still runs on the semantics the relay was tested against.
const CLOUDFLARE_COMPATIBILITY_DATE: &str = "2024-11-01";
const PLATFORM_TIMEOUT_SECS: u64 = 60;
const HEALTH_TIMEOUT_SECS: u64 = 15;
const MAX_ERROR_BODY: usize = 400;

/// Vercel deployment config: the wire path is `/v1/*`, the function lives at
/// `/api/v1/[...path].js`. `maxDuration` is deliberately not set — its ceiling depends on
/// the plan, and a value the plan rejects fails the whole deploy.
const VERCEL_CONFIG: &str = r#"{
  "rewrites": [
    { "source": "/v1/:path*", "destination": "/api/v1/:path*" },
    { "source": "/health", "destination": "/api/v1/health" }
  ]
}"#;

/// Netlify's edge function path; the function declares its routes in `export const config`.
const NETLIFY_FUNCTION_PATH: &str = "/netlify/edge-functions/relay.js";
/// Vercel's function path (file-based routing).
const VERCEL_FUNCTION_PATH: &str = "api/v1/[...path].js";

// ------------------------------------------------------------------ platform

/// Where a relay can run. Only the first three are deployable through an API; the rest
/// are endpoints an operator already owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayPlatform {
    Cloudflare,
    Vercel,
    Netlify,
    Deno,
    Vps,
    Custom,
}

impl RelayPlatform {
    /// Lenient parse: the dashboard sends `cloudflare`, the egress store calls the same
    /// thing `worker`, and both mean this variant.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cloudflare" | "cf" | "worker" | "workers" => Some(Self::Cloudflare),
            "vercel" => Some(Self::Vercel),
            "netlify" => Some(Self::Netlify),
            "deno" | "deno-deploy" | "denodeploy" => Some(Self::Deno),
            "vps" | "server" | "host" => Some(Self::Vps),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    /// The `deploy.provider` spelling (the platform's own name).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare",
            Self::Vercel => "vercel",
            Self::Netlify => "netlify",
            Self::Deno => "deno",
            Self::Vps => "vps",
            Self::Custom => "custom",
        }
    }

    /// The egress `kind` spelling: Cloudflare is a generic `worker` there, because that
    /// column asks what the endpoint *is*, not which vendor hosts it.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Cloudflare => "worker",
            Self::Vercel => "vercel",
            Self::Netlify => "netlify",
            Self::Deno => "deno",
            Self::Vps => "vps",
            Self::Custom => "custom",
        }
    }

    /// Can RRouter create or refresh this endpoint by itself?
    pub fn deployable(self) -> bool {
        matches!(self, Self::Cloudflare | Self::Vercel | Self::Netlify)
    }
}

/// The composed, deployable artifact for one platform.
pub fn relay_source(platform: RelayPlatform) -> Option<String> {
    let adapter = match platform {
        RelayPlatform::Cloudflare => ADAPTER_CLOUDFLARE,
        RelayPlatform::Vercel => ADAPTER_VERCEL,
        RelayPlatform::Netlify => ADAPTER_NETLIFY,
        _ => return None,
    };
    Some(format!(
        "// {BUILTIN_SOURCE} ({}) — generated from edge/relay.js + edge/adapters/; do not edit.\n{RELAY_CORE}\n{adapter}",
        platform.as_str()
    ))
}

// ------------------------------------------------------------------ secrets

/// A credential that must not appear in a log line, an error body or a `Debug` dump.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// 128 bits of hex — the relay's `PROXY_KEY`. Generated once per egress and reused on
    /// refresh through the pool's `secret_ref`.
    pub fn generate() -> Self {
        Self(Uuid::new_v4().simple().to_string())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(\"***\")")
    }
}

/// Resolve a secret reference without ever echoing the value.
///
/// Accepted forms, the same grammar the egress store uses for `secret_ref`:
/// `env:NAME`, `file:PATH`, and a bare `NAME` read as an environment variable.
pub fn resolve_secret_ref(reference: &str) -> Result<Secret, DeployError> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(DeployError::Secret("empty secret reference".into()));
    }
    let (kind, target) = if let Some(name) = reference.strip_prefix("env:") {
        ("env", name)
    } else if let Some(path) = reference.strip_prefix("file:") {
        ("file", path)
    } else {
        ("env", reference)
    };
    if target.trim().is_empty() {
        return Err(DeployError::Secret(format!(
            "secret reference {reference:?} names nothing"
        )));
    }
    let raw = match kind {
        "env" => std::env::var(target).map_err(|_| {
            DeployError::Secret(format!("env {target:?} is not set (or is not UTF-8)"))
        })?,
        _ => std::fs::read(target)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_err(|error| {
                DeployError::Secret(format!("file {target} cannot be read: {error}"))
            })?,
    };
    let value = raw.trim();
    if value.is_empty() {
        return Err(DeployError::Secret(format!(
            "secret reference {reference:?} resolves to nothing"
        )));
    }
    if value.contains('\n') || value.contains('\r') {
        return Err(DeployError::Secret(format!(
            "secret reference {reference:?} must resolve to a single line"
        )));
    }
    Ok(Secret::new(value))
}

// ------------------------------------------------------------------ errors

/// Why a deploy stopped. Every variant becomes an admin `>=400` with a message the
/// dashboard can show verbatim; a token that lacks scope is never retried silently.
#[derive(Debug)]
pub enum DeployError {
    Config(String),
    Secret(String),
    Auth {
        platform: &'static str,
        status: u16,
        message: String,
    },
    Api {
        platform: &'static str,
        status: u16,
        message: String,
    },
    Transport {
        platform: &'static str,
        message: String,
    },
    Timeout {
        platform: &'static str,
        message: String,
    },
    Pool {
        status: u16,
        message: String,
    },
}

impl DeployError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Config(_) | Self::Secret(_) => 400,
            // A scope problem is the operator's to fix; 403 preserves the platform's
            // refusal, 401 its "not authenticated".
            Self::Auth { status, .. } => {
                if *status == 403 {
                    403
                } else {
                    401
                }
            }
            Self::Api { .. } | Self::Transport { .. } => 502,
            Self::Timeout { .. } => 504,
            Self::Pool { status, .. } => (*status).clamp(400, 599),
        }
    }

    /// Stable machine-readable class for the admin error envelope.
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::Config(_) => "egress_deploy_invalid_request",
            Self::Secret(_) => "egress_deploy_secret",
            Self::Auth { .. } => "egress_deploy_unauthorized",
            Self::Api { .. } => "egress_deploy_platform_error",
            Self::Transport { .. } => "egress_deploy_unreachable",
            Self::Timeout { .. } => "egress_deploy_timeout",
            Self::Pool { .. } => "egress_pool_error",
        }
    }
}

impl fmt::Display for DeployError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) | Self::Secret(message) => f.write_str(message),
            Self::Auth {
                platform,
                status,
                message,
            } => {
                write!(f, "{platform} refused the token (HTTP {status}): {message}")
            }
            Self::Api {
                platform,
                status,
                message,
            } => {
                write!(f, "{platform} returned HTTP {status}: {message}")
            }
            Self::Transport { platform, message } => {
                write!(f, "{platform} is unreachable: {message}")
            }
            Self::Timeout { platform, message } => write!(f, "{platform} timed out: {message}"),
            Self::Pool { status, message } => {
                write!(f, "egress pool returned HTTP {status}: {message}")
            }
        }
    }
}

impl From<DeployError> for Error {
    fn from(error: DeployError) -> Self {
        let platform = match &error {
            DeployError::Auth { platform, .. }
            | DeployError::Api { platform, .. }
            | DeployError::Transport { platform, .. }
            | DeployError::Timeout { platform, .. } => *platform,
            _ => "egress",
        };
        match error.status() {
            401 => Error::Unauthorized(error.to_string()),
            403 => Error::Forbidden {
                code: "egress_platform_scope",
                message: error.to_string(),
            },
            504 => Error::Timeout(error.to_string()),
            400 => Error::BadRequest(error.to_string()),
            status => Error::Upstream {
                provider: platform.to_string(),
                status,
                body: error.to_string(),
                payload: None,
            },
        }
    }
}

// ------------------------------------------------------------------ request body

/// One upstream of a relay's fixed chain; `key` overrides the caller's bearer for that hop.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum UpstreamSpec {
    Url(String),
    Member {
        url: String,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelayUpstream {
    pub url: String,
    pub key: Option<Secret>,
    pub name: Option<String>,
}

impl RelayUpstream {
    fn to_value(&self) -> Value {
        let mut member = Map::new();
        member.insert("url".into(), json!(self.url));
        if let Some(key) = &self.key {
            member.insert("key".into(), json!(key.expose()));
        }
        if let Some(name) = &self.name {
            member.insert("name".into(), json!(name));
        }
        Value::Object(member)
    }
}

/// The `UPSTREAMS` binding the relay parses. Empty chain is legal: the relay then serves
/// only the `x-edge-target` passthrough shape.
pub fn chain_json(upstreams: &[RelayUpstream]) -> String {
    Value::Array(upstreams.iter().map(RelayUpstream::to_value).collect()).to_string()
}

impl From<&UpstreamSpec> for RelayUpstream {
    fn from(spec: &UpstreamSpec) -> Self {
        match spec {
            UpstreamSpec::Url(url) => Self {
                url: url.trim().trim_end_matches('/').to_string(),
                key: None,
                name: None,
            },
            UpstreamSpec::Member { url, key, name } => Self {
                url: url.trim().trim_end_matches('/').to_string(),
                key: key
                    .as_deref()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(Secret::new),
                name: name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string),
            },
        }
    }
}

/// The deploy request both the dashboard and a script send. `token_ref` is the vault
/// reference; `token` is a one-shot inline value for an interactive onboarding.
#[derive(Debug, Deserialize)]
struct DeployRequest {
    #[serde(default, alias = "kind", alias = "platform")]
    provider: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    token_ref: Option<String>,
    #[serde(default)]
    account_ref: Option<String>,
    #[serde(default)]
    platforms: Vec<String>,
    #[serde(default)]
    region_hint: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    max_rps: Option<f64>,
    #[serde(default)]
    max_rpd: Option<u32>,
    #[serde(default)]
    upstreams: Vec<UpstreamSpec>,
    #[serde(default)]
    egress_echo: Option<String>,
    /// `false` pins the relay to `upstreams` and refuses `x-edge-target`.
    #[serde(default)]
    allow_targets: Option<bool>,
}

impl DeployRequest {
    fn platform(&self) -> Result<RelayPlatform, DeployError> {
        let raw = self.provider.as_deref().ok_or_else(|| {
            DeployError::Config("deploy needs provider: cloudflare|vercel|netlify".into())
        })?;
        RelayPlatform::parse(raw)
            .ok_or_else(|| DeployError::Config(format!("unknown deploy provider {raw:?}")))
    }

    fn resolve_token(&self) -> Result<Secret, DeployError> {
        if let Some(reference) = self
            .token_ref
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return resolve_secret_ref(reference);
        }
        if let Some(token) = self
            .token
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Ok(Secret::new(token));
        }
        Err(DeployError::Config(
            "deploy needs token_ref (env:NAME or file:PATH) or an inline token".into(),
        ))
    }
}

// ------------------------------------------------------------------ spec

/// What to deploy, with the credentials already resolved. Built by [`deploy`] from the
/// request body; the tests build it directly.
#[derive(Debug, Clone)]
pub struct DeploySpec {
    /// Egress id; see [`default_id`].
    pub id: String,
    pub platform: RelayPlatform,
    /// Platform API token (account authority — belongs in the vault, not in TOML).
    pub token: Secret,
    pub project: String,
    /// Cloudflare account id, Vercel team, Netlify account slug — platform-dependent.
    pub account_ref: Option<String>,
    pub platforms: Vec<String>,
    pub region_hint: Option<String>,
    /// Vercel region id (`sin1`, `iad1`); ignored by the other platforms.
    pub region: Option<String>,
    pub mode: String,
    pub max_rps: Option<f64>,
    pub max_rpd: Option<u32>,
    pub upstreams: Vec<RelayUpstream>,
    /// The relay's bearer secret (`PROXY_KEY`).
    pub secret: Secret,
    /// Whether the pool needs this secret written; false on a refresh whose `secret_ref`
    /// already resolves.
    pub secret_is_new: bool,
    pub allow_targets: bool,
    pub egress_echo: Option<String>,
}

/// The default egress id for a project: stable across refreshes, readable in the UI.
pub fn default_id(platform: RelayPlatform, project: &str) -> String {
    let slug = slugify(project);
    let slug = if slug.is_empty() { "relay" } else { &slug };
    let id = format!("{}-{}", platform.kind(), slug);
    if id.len() > 64 {
        id[..64].trim_end_matches('-').to_string()
    } else {
        id
    }
}

/// Platform-safe name: lowercase alphanumerics joined by single dashes.
pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-')
        .chars()
        .take(53)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

// ------------------------------------------------------------------ platform clients

/// Every base URL a deploy calls. Production fills these with the vendors' defaults;
/// the tests point them at local mocks, which is why no deploy test touches the network.
#[derive(Debug, Clone)]
pub struct PlatformApis {
    pub cloudflare: String,
    pub vercel: String,
    pub netlify: String,
    /// Public URL template for a Workers script. Real value is
    /// `https://{project}.{subdomain}.workers.dev`; injectable because the workers.dev
    /// hostname cannot be redirected to a mock.
    pub cloudflare_public: String,
}

impl Default for PlatformApis {
    fn default() -> Self {
        Self {
            cloudflare: "https://api.cloudflare.com/client/v4".to_string(),
            vercel: "https://api.vercel.com".to_string(),
            netlify: "https://api.netlify.com".to_string(),
            cloudflare_public: "https://{project}.{subdomain}.workers.dev".to_string(),
        }
    }
}

/// How patiently a deploy waits for a platform to finish propagating.
#[derive(Debug, Clone)]
pub struct PollPolicy {
    pub interval: Duration,
    pub attempts: usize,
    pub health_attempts: usize,
}

impl Default for PollPolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            attempts: 45,
            health_attempts: 3,
        }
    }
}

/// The egress pool's own admin API. Registration goes through it rather than the store,
/// so this module has exactly one coupling to the egress feature: its JSON contract.
#[derive(Debug, Clone)]
pub struct PoolApi {
    http: reqwest::Client,
    base_url: String,
    admin_token: Option<Secret>,
}

impl PoolApi {
    pub fn new(
        http: reqwest::Client,
        base_url: impl Into<String>,
        admin_token: Option<Secret>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            admin_token,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let builder = self
            .http
            .request(method, format!("{}{path}", self.base_url));
        match &self.admin_token {
            Some(token) => builder.bearer_auth(token.expose()),
            None => builder,
        }
    }

    async fn exchange(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<(u16, String), DeployError> {
        let response = request
            .timeout(Duration::from_secs(PLATFORM_TIMEOUT_SECS))
            .send()
            .await
            .map_err(|error| DeployError::Pool {
                status: 502,
                message: error.to_string(),
            })?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        Ok((status, text))
    }

    /// `GET /api/egress/{id}` — `None` when the member does not exist yet.
    pub async fn member(&self, id: &str) -> Result<Option<Value>, DeployError> {
        let (status, body) = self
            .exchange(self.request(reqwest::Method::GET, &format!("/egress/{id}")))
            .await?;
        if status == 404 {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::Pool {
                status,
                message: extract_message(&body),
            });
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| DeployError::Pool {
            status,
            message: format!("member body is not JSON: {error}"),
        })?;
        Ok(Some(value.get("member").cloned().unwrap_or(value)))
    }

    /// `GET /api/egress` — `(id, egress_ip)` for every member, which is all the
    /// duplicate-bucket check needs.
    pub async fn member_ips(&self) -> Result<Vec<(String, Option<String>)>, DeployError> {
        let (status, body) = self
            .exchange(self.request(reqwest::Method::GET, "/egress"))
            .await?;
        if !(200..300).contains(&status) {
            return Err(DeployError::Pool {
                status,
                message: extract_message(&body),
            });
        }
        let value: Value = serde_json::from_str(&body).map_err(|error| DeployError::Pool {
            status,
            message: format!("pool body is not JSON: {error}"),
        })?;
        let members = value
            .get("members")
            .or_else(|| value.get("pool"))
            .or_else(|| value.get("egress"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(members
            .iter()
            .filter_map(|member| {
                let id = member.get("id")?.as_str()?.to_string();
                let ip = member
                    .get("egress_ip")
                    .and_then(Value::as_str)
                    .or_else(|| member.pointer("/health/egress_ip").and_then(Value::as_str))
                    .map(str::to_string);
                Some((id, ip))
            })
            .collect())
    }

    /// `POST /api/egress` — create or upsert by id. Returns the stored member and whether
    /// the row was new.
    pub async fn upsert(&self, body: &Value) -> Result<(Value, bool), DeployError> {
        let (status, text) = self
            .exchange(self.request(reqwest::Method::POST, "/egress").json(body))
            .await?;
        if !(200..300).contains(&status) {
            return Err(DeployError::Pool {
                status,
                message: extract_message(&text),
            });
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| DeployError::Pool {
            status,
            message: format!("upsert body is not JSON: {error}"),
        })?;
        let created = value
            .get("created")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok((value.get("member").cloned().unwrap_or(value), created))
    }

    /// `POST /api/egress/health {"id"}` — ask the pool to re-probe one member so the row
    /// it stores carries this deploy's health. Best effort: a successful deploy must not
    /// be reported as failed because the follow-up probe was refused.
    pub async fn refresh_health(&self, id: &str) {
        let _ = self
            .exchange(
                self.request(reqwest::Method::POST, "/egress/health")
                    .json(&json!({ "id": id })),
            )
            .await;
    }
}

// ------------------------------------------------------------------ health

/// What one `/health` probe observed about a relay.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Probe {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egress_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colo: Option<String>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured: Option<bool>,
    /// The relay honours `x-edge-target` + `x-edge-key`; the dispatcher leases only
    /// members that advertise it, so this is the capability a deploy must report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The liveness URL for an egress base URL (`…/v1` → `…/health`).
pub fn health_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let origin = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    format!("{origin}/health")
}

/// Is this egress address already claimed by another member?
///
/// The single most important guard against vanity scaling: platform egress identity is
/// per account/region, so a second script in the same account reports the same IPv6 and
/// adds no quota. Returns the id of the member that already holds the address.
pub fn duplicate_bucket(ip: Option<&str>, members: &[(String, Option<String>)]) -> Option<String> {
    let ip = ip?.trim();
    if ip.is_empty() {
        return None;
    }
    members
        .iter()
        .find(|(_, other)| other.as_deref().map(str::trim) == Some(ip))
        .map(|(id, _)| id.clone())
}

// ------------------------------------------------------------------ deployer

/// One successful deploy, before the response envelope is built.
#[derive(Debug, Clone)]
pub struct Deployed {
    pub platform: &'static str,
    pub project: String,
    pub base_url: String,
    pub probe: Probe,
    pub duplicate_of: Option<String>,
    pub member: Value,
    pub created: bool,
    pub warning: Option<String>,
}

impl Deployed {
    /// The admin response. `member` is the pool's own row, so the UI does not need a
    /// second round trip to render the deployed egress.
    pub fn body(&self) -> Value {
        json!({
            "deployed": true,
            "platform": self.platform,
            "project": self.project,
            "base_url": self.base_url,
            "created": self.created,
            "duplicate_bucket": self.duplicate_of.is_some(),
            "duplicate_of": self.duplicate_of,
            "health": self.probe,
            "member": self.member,
            "warning": self.warning,
        })
    }
}

/// Drives one deploy end to end.
#[derive(Debug, Clone)]
pub struct Deployer {
    http: reqwest::Client,
    apis: PlatformApis,
    pool: PoolApi,
    poll: PollPolicy,
}

impl Deployer {
    pub fn new(http: reqwest::Client, apis: PlatformApis, pool: PoolApi) -> Self {
        Self {
            http,
            apis,
            pool,
            poll: PollPolicy::default(),
        }
    }

    pub fn with_poll(mut self, poll: PollPolicy) -> Self {
        self.poll = poll;
        self
    }

    /// Deploy (or refresh) the relay, probe it, and register the egress row.
    pub async fn deploy(&self, spec: &DeploySpec) -> Result<Deployed, DeployError> {
        if !spec.platform.deployable() {
            return Err(DeployError::Config(format!(
                "{} cannot be deployed by RRouter; connect its URL as an existing egress instead",
                spec.platform.as_str()
            )));
        }
        let deployment = match spec.platform {
            RelayPlatform::Cloudflare => self.deploy_cloudflare(spec).await?,
            RelayPlatform::Vercel => self.deploy_vercel(spec).await?,
            RelayPlatform::Netlify => self.deploy_netlify(spec).await?,
            _ => unreachable!("checked deployable above"),
        };
        let probe = self.probe_health(&deployment.base_url, &spec.secret).await;
        let members = self.pool.member_ips().await.unwrap_or_default();
        let duplicate_of = duplicate_bucket(probe.egress_ip.as_deref(), &members);
        let body = registration_body(spec, &deployment.base_url, &deployment.project);
        let (member, created) =
            self.pool
                .upsert(&body)
                .await
                .map_err(|error| DeployError::Pool {
                    status: error.status(),
                    message: format!(
                        "the relay is live at {} but registration failed: {error}",
                        deployment.base_url
                    ),
                })?;
        self.pool.refresh_health(&spec.id).await;
        let mut warnings = Vec::new();
        if !probe.ok {
            warnings.push(format!(
                "deployed, but /health did not answer yet: {}",
                probe
                    .error
                    .clone()
                    .unwrap_or_else(|| "unknown error".to_string())
            ));
        }
        if probe.configured == Some(false) {
            warnings.push(
                "the relay reports no PROXY_KEY binding; every /v1 call will be refused".into(),
            );
        }
        let warning = if warnings.is_empty() {
            None
        } else {
            Some(warnings.join("; "))
        };
        Ok(Deployed {
            platform: spec.platform.as_str(),
            project: deployment.project,
            base_url: deployment.base_url,
            probe,
            duplicate_of,
            member,
            created,
            warning,
        })
    }

    /// `GET <origin>/health` with the relay's bearer. Retried while a fresh deployment
    /// propagates; the last failure is reported rather than raised, because a relay that
    /// is deployed but not yet answering is still worth registering.
    pub async fn probe_health(&self, base_url: &str, secret: &Secret) -> Probe {
        let url = health_url(base_url);
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            let started = Instant::now();
            let response = self
                .http
                .get(&url)
                .bearer_auth(secret.expose())
                .header("accept", "application/json")
                .timeout(Duration::from_secs(HEALTH_TIMEOUT_SECS))
                .send()
                .await;
            let latency_ms = started.elapsed().as_millis() as u64;
            match response {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let text = response.text().await.unwrap_or_default();
                    if (200..300).contains(&status) {
                        return parse_probe(&text, status, latency_ms);
                    }
                    let retryable = status == 404 || status >= 500;
                    if retryable && attempt < self.poll.health_attempts {
                        tokio::time::sleep(self.poll.interval).await;
                        continue;
                    }
                    return Probe {
                        ok: false,
                        status: Some(status),
                        latency_ms,
                        error: Some(format!("HTTP {status}: {}", truncate(&text))),
                        ..Probe::default()
                    };
                }
                Err(error) => {
                    if attempt < self.poll.health_attempts {
                        tokio::time::sleep(self.poll.interval).await;
                        continue;
                    }
                    return Probe {
                        ok: false,
                        latency_ms,
                        error: Some(error.to_string()),
                        ..Probe::default()
                    };
                }
            }
        }
    }

    // ---------------------------------------------------------- cloudflare

    async fn deploy_cloudflare(&self, spec: &DeploySpec) -> Result<Deployment, DeployError> {
        const PLATFORM: &str = "cloudflare";
        let account = spec.account_ref.as_deref().ok_or_else(|| {
            DeployError::Config(
                "cloudflare deploy needs account_ref: the account id from the dashboard URL".into(),
            )
        })?;
        let base = self.apis.cloudflare.trim_end_matches('/');
        let scripts = format!("{base}/accounts/{account}/workers/scripts/{}", spec.project);

        // Resolve the workers.dev subdomain first: an unclaimed subdomain means no public
        // URL exists at all, and failing here is cheaper than a deployed orphan script.
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .get(format!("{base}/accounts/{account}/workers/subdomain"))
                    .bearer_auth(spec.token.expose()),
            )
            .await?;
        if status == 404 {
            // Cloudflare answers 404 when the account never claimed a workers.dev
            // subdomain. No public URL can exist, so the deploy stops before uploading an
            // orphan script.
            return Err(DeployError::Config(
                "the Cloudflare account has no workers.dev subdomain; claim one once in                  the dashboard (Workers & Pages → Settings)"
                    .into(),
            ));
        }
        let subdomain_value = json_body(PLATFORM, "workers subdomain", status, &text)?;
        let subdomain = subdomain_value
            .pointer("/result/subdomain")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                DeployError::Config(
                    "the Cloudflare account has no workers.dev subdomain; claim one once in \
                     the dashboard (Workers & Pages → Settings)"
                        .into(),
                )
            })?
            .to_string();

        let mut metadata = Map::new();
        metadata.insert("main_module".into(), json!("worker.js"));
        metadata.insert(
            "compatibility_date".into(),
            json!(CLOUDFLARE_COMPATIBILITY_DATE),
        );
        metadata.insert("observability".into(), json!({ "enabled": true }));
        let mut bindings = vec![
            json!({ "type": "secret_text", "name": "PROXY_KEY", "text": spec.secret.expose() }),
            json!({ "type": "plain_text", "name": "UPSTREAMS", "text": chain_json(&spec.upstreams) }),
            json!({ "type": "plain_text", "name": "ALLOW_TARGETS", "text": if spec.allow_targets { "1" } else { "0" } }),
        ];
        if let Some(echo) = &spec.egress_echo {
            bindings.push(json!({ "type": "plain_text", "name": "EGRESS_ECHO", "text": echo }));
        }
        metadata.insert("bindings".into(), Value::Array(bindings));

        let script =
            relay_source(RelayPlatform::Cloudflare).expect("cloudflare is a deployable platform");
        let boundary = format!("rrouter-{}", Uuid::new_v4().simple());
        let body = multipart(
            &boundary,
            &Value::Object(metadata).to_string(),
            "worker.js",
            &script,
        );
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .put(&scripts)
                    .bearer_auth(spec.token.expose())
                    .header(
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(body),
            )
            .await?;
        let uploaded = json_body(PLATFORM, "workers script upload", status, &text)?;
        if uploaded.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(DeployError::Api {
                platform: PLATFORM,
                status,
                message: extract_message(&text),
            });
        }

        // workers.dev only answers once the route is enabled; a refresh repeats this
        // harmlessly.
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .put(format!("{scripts}/subdomain"))
                    .bearer_auth(spec.token.expose())
                    .json(&json!({ "enabled": true })),
            )
            .await?;
        json_body(PLATFORM, "workers.dev route", status, &text)?;

        let public = self
            .apis
            .cloudflare_public
            .replace("{project}", &spec.project)
            .replace("{subdomain}", &subdomain);
        Ok(Deployment {
            base_url: format!("{}/v1", public.trim_end_matches('/')),
            project: spec.project.clone(),
        })
    }

    // ---------------------------------------------------------- vercel

    async fn deploy_vercel(&self, spec: &DeploySpec) -> Result<Deployment, DeployError> {
        const PLATFORM: &str = "vercel";
        let base = self.apis.vercel.trim_end_matches('/');
        let team = vercel_team_query(spec.account_ref.as_deref());
        let script = relay_source(RelayPlatform::Vercel).expect("vercel is deployable");
        let mut payload = Map::new();
        payload.insert("name".into(), json!(spec.project));
        payload.insert("target".into(), json!("production"));
        payload.insert(
            "files".into(),
            json!([
                { "file": VERCEL_FUNCTION_PATH, "data": script },
                { "file": "vercel.json", "data": VERCEL_CONFIG },
            ]),
        );
        payload.insert(
            "projectSettings".into(),
            json!({
                "framework": null,
                "buildCommand": null,
                "outputDirectory": null,
                "installCommand": null,
            }),
        );
        if let Some(region) = &spec.region {
            payload.insert("regions".into(), json!([region]));
        }

        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .post(format!("{base}/v13/deployments{team}"))
                    .bearer_auth(spec.token.expose())
                    .json(&Value::Object(payload)),
            )
            .await?;
        let created = json_body(PLATFORM, "deployment creation", status, &text)?;
        let id = created
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| DeployError::Api {
                platform: PLATFORM,
                status,
                message: "deployment response has no id".into(),
            })?
            .to_string();
        let mut url = created
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| DeployError::Api {
                platform: PLATFORM,
                status,
                message: "deployment response has no url".into(),
            })?;
        let mut state = created
            .get("readyState")
            .and_then(Value::as_str)
            .unwrap_or("QUEUED")
            .to_string();

        let mut attempt = 0usize;
        while state != "READY" {
            if state == "ERROR" || state == "CANCELED" {
                return Err(DeployError::Api {
                    platform: PLATFORM,
                    status,
                    message: format!("deployment {id} finished in state {state}"),
                });
            }
            attempt += 1;
            if attempt > self.poll.attempts {
                return Err(DeployError::Timeout {
                    platform: PLATFORM,
                    message: format!(
                        "deployment {id} still {state} after {} checks",
                        self.poll.attempts
                    ),
                });
            }
            tokio::time::sleep(self.poll.interval).await;
            let (status, text) = self
                .exchange(
                    PLATFORM,
                    self.http
                        .get(format!("{base}/v13/deployments/{id}{team}"))
                        .bearer_auth(spec.token.expose()),
                )
                .await?;
            let deployment = json_body(PLATFORM, "deployment status", status, &text)?;
            state = deployment
                .get("readyState")
                .and_then(Value::as_str)
                .unwrap_or("QUEUED")
                .to_string();
            if let Some(next) = deployment.get("url").and_then(Value::as_str) {
                url = next.to_string();
            }
        }

        Ok(Deployment {
            base_url: format!("{}/v1", public_url(&url).trim_end_matches('/')),
            project: spec.project.clone(),
        })
    }

    // ---------------------------------------------------------- netlify

    async fn deploy_netlify(&self, spec: &DeploySpec) -> Result<Deployment, DeployError> {
        const PLATFORM: &str = "netlify";
        let base = self.apis.netlify.trim_end_matches('/');
        let site = self.netlify_site(base, spec).await?;
        let site_id = site
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| DeployError::Api {
                platform: PLATFORM,
                status: 200,
                message: "site response has no id".into(),
            })?
            .to_string();

        // API-created sites default to a `hugo` build command and the first deploy then
        // fails before the edge function is considered. An empty command means "nothing to
        // build", which is the truth for this artifact.
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .patch(format!("{base}/api/v1/sites/{site_id}"))
                    .bearer_auth(spec.token.expose())
                    .json(&json!({ "build_settings": { "cmd": "" } })),
            )
            .await?;
        json_body(PLATFORM, "site build settings", status, &text)?;

        let script = relay_source(RelayPlatform::Netlify).expect("netlify is deployable");
        let digest = hex::encode(Sha256::digest(script.as_bytes()));
        let files = json!({ NETLIFY_FUNCTION_PATH: digest });

        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .post(format!("{base}/api/v1/sites/{site_id}/deploys"))
                    .bearer_auth(spec.token.expose())
                    .json(&json!({ "files": files })),
            )
            .await?;
        let deploy = json_body(PLATFORM, "deploy creation", status, &text)?;
        let deploy_id = deploy
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| DeployError::Api {
                platform: PLATFORM,
                status,
                message: "deploy response has no id".into(),
            })?
            .to_string();
        let required: Vec<String> = deploy
            .get("required")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        // Only the digests the deploy named as missing are uploaded; a refresh of an
        // unchanged bundle reuses the already-stored blob.
        if required.iter().any(|needed| needed == &digest) {
            let (status, text) = self
                .exchange(
                    PLATFORM,
                    self.http
                        .put(format!(
                            "{base}/api/v1/deploys/{deploy_id}/files{NETLIFY_FUNCTION_PATH}"
                        ))
                        .bearer_auth(spec.token.expose())
                        .header("content-type", "application/octet-stream")
                        .body(script),
                )
                .await?;
            if !(200..300).contains(&status) {
                return Err(platform_error(PLATFORM, "function upload", status, &text));
            }
        }

        let mut state = deploy
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("preparing")
            .to_string();
        let mut attempt = 0usize;
        while state != "ready" {
            if state == "error" || state == "rejected" {
                return Err(DeployError::Api {
                    platform: PLATFORM,
                    status,
                    message: format!("deploy {deploy_id} finished in state {state}"),
                });
            }
            attempt += 1;
            if attempt > self.poll.attempts {
                return Err(DeployError::Timeout {
                    platform: PLATFORM,
                    message: format!(
                        "deploy {deploy_id} still {state} after {} checks",
                        self.poll.attempts
                    ),
                });
            }
            tokio::time::sleep(self.poll.interval).await;
            let (status, text) = self
                .exchange(
                    PLATFORM,
                    self.http
                        .get(format!("{base}/api/v1/deploys/{deploy_id}"))
                        .bearer_auth(spec.token.expose()),
                )
                .await?;
            let deploy = json_body(PLATFORM, "deploy status", status, &text)?;
            state = deploy
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("preparing")
                .to_string();
        }

        let url = site
            .get("ssl_url")
            .or_else(|| site.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                site.get("default_domain")
                    .and_then(Value::as_str)
                    .map(|domain| format!("https://{domain}"))
            })
            .ok_or_else(|| DeployError::Api {
                platform: PLATFORM,
                status: 200,
                message: "site response has no URL".into(),
            })?;
        Ok(Deployment {
            base_url: format!("{}/v1", public_url(&url).trim_end_matches('/')),
            project: spec.project.clone(),
        })
    }

    /// Find the site by name, or create it. A refresh must reuse the same site so the
    /// hostname (and therefore the egress identity) stays stable.
    async fn netlify_site(&self, base: &str, spec: &DeploySpec) -> Result<Value, DeployError> {
        const PLATFORM: &str = "netlify";
        let mut url = format!("{base}/api/v1/sites?name={}", encode_query(&spec.project));
        if let Some(account) = &spec.account_ref {
            url.push_str(&format!("&account_slug={}", encode_query(account)));
        }
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http.get(url).bearer_auth(spec.token.expose()),
            )
            .await?;
        if (200..300).contains(&status) {
            let sites = json_body(PLATFORM, "site lookup", status, &text)?;
            if let Some(site) = sites.as_array().and_then(|sites| sites.first()) {
                if site.get("id").is_some() {
                    return Ok(site.clone());
                }
            }
        } else if status != 404 {
            return Err(platform_error(PLATFORM, "site lookup", status, &text));
        }

        let mut create = format!("{base}/api/v1/sites");
        if let Some(account) = &spec.account_ref {
            create.push_str(&format!("?account_slug={}", encode_query(account)));
        }
        let (status, text) = self
            .exchange(
                PLATFORM,
                self.http
                    .post(create)
                    .bearer_auth(spec.token.expose())
                    .json(&json!({
                        "name": spec.project,
                        "build_settings": { "cmd": "" },
                    })),
            )
            .await?;
        json_body(PLATFORM, "site creation", status, &text)
    }

    // ---------------------------------------------------------- transport

    async fn exchange(
        &self,
        platform: &'static str,
        request: reqwest::RequestBuilder,
    ) -> Result<(u16, String), DeployError> {
        let response = request
            .timeout(Duration::from_secs(PLATFORM_TIMEOUT_SECS))
            .send()
            .await
            .map_err(|error| DeployError::Transport {
                platform,
                message: error.to_string(),
            })?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        Ok((status, text))
    }
}

/// The public endpoint a platform handed back.
#[derive(Debug, Clone)]
struct Deployment {
    base_url: String,
    project: String,
}

// ------------------------------------------------------------------ helpers

/// The `POST /api/egress` body for a finished deploy.
///
/// Public because it is the exact boundary with the egress store: the deploy tests
/// deserialize it into the store's own `MemberInput`, so a field added here that the pool
/// does not accept fails a test instead of a deploy.
pub fn registration_body(spec: &DeploySpec, base_url: &str, project: &str) -> Value {
    let mut body = Map::new();
    body.insert("id".into(), json!(spec.id));
    body.insert("kind".into(), json!(spec.platform.kind()));
    body.insert("base_url".into(), json!(base_url));
    body.insert("mode".into(), json!(spec.mode));
    body.insert("enabled".into(), json!(true));
    // RRouter created this relay from its own bundled source and holds its secret, so it is
    // trusted by construction - the only way a keyed free account may ride it. A connected
    // third-party relay registers through the UI and keeps the default (false).
    body.insert("trusted".into(), json!(true));
    if spec.secret_is_new {
        // The pool writes this 0600 and reports back only `secret_ref`.
        body.insert("secret".into(), json!(spec.secret.expose()));
    }
    if !spec.platforms.is_empty() {
        body.insert("platforms".into(), json!(spec.platforms));
    }
    if let Some(region) = &spec.region_hint {
        body.insert("region_hint".into(), json!(region));
    }
    if let Some(rps) = spec.max_rps {
        body.insert("max_rps".into(), json!(rps));
    }
    if let Some(rpd) = spec.max_rpd {
        body.insert("max_rpd".into(), json!(rpd));
    }
    let mut deploy = Map::new();
    deploy.insert("provider".into(), json!(spec.platform.as_str()));
    deploy.insert("project".into(), json!(project));
    deploy.insert("source".into(), json!(BUILTIN_SOURCE));
    if let Some(account) = &spec.account_ref {
        deploy.insert("account_ref".into(), json!(account));
    }
    body.insert("deploy".into(), Value::Object(deploy));
    Value::Object(body)
}

fn parse_probe(text: &str, status: u16, latency_ms: u64) -> Probe {
    match serde_json::from_str::<Value>(text) {
        Ok(body) => {
            let egress = body.get("egress").and_then(Value::as_array);
            Probe {
                ok: body.get("ok").and_then(Value::as_bool).unwrap_or(true),
                status: Some(status),
                egress_ip: egress
                    .and_then(|entries| entries.first())
                    .and_then(|entry| entry.get("ip"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                colo: egress
                    .and_then(|entries| entries.first())
                    .and_then(|entry| entry.get("colo"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                latency_ms,
                runtime: body
                    .get("runtime")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                version: body
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                configured: body.get("configured").and_then(Value::as_bool),
                keys: body.get("keys").and_then(Value::as_bool),
                error: body
                    .get("egress_error")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            }
        }
        Err(error) => Probe {
            ok: false,
            status: Some(status),
            latency_ms,
            error: Some(format!("health body is not JSON: {error}")),
            ..Probe::default()
        },
    }
}

fn multipart(boundary: &str, metadata: &str, filename: &str, script: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(script.len() + metadata.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\
             Content-Type: application/json\r\n\r\n{metadata}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{filename}\"; \
             filename=\"{filename}\"\r\nContent-Type: application/javascript+module\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(script.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn json_body(
    platform: &'static str,
    action: &str,
    status: u16,
    text: &str,
) -> Result<Value, DeployError> {
    if !(200..300).contains(&status) {
        return Err(platform_error(platform, action, status, text));
    }
    serde_json::from_str(text).map_err(|error| DeployError::Api {
        platform,
        status,
        message: format!("{action}: response is not JSON: {error}"),
    })
}

fn platform_error(platform: &'static str, action: &str, status: u16, body: &str) -> DeployError {
    let message = format!("{action}: {}", extract_message(body));
    if status == 401 || status == 403 {
        DeployError::Auth {
            platform,
            status,
            message: format!("{message} (the token needs the deploy scope for this platform)"),
        }
    } else {
        DeployError::Api {
            platform,
            status,
            message,
        }
    }
}

/// Pull a human sentence out of a platform error body: Cloudflare's `errors[0].message`,
/// Vercel's `error.message`, Netlify's `message`, or the body itself.
fn extract_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(message) = value
            .pointer("/error/message")
            .or_else(|| value.pointer("/errors/0/message"))
            .or_else(|| value.get("message"))
            .and_then(Value::as_str)
        {
            return truncate(message);
        }
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return truncate(error);
        }
    }
    truncate(body)
}

fn truncate(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_ERROR_BODY {
        text.to_string()
    } else {
        let cut: String = text.chars().take(MAX_ERROR_BODY).collect();
        format!("{cut}…")
    }
}

/// Bare `host[:port]` from a platform becomes `https://`; an explicit scheme is kept, so
/// a self-hosted deployment can report a plain-http URL.
fn public_url(value: &str) -> String {
    let value = value.trim().trim_end_matches('/');
    if value.starts_with("http://") || value.starts_with("https://") {
        value.to_string()
    } else {
        format!("https://{value}")
    }
}

fn vercel_team_query(account_ref: Option<&str>) -> String {
    match account_ref.map(str::trim).filter(|value| !value.is_empty()) {
        Some(team) if team.starts_with("team_") => format!("?teamId={}", encode_query(team)),
        Some(team) => format!("?slug={}", encode_query(team)),
        None => String::new(),
    }
}

fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Base URL of this process's own admin API, used for the registration round trip.
fn admin_base(config: &crate::config::Config) -> String {
    let host = match config.host {
        std::net::IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".to_string(),
        std::net::IpAddr::V6(v6) if v6.is_unspecified() => "[::1]".to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        std::net::IpAddr::V4(v4) => v4.to_string(),
    };
    format!("http://{host}:{}/api", config.port)
}

// ------------------------------------------------------------------ handler

/// `POST /api/egress/deploy` — create or refresh one platform's relay and register it.
pub async fn deploy(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let body = match axum::body::to_bytes(request.into_body(), 512 * 1024).await {
        Ok(body) => body,
        Err(error) => {
            return failure(&DeployError::Config(format!(
                "unreadable request body: {error}"
            )))
        }
    };
    let request: DeployRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            return failure(&DeployError::Config(format!(
                "invalid deploy request: {error}"
            )))
        }
    };
    match run(&state, request).await {
        Ok(deployed) => (StatusCode::OK, axum::Json(deployed.body())).into_response(),
        Err(error) => failure(&error),
    }
}

async fn run(state: &AppState, request: DeployRequest) -> Result<Deployed, DeployError> {
    let platform = request.platform()?;
    if !platform.deployable() {
        return Err(DeployError::Config(format!(
            "{} is not deployable by RRouter; use POST /api/egress/onboard with its URL",
            platform.as_str()
        )));
    }
    let token = request.resolve_token()?;
    let project = slugify(request.project.as_deref().unwrap_or("rrouter-edge"));
    let project = if project.is_empty() {
        "rrouter-edge".to_string()
    } else {
        project
    };
    let id = request
        .id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_id(platform, &project));

    let config = state.config.load();
    let pool = PoolApi::new(
        state.http.clone(),
        admin_base(&config),
        config.admin_token.clone().map(Secret::new),
    );

    // Reuse the relay's existing bearer on refresh so the deployment keeps the secret the
    // pool already distributes to dispatchers; mint one only for a new member.
    let existing = pool.member(&id).await?;
    let (secret, secret_is_new) = match existing
        .as_ref()
        .and_then(|member| member.get("secret_ref"))
        .and_then(Value::as_str)
    {
        Some(reference) => (resolve_secret_ref(reference)?, false),
        None => (Secret::generate(), true),
    };

    let spec = DeploySpec {
        id,
        platform,
        token,
        project,
        account_ref: request
            .account_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        platforms: request.platforms,
        region_hint: request.region_hint,
        region: request.region,
        mode: request.mode.unwrap_or_else(|| "passthrough".to_string()),
        max_rps: request.max_rps,
        max_rpd: request.max_rpd,
        upstreams: request.upstreams.iter().map(RelayUpstream::from).collect(),
        secret,
        secret_is_new,
        allow_targets: request.allow_targets.unwrap_or(true),
        egress_echo: request.egress_echo,
    };
    Deployer::new(state.http.clone(), PlatformApis::default(), pool)
        .deploy(&spec)
        .await
}

fn failure(error: &DeployError) -> Response {
    let message = error.to_string();
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::BAD_GATEWAY);
    (
        status,
        axum::Json(json!({
            "error": {
                "message": message,
                "type": error.type_str(),
                "code": error.status(),
            },
            "message": message,
        })),
    )
        .into_response()
}
