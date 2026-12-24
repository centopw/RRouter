use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rrouter_core::{Error, Result};
use rusqlite::OptionalExtension;
use serde_json::{json, Map, Value};

use crate::guardrail::{Config as GuardrailConfig, Mode as GuardrailMode};
use crate::routes::unknown_field;
use crate::state::AppState;

pub const BRAND_KEYS: &[&str] = &["brand_name", "brand_color", "logo_url", "footer_text"];

static RTK: AtomicBool = AtomicBool::new(true);

static CAVEMAN: AtomicBool = AtomicBool::new(false);

static CAVEMAN_LEVEL: AtomicU8 = AtomicU8::new(1);

static CONTEXT_MODE: AtomicBool = AtomicBool::new(false);

static CONTEXT_MODE_LEVEL: AtomicU8 = AtomicU8::new(rrouter_rtk::ContextLevel::Balanced as u8);

static CAPTURE_BODIES: AtomicBool = AtomicBool::new(false);

static CONTEXT_ANALYTICS: AtomicBool = AtomicBool::new(true);

static DOCTOR_ENABLED: AtomicBool = AtomicBool::new(false);

static DOCTOR_INTERVAL_HOURS: AtomicU64 = AtomicU64::new(24);

static RECORD_ATTEMPTS: AtomicBool = AtomicBool::new(true);

static RECORD_AUDIT: AtomicBool = AtomicBool::new(true);

static GUARDRAIL: RwLock<Option<Arc<GuardrailConfig>>> = RwLock::new(None);

const MAX_GUARDRAIL_URL_CHARS: usize = crate::guardrail::MAX_URL_CHARS;

const UI_KEY: &str = "ui";

pub fn external_guardrail() -> Option<Arc<GuardrailConfig>> {
    GUARDRAIL.read().ok().and_then(|slot| slot.clone())
}

#[derive(Clone, Copy)]
pub enum CapabilityDefault {
    Search,
    Rerank,
    Embeddings,
    Analysis,
}

impl CapabilityDefault {
    const ALL: [Self; 4] = [Self::Search, Self::Rerank, Self::Embeddings, Self::Analysis];

    pub fn key(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Rerank => "rerank",
            Self::Embeddings => "embeddings",
            Self::Analysis => "analysis",
        }
    }

    fn slot(self) -> usize {
        match self {
            Self::Search => 0,
            Self::Rerank => 1,
            Self::Embeddings => 2,
            Self::Analysis => 3,
        }
    }
}

static CAPABILITY_DEFAULTS: RwLock<[Option<String>; 4]> = RwLock::new([None, None, None, None]);

pub fn capability_default(cap: CapabilityDefault) -> Option<String> {
    CAPABILITY_DEFAULTS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())[cap.slot()]
    .clone()
}

pub const MAX_RETENTION_DAYS: usize = 3650;

pub fn rtk() -> bool {
    RTK.load(Ordering::Relaxed)
}

pub fn caveman() -> bool {
    CAVEMAN.load(Ordering::Relaxed)
}

pub fn caveman_level() -> rrouter_caveman::Level {
    match CAVEMAN_LEVEL.load(Ordering::Relaxed) {
        0 => rrouter_caveman::Level::Lite,
        2 => rrouter_caveman::Level::Ultra,
        _ => rrouter_caveman::Level::Full,
    }
}

pub fn context_mode() -> bool {
    CONTEXT_MODE.load(Ordering::Relaxed)
}

pub fn context_mode_level() -> rrouter_rtk::ContextLevel {
    match CONTEXT_MODE_LEVEL.load(Ordering::Relaxed) {
        0 => rrouter_rtk::ContextLevel::Gentle,
        2 => rrouter_rtk::ContextLevel::Aggressive,
        _ => rrouter_rtk::ContextLevel::Balanced,
    }
}

pub fn capture_bodies() -> bool {
    CAPTURE_BODIES.load(Ordering::Relaxed)
}

pub fn context_analytics() -> bool {
    CONTEXT_ANALYTICS.load(Ordering::Relaxed)
}

pub fn doctor_enabled() -> bool {
    DOCTOR_ENABLED.load(Ordering::Relaxed)
}

pub fn doctor_interval_hours() -> u64 {
    DOCTOR_INTERVAL_HOURS.load(Ordering::Relaxed)
}

pub fn record_attempts() -> bool {
    RECORD_ATTEMPTS.load(Ordering::Relaxed)
}

pub fn record_audit() -> bool {
    RECORD_AUDIT.load(Ordering::Relaxed)
}

pub fn defaults() -> Value {
    json!({
        "brand_name": "RRouter",
        "system_logs": false,
        "capture_bodies": false,
        "context_analytics": true,
        "record_attempts": true,
        "record_audit": true,
        "usage_retention_days": 0,
        "attempts_retention_days": null,
        "capture_retention_days": null,
        "audit_retention_days": null,
        "system_log_retention_days": null,
        "capability_defaults": capability_defaults_defaults(),
        "doctor": doctor_defaults(),
        "guardrail_url": null,
        "guardrail_mode": "pre",
        "guardrail_timeout_ms": crate::guardrail::DEFAULT_TIMEOUT_MS,
        "guardrail_fail_open": true,
    })
}

fn compression_defaults() -> Value {
    json!({
        "rtk": true,
        "caveman": false,
        "caveman_level": "full",
        "context_mode": false,
        "context_mode_level": "balanced",
    })
}

fn doctor_defaults() -> Value {
    json!({ "enabled": false, "interval_hours": 24 })
}

fn doctor_of(settings: &Value) -> Value {
    let mut doctor = doctor_defaults();
    let Some(out) = doctor.as_object_mut() else {
        return doctor;
    };
    if let Some(stored) = settings.get("doctor").and_then(Value::as_object) {
        if let Some(enabled) = stored.get("enabled").and_then(Value::as_bool) {
            out.insert("enabled".to_string(), Value::Bool(enabled));
        }
        if let Some(hours) = stored
            .get("interval_hours")
            .and_then(Value::as_i64)
            .filter(|hours| *hours == 0 || (6..=168).contains(hours))
        {
            out.insert("interval_hours".to_string(), Value::from(hours));
        }
    }
    doctor
}

fn merge_doctor(current: Option<&Value>, patch: &Map<String, Value>) -> Value {
    let mut doctor = current.cloned().unwrap_or_else(doctor_defaults);
    let Some(out) = doctor.as_object_mut() else {
        return doctor_defaults();
    };
    for key in ["enabled", "interval_hours"] {
        if let Some(value) = patch.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    doctor
}

fn apply_doctor(settings: &Value) {
    let doctor = doctor_of(settings);
    DOCTOR_ENABLED.store(
        doctor["enabled"].as_bool().unwrap_or(false),
        Ordering::Relaxed,
    );
    DOCTOR_INTERVAL_HOURS.store(
        doctor["interval_hours"].as_u64().unwrap_or(24),
        Ordering::Relaxed,
    );
}

const COMPRESSION_BOOL_KEYS: &[&str] = &["rtk", "caveman", "context_mode"];
const CAVEMAN_LEVEL_KEY: &str = "caveman_level";
const CONTEXT_MODE_LEVEL_KEY: &str = "context_mode_level";

fn compression_of(settings: &Value) -> Value {
    let mut compression = compression_defaults();
    let Some(out) = compression.as_object_mut() else {
        return compression;
    };
    match settings.get("compression") {
        Some(Value::Object(stored)) => {
            for key in COMPRESSION_BOOL_KEYS {
                if let Some(value) = stored.get(*key).and_then(Value::as_bool) {
                    out.insert((*key).to_string(), Value::Bool(value));
                }
            }
            if let Some(level) = stored
                .get(CAVEMAN_LEVEL_KEY)
                .and_then(Value::as_str)
                .and_then(rrouter_caveman::Level::parse)
            {
                out.insert(
                    CAVEMAN_LEVEL_KEY.to_string(),
                    Value::String(level.as_str().to_string()),
                );
            }
            if let Some(level) = stored
                .get(CONTEXT_MODE_LEVEL_KEY)
                .and_then(Value::as_str)
                .and_then(rrouter_rtk::ContextLevel::parse)
            {
                out.insert(
                    CONTEXT_MODE_LEVEL_KEY.to_string(),
                    Value::String(level.as_str().to_string()),
                );
            }
        }
        _ => {
            if let Some(rtk) = settings.get("rtk").and_then(Value::as_bool) {
                out.insert("rtk".to_string(), Value::Bool(rtk));
            }
        }
    }
    compression
}

fn merge_compression(current: Option<&Value>, patch: &Map<String, Value>) -> Value {
    let mut compression = current.cloned().unwrap_or_else(compression_defaults);
    let Some(out) = compression.as_object_mut() else {
        return compression_defaults();
    };
    for key in COMPRESSION_BOOL_KEYS {
        if let Some(value) = patch.get(*key) {
            out.insert((*key).to_string(), value.clone());
        }
    }
    if let Some(value) = patch.get(CAVEMAN_LEVEL_KEY) {
        out.insert(CAVEMAN_LEVEL_KEY.to_string(), value.clone());
    }
    if let Some(value) = patch.get(CONTEXT_MODE_LEVEL_KEY) {
        out.insert(CONTEXT_MODE_LEVEL_KEY.to_string(), value.clone());
    }
    compression
}

fn apply_compression(settings: &Value) {
    let compression = compression_of(settings);
    RTK.store(
        compression["rtk"].as_bool().unwrap_or(true),
        Ordering::Relaxed,
    );
    CAVEMAN.store(
        compression["caveman"].as_bool().unwrap_or(false),
        Ordering::Relaxed,
    );
    let level = compression[CAVEMAN_LEVEL_KEY]
        .as_str()
        .and_then(rrouter_caveman::Level::parse)
        .unwrap_or(rrouter_caveman::Level::Full);
    CAVEMAN_LEVEL.store(level as u8, Ordering::Relaxed);
    CONTEXT_MODE.store(
        compression["context_mode"].as_bool().unwrap_or(false),
        Ordering::Relaxed,
    );
    let context_level = compression[CONTEXT_MODE_LEVEL_KEY]
        .as_str()
        .and_then(rrouter_rtk::ContextLevel::parse)
        .unwrap_or(rrouter_rtk::ContextLevel::Balanced);
    CONTEXT_MODE_LEVEL.store(context_level as u8, Ordering::Relaxed);
}

const MAX_CAPABILITY_DEFAULT_CHARS: usize = 200;

fn capability_defaults_defaults() -> Value {
    json!({ "search": null, "rerank": null, "embeddings": null, "analysis": null })
}

fn is_valid_capability_default(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= MAX_CAPABILITY_DEFAULT_CHARS
}

fn capability_defaults_of(settings: &Value) -> Value {
    let mut out = capability_defaults_defaults();
    let stored = settings
        .get("capability_defaults")
        .and_then(Value::as_object);
    if let (Some(out), Some(stored)) = (out.as_object_mut(), stored) {
        for cap in CapabilityDefault::ALL {
            if let Some(value) = stored
                .get(cap.key())
                .and_then(Value::as_str)
                .filter(|value| is_valid_capability_default(value))
            {
                out.insert(cap.key().to_string(), Value::String(value.to_string()));
            }
        }
    }
    out
}

fn merge_capability_defaults(current: Option<&Value>, patch: &Map<String, Value>) -> Value {
    let mut block = capability_defaults_defaults();
    let Some(out) = block.as_object_mut() else {
        return block;
    };
    if let Some(current) = current.and_then(Value::as_object) {
        for cap in CapabilityDefault::ALL {
            if let Some(value) = current
                .get(cap.key())
                .and_then(Value::as_str)
                .filter(|value| is_valid_capability_default(value))
            {
                out.insert(cap.key().to_string(), Value::String(value.to_string()));
            }
        }
    }
    for cap in CapabilityDefault::ALL {
        if let Some(value) = patch.get(cap.key()) {
            out.insert(cap.key().to_string(), value.clone());
        }
    }
    block
}

fn apply_capability_defaults(settings: &Value) {
    let block = capability_defaults_of(settings);
    let mut slots: [Option<String>; 4] = [None, None, None, None];
    for cap in CapabilityDefault::ALL {
        slots[cap.slot()] = block
            .get(cap.key())
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    *CAPABILITY_DEFAULTS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = slots;
}

fn guardrail_of(settings: &Value) -> Option<GuardrailConfig> {
    let url = settings
        .get("guardrail_url")
        .and_then(Value::as_str)?
        .trim();
    if url.is_empty() {
        return None;
    }
    let mode = settings
        .get("guardrail_mode")
        .and_then(Value::as_str)
        .and_then(GuardrailMode::parse)
        .unwrap_or(GuardrailMode::Pre);
    let timeout_ms = settings
        .get("guardrail_timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(crate::guardrail::DEFAULT_TIMEOUT_MS)
        .clamp(
            crate::guardrail::MIN_TIMEOUT_MS,
            crate::guardrail::MAX_TIMEOUT_MS,
        );
    let fail_open = settings
        .get("guardrail_fail_open")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let secret = settings
        .get("guardrail_secret")
        .and_then(Value::as_str)
        .filter(|secret| !secret.is_empty())
        .map(str::to_string);
    Some(GuardrailConfig {
        url: url.to_string(),
        mode,
        timeout: Duration::from_millis(timeout_ms),
        fail_open,
        secret,
    })
}

fn apply_guardrail(settings: &Value) {
    let config = guardrail_of(settings).map(Arc::new);
    *GUARDRAIL
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = config;
}

pub fn redact_secrets(value: &mut Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let set = object
        .get("guardrail_secret")
        .and_then(Value::as_str)
        .is_some_and(|secret| !secret.is_empty());
    object.remove("guardrail_secret");
    object.insert("guardrail_secret_set".to_string(), Value::Bool(set));
}

pub async fn prime(state: &Arc<AppState>) -> Result<()> {
    let stored = load(state).await?;
    apply_compression(&stored);
    apply_capability_defaults(&stored);
    if stored["doctor"]["enabled"] == true {
        state.store.arm_doctor(crate::now_unix(), false).await?;
    }
    apply_doctor(&stored);
    apply_guardrail(&stored);
    CAPTURE_BODIES.store(
        stored
            .get("capture_bodies")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        Ordering::Relaxed,
    );
    CONTEXT_ANALYTICS.store(
        stored
            .get("context_analytics")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        Ordering::Relaxed,
    );
    RECORD_ATTEMPTS.store(
        stored
            .get("record_attempts")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        Ordering::Relaxed,
    );
    RECORD_AUDIT.store(
        stored
            .get("record_audit")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        Ordering::Relaxed,
    );
    crate::syslog::set_enabled(
        stored
            .get("system_logs")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    );
    Ok(())
}

const TOGGLE_KEYS: &[&str] = &[
    "system_logs",
    "capture_bodies",
    "context_analytics",
    "record_attempts",
    "record_audit",
];

const RETENTION_KEYS: &[&str] = &[
    "usage_retention_days",
    "attempts_retention_days",
    "capture_retention_days",
    "audit_retention_days",
    "system_log_retention_days",
];

const GUARDRAIL_KEYS: &[&str] = &[
    "guardrail_url",
    "guardrail_mode",
    "guardrail_timeout_ms",
    "guardrail_fail_open",
    "guardrail_secret",
];

const BLOCK_KEYS: &[&str] = &["compression", "doctor", "capability_defaults"];

const PANEL_KEYS: &[&str] = &["panels"];

const LEGACY_KEYS: &[&str] = &["rtk"];

const INTERNAL_KEYS: &[&str] = &[
    "guardrail_secret_set",
    "update_check",
    "update_auto_check",
    "update_auto_download",
];

const DOCTOR_KEYS: &[&str] = &["enabled", "interval_hours"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitSource {
    Settings,
    Config,
    Usage,
    Default,
}

impl LimitSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Config => "config",
            Self::Usage => "usage",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub days: usize,
    pub source: LimitSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionLimits {
    pub usage: Limit,
    pub attempts: Limit,
    pub captures: Limit,
    pub audit: Limit,
    pub system_logs: Limit,
}

impl RetentionLimits {
    pub fn fingerprint(&self) -> String {
        format!(
            "{}/{}/{}/{}/{}",
            self.usage.days,
            self.attempts.days,
            self.captures.days,
            self.audit.days,
            self.system_logs.days
        )
    }
}

pub async fn retention_limits(state: &Arc<AppState>) -> Result<RetentionLimits> {
    let stored = match read_blob(state).await? {
        Some(map) => Value::Object(map),
        None => Value::Null,
    };
    limits_of(&stored, state.config.load().usage_retention_days)
}

pub(crate) fn limits_of(stored: &Value, configured_usage_days: usize) -> Result<RetentionLimits> {
    let usage = match days_in_force(stored, "usage_retention_days")? {
        Some(days) => Limit {
            days,
            source: LimitSource::Settings,
        },
        None => Limit {
            days: configured_usage_days.min(MAX_RETENTION_DAYS),
            source: if configured_usage_days > 0 {
                LimitSource::Config
            } else {
                LimitSource::Default
            },
        },
    };
    let inherited = |key: &str| -> Result<Limit> {
        Ok(match days_in_force(stored, key)? {
            Some(days) => Limit {
                days,
                source: LimitSource::Settings,
            },
            None => Limit {
                days: usage.days,
                source: LimitSource::Usage,
            },
        })
    };
    Ok(RetentionLimits {
        usage,
        attempts: inherited("attempts_retention_days")?,
        captures: inherited("capture_retention_days")?,
        audit: inherited("audit_retention_days")?,
        system_logs: match days_in_force(stored, "system_log_retention_days")? {
            Some(days) => Limit {
                days,
                source: LimitSource::Settings,
            },
            None => Limit {
                days: 0,
                source: LimitSource::Default,
            },
        },
    })
}

fn days_in_force(settings: &Value, key: &str) -> Result<Option<usize>> {
    match settings.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(days) if days <= MAX_RETENTION_DAYS as u64 => {
                Ok(Some(usize::try_from(days).unwrap_or(usize::MAX)))
            }
            _ => Err(retention_limit_error(key)),
        },
        Some(_) => Err(retention_limit_error(key)),
    }
}

fn retention_limit_error(key: &str) -> Error {
    Error::Store(format!(
        "settings: {key} must be a whole number of days between 0 and {MAX_RETENTION_DAYS}; nothing was deleted by that limit"
    ))
}

pub async fn load(state: &Arc<AppState>) -> Result<Value> {
    let mut settings = defaults();
    if let Some(stored) = read_blob(state).await? {
        if let Some(base) = settings.as_object_mut() {
            for (k, v) in stored {
                base.insert(k, v);
            }
        }
    }
    let compression = compression_of(&settings);
    if let Some(base) = settings.as_object_mut() {
        base.insert("compression".to_string(), compression);
    }
    let capability_defaults = capability_defaults_of(&settings);
    if let Some(base) = settings.as_object_mut() {
        base.insert("capability_defaults".to_string(), capability_defaults);
    }
    let doctor = doctor_of(&settings);
    if let Some(base) = settings.as_object_mut() {
        base.insert("doctor".to_string(), doctor);
    }
    Ok(settings)
}

pub async fn merge(state: &Arc<AppState>, patch: Value) -> Result<Value> {
    let Value::Object(patch) = patch else {
        return Err(Error::BadRequest("settings must be a JSON object".into()));
    };
    let mut current = read_blob(state).await?.unwrap_or_default();
    refuse_unknown_names(&patch, &current)?;
    validate(&patch)?;
    let was_enabled = doctor_of(&Value::Object(current.clone()))["enabled"] == true;
    if let Some(patch_compression) = patch.get("compression") {
        let Value::Object(patch_compression) = patch_compression else {
            return Err(Error::BadRequest("compression must be an object".into()));
        };
        let compression = merge_compression(current.get("compression"), patch_compression);
        current.insert("compression".to_string(), compression);
    }
    if let Some(patch_doctor) = patch.get("doctor") {
        let Value::Object(patch_doctor) = patch_doctor else {
            return Err(Error::BadRequest("doctor must be an object".into()));
        };
        let doctor = merge_doctor(current.get("doctor"), patch_doctor);
        current.insert("doctor".to_string(), doctor);
    }
    if let Some(patch_defaults) = patch.get("capability_defaults") {
        let Value::Object(patch_defaults) = patch_defaults else {
            return Err(Error::BadRequest(
                "capability_defaults must be an object".into(),
            ));
        };
        let defaults =
            merge_capability_defaults(current.get("capability_defaults"), patch_defaults);
        current.insert("capability_defaults".to_string(), defaults);
    }
    let retention_changed = RETENTION_KEYS.iter().any(|key| patch.contains_key(*key));
    for (k, v) in patch {
        if k == "compression"
            || k == "capability_defaults"
            || k == "doctor"
            || k == "guardrail_secret_set"
        {
            continue;
        }
        current.insert(k, v);
    }
    let stored = Value::Object(current);
    write_blob(state, &stored).await?;
    let merged = load(state).await?;
    if !was_enabled && merged["doctor"]["enabled"] == true {
        state.store.arm_doctor(crate::now_unix(), true).await?;
    }
    apply_compression(&merged);
    apply_guardrail(&merged);
    apply_capability_defaults(&merged);
    apply_doctor(&merged);
    if let Some(capture) = merged.get("capture_bodies").and_then(Value::as_bool) {
        CAPTURE_BODIES.store(capture, Ordering::Relaxed);
    }
    if let Some(analytics) = merged.get("context_analytics").and_then(Value::as_bool) {
        CONTEXT_ANALYTICS.store(analytics, Ordering::Relaxed);
    }
    if let Some(logs) = merged.get("system_logs").and_then(Value::as_bool) {
        crate::syslog::set_enabled(logs);
    }
    if let Some(on) = merged.get("record_attempts").and_then(Value::as_bool) {
        RECORD_ATTEMPTS.store(on, Ordering::Relaxed);
    }
    if let Some(on) = merged.get("record_audit").and_then(Value::as_bool) {
        RECORD_AUDIT.store(on, Ordering::Relaxed);
    }
    crate::doctor::wake();
    if retention_changed {
        state.retention.wake();
    }
    Ok(merged)
}

fn refuse_unknown_names(patch: &Map<String, Value>, stored: &Map<String, Value>) -> Result<()> {
    let capability: Vec<&str> = CapabilityDefault::ALL.iter().map(|cap| cap.key()).collect();
    let mut compression: Vec<&str> = COMPRESSION_BOOL_KEYS.to_vec();
    compression.push(CAVEMAN_LEVEL_KEY);
    compression.push(CONTEXT_MODE_LEVEL_KEY);
    refuse_unknown_at(
        &Value::Object(patch.clone()),
        Some(stored),
        "",
        &[
            BRAND_KEYS,
            TOGGLE_KEYS,
            RETENTION_KEYS,
            GUARDRAIL_KEYS,
            BLOCK_KEYS,
            PANEL_KEYS,
            LEGACY_KEYS,
        ],
        &[INTERNAL_KEYS],
    )?;
    for (block, label, shown) in [
        ("compression", "compression.", compression.as_slice()),
        ("doctor", "doctor.", DOCTOR_KEYS),
        (
            "capability_defaults",
            "capability_defaults.",
            capability.as_slice(),
        ),
        ("rtk", "compression.", compression.as_slice()),
    ] {
        let Some(value) = patch.get(block) else {
            continue;
        };
        refuse_unknown_at(
            value,
            stored.get(block).and_then(Value::as_object),
            label,
            &[shown],
            &[],
        )?;
    }
    Ok(())
}

fn refuse_unknown_at(
    object: &Value,
    stored: Option<&Map<String, Value>>,
    label: &str,
    shown: &[&[&str]],
    silent: &[&[&str]],
) -> Result<()> {
    let kept: Vec<&str> = stored
        .map(|stored| stored.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut accepted: Vec<&[&str]> = shown.to_vec();
    accepted.extend_from_slice(silent);
    accepted.push(&kept);
    let Some(field) = unknown_field(object, &accepted) else {
        return Ok(());
    };
    let names: Vec<String> = shown
        .iter()
        .flat_map(|group| group.iter())
        .map(|name| format!("{label}{name}"))
        .collect();
    Err(Error::BadRequest(format!(
        "{label}{field} is not a setting name; nothing was saved. Accepted: {}",
        names.join(", ")
    )))
}

fn validate(patch: &Map<String, Value>) -> Result<()> {
    for key in TOGGLE_KEYS {
        match patch.get(*key) {
            None | Some(Value::Bool(_)) => {}
            Some(_) => {
                return Err(Error::BadRequest(format!("{key} must be true or false")));
            }
        }
    }
    for key in RETENTION_KEYS {
        match patch.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::Number(n)) => {
                let days = n.as_u64().filter(|days| *days <= MAX_RETENTION_DAYS as u64);
                if days.is_none() {
                    return Err(Error::BadRequest(format!(
                        "{key} must be a whole number of days between 0 and {MAX_RETENTION_DAYS}"
                    )));
                }
            }
            Some(_) => {
                return Err(Error::BadRequest(format!(
                    "{key} must be a whole number of days between 0 and {MAX_RETENTION_DAYS}, or null"
                )));
            }
        }
    }
    if let Some(compression) = patch.get("compression") {
        let Value::Object(compression) = compression else {
            return Err(Error::BadRequest("compression must be an object".into()));
        };
        for key in COMPRESSION_BOOL_KEYS {
            match compression.get(*key) {
                None | Some(Value::Bool(_)) => {}
                Some(_) => {
                    return Err(Error::BadRequest(format!(
                        "compression.{key} must be true or false"
                    )));
                }
            }
        }
        match compression.get(CAVEMAN_LEVEL_KEY) {
            None => {}
            Some(Value::String(level)) if rrouter_caveman::Level::parse(level).is_some() => {}
            Some(_) => {
                return Err(Error::BadRequest(
                    "compression.caveman_level must be one of lite, full, ultra".into(),
                ));
            }
        }
        match compression.get(CONTEXT_MODE_LEVEL_KEY) {
            None => {}
            Some(Value::String(level)) if rrouter_rtk::ContextLevel::parse(level).is_some() => {}
            Some(_) => {
                return Err(Error::BadRequest(
                    "compression.context_mode_level must be one of gentle, balanced, aggressive"
                        .into(),
                ));
            }
        }
    }
    if let Some(doctor) = patch.get("doctor") {
        let Value::Object(doctor) = doctor else {
            return Err(Error::BadRequest("doctor must be an object".into()));
        };
        match doctor.get("enabled") {
            None | Some(Value::Bool(_)) => {}
            Some(_) => {
                return Err(Error::BadRequest(
                    "doctor.enabled must be true or false".into(),
                ));
            }
        }
        if let Some(value) = doctor.get("interval_hours") {
            let valid = value
                .as_i64()
                .is_some_and(|hours| hours == 0 || (6..=168).contains(&hours));
            if !valid {
                return Err(Error::BadRequest(
                    "doctor.interval_hours must be 0 or between 6 and 168".into(),
                ));
            }
        }
    }
    if let Some(defaults) = patch.get("capability_defaults") {
        let Value::Object(defaults) = defaults else {
            return Err(Error::BadRequest(
                "capability_defaults must be an object".into(),
            ));
        };
        for cap in CapabilityDefault::ALL {
            match defaults.get(cap.key()) {
                None | Some(Value::Null) => {}
                Some(Value::String(value)) if is_valid_capability_default(value) => {}
                Some(_) => {
                    return Err(Error::BadRequest(format!(
                        "capability_defaults.{} must be null or a trimmed provider/model reference of 1-{MAX_CAPABILITY_DEFAULT_CHARS} characters",
                        cap.key()
                    )));
                }
            }
        }
    }
    validate_guardrail(patch)?;
    Ok(())
}

fn validate_guardrail(patch: &Map<String, Value>) -> Result<()> {
    if let Some(value) = patch.get("guardrail_url") {
        match value {
            Value::Null => {}
            Value::String(url) => {
                let url = url.trim();
                let parsed = reqwest::Url::parse(url).ok();
                let usable = parsed.as_ref().is_some_and(|u| {
                    matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                });
                if !usable
                    || url.chars().count() > MAX_GUARDRAIL_URL_CHARS
                    || url.chars().any(char::is_whitespace)
                {
                    return Err(Error::BadRequest(
                        "guardrail_url must be an http or https URL without whitespace, or null"
                            .into(),
                    ));
                }
            }
            _ => {
                return Err(Error::BadRequest(
                    "guardrail_url must be an http or https URL, or null".into(),
                ));
            }
        }
    }
    if let Some(value) = patch.get("guardrail_mode") {
        match value {
            Value::String(mode) if GuardrailMode::parse(mode).is_some() => {}
            _ => {
                return Err(Error::BadRequest(
                    "guardrail_mode must be one of pre, post, both".into(),
                ));
            }
        }
    }
    if let Some(value) = patch.get("guardrail_timeout_ms") {
        let valid = value.as_u64().is_some_and(|ms| {
            (crate::guardrail::MIN_TIMEOUT_MS..=crate::guardrail::MAX_TIMEOUT_MS).contains(&ms)
        });
        if !valid {
            return Err(Error::BadRequest(format!(
                "guardrail_timeout_ms must be a whole number of milliseconds between {} and {}",
                crate::guardrail::MIN_TIMEOUT_MS,
                crate::guardrail::MAX_TIMEOUT_MS
            )));
        }
    }
    if let Some(value) = patch.get("guardrail_fail_open") {
        if !value.is_boolean() {
            return Err(Error::BadRequest(
                "guardrail_fail_open must be true or false".into(),
            ));
        }
    }
    if let Some(value) = patch.get("guardrail_secret") {
        match value {
            Value::Null => {}
            Value::String(secret) => {
                if secret.trim().is_empty() || secret.chars().any(char::is_control) {
                    return Err(Error::BadRequest(
                        "guardrail_secret must be a non-empty header value without control characters, or null to clear it"
                            .into(),
                    ));
                }
                if secret.chars().count() > crate::guardrail::MAX_SECRET_CHARS {
                    return Err(Error::BadRequest(format!(
                        "guardrail_secret is limited to {} characters",
                        crate::guardrail::MAX_SECRET_CHARS
                    )));
                }
            }
            _ => {
                return Err(Error::BadRequest(
                    "guardrail_secret must be a string, or null to clear it".into(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn ui_settings(state: &Arc<AppState>) -> Result<Value> {
    let stored = load(state).await?;
    let brand = brand_of(&stored);
    let panels = stored
        .get("panels")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let compression = stored
        .get("compression")
        .cloned()
        .unwrap_or_else(compression_defaults);
    Ok(json!({ "brand": brand, "panels": panels, "compression": compression }))
}

pub fn brand_of(settings: &Value) -> Value {
    let mut brand = json!({ "brand_name": "RRouter", "brand_color": "#7c5cff" });
    let Some(obj) = brand.as_object_mut() else {
        return brand;
    };
    for key in BRAND_KEYS {
        if let Some(v) = settings.get(*key) {
            obj.insert((*key).to_string(), v.clone());
        }
    }
    brand
}

fn settings_path(state: &AppState) -> std::path::PathBuf {
    state.config.load().data_dir.join("settings.db")
}

fn open(state: &AppState) -> Result<rusqlite::Connection> {
    let data_dir = state.config.load().data_dir.clone();
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        return Err(Error::Store(format!("create data dir: {e}")));
    }
    let conn = rusqlite::Connection::open(settings_path(state))
        .map_err(|e| Error::Store(format!("open settings db: {e}")))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .map_err(|e| Error::Store(format!("migrate settings: {e}")))?;
    Ok(conn)
}

pub async fn read_store_value(state: &Arc<AppState>, key: &str) -> Result<Option<String>> {
    if state.store.is_postgres() {
        return state.store.get_kv_setting(key).await;
    }
    let state = Arc::clone(state);
    let key = key.to_string();
    tokio::task::spawn_blocking(move || {
        let conn = open(&state)?;
        conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| Error::Store(format!("read settings: {e}")))
    })
    .await
    .map_err(|e| Error::Store(format!("settings task: {e}")))?
}

pub async fn write_store_value(state: &Arc<AppState>, key: &str, raw: &str) -> Result<()> {
    if state.store.is_postgres() {
        return state.store.set_kv_setting(key, raw).await;
    }
    let state = Arc::clone(state);
    let key = key.to_string();
    let raw = raw.to_string();
    tokio::task::spawn_blocking(move || {
        let conn = open(&state)?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, raw],
        )
        .map_err(|e| Error::Store(format!("write settings: {e}")))?;
        Ok(())
    })
    .await
    .map_err(|e| Error::Store(format!("settings task: {e}")))?
}

async fn read_blob(state: &Arc<AppState>) -> Result<Option<Map<String, Value>>> {
    let Some(raw) = read_store_value(state, UI_KEY).await? else {
        return Ok(None);
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(_) => Err(Error::Store(
            "settings: the stored settings must be a JSON object".to_string(),
        )),
        Err(e) => Err(Error::Store(format!(
            "settings: the stored settings are not valid JSON: {e}"
        ))),
    }
}

async fn write_blob(state: &Arc<AppState>, value: &Value) -> Result<()> {
    write_store_value(state, UI_KEY, &serde_json::to_string(value)?).await
}

#[cfg(test)]
mod tests {
    use super::CapabilityDefault::{Analysis, Embeddings, Rerank, Search};
    use super::*;

    #[test]
    fn brand_defaults_and_overrides() {
        let brand = brand_of(&json!({"brand_name": "Acme AI", "brand_color": "#000", "junk": 1}));
        assert_eq!(brand["brand_name"], "Acme AI");
        assert_eq!(brand["brand_color"], "#000");
        assert_eq!(brand["footer_text"], Value::Null);
        assert!(brand.get("junk").is_none());
    }

    #[test]
    fn retention_patches_are_validated() {
        let ok = serde_json::json!({"usage_retention_days": 30, "audit_retention_days": null});
        assert!(validate(ok.as_object().expect("object")).is_ok());

        let negative = serde_json::json!({"usage_retention_days": -1});
        assert!(validate(negative.as_object().expect("object")).is_err());

        let past_ceiling = serde_json::json!({"capture_retention_days": MAX_RETENTION_DAYS + 1});
        assert!(validate(past_ceiling.as_object().expect("object")).is_err());

        let stringy = serde_json::json!({"audit_retention_days": "never"});
        assert!(validate(stringy.as_object().expect("object")).is_err());

        let wrong_toggle = serde_json::json!({"record_attempts": 1});
        assert!(validate(wrong_toggle.as_object().expect("object")).is_err());
    }

    fn map_of(value: serde_json::Value) -> Map<String, Value> {
        value.as_object().cloned().expect("a JSON object")
    }

    #[test]
    fn an_unknown_settings_name_is_refused_with_the_accepted_ones() {
        let error = refuse_unknown_names(&map_of(json!({"captur_bodies": true})), &Map::new())
            .expect_err("a misspelled name must be refused");
        let message = error.to_string();
        assert!(
            message.contains("captur_bodies is not a setting name"),
            "{message}"
        );
        assert!(message.contains("nothing was saved"), "{message}");
        assert!(message.contains("capture_bodies"), "{message}");
        assert!(
            !message.contains("true"),
            "no value may be echoed: {message}"
        );
    }

    #[test]
    fn a_nested_block_refuses_unknown_names_by_their_path() {
        for (patch, path) in [
            (
                json!({"compression": {"enabld": true}}),
                "compression.enabld",
            ),
            (json!({"doctor": {"enabld": true}}), "doctor.enabld"),
            (
                json!({"capability_defaults": {"analysys": "openai/gpt-4.1"}}),
                "capability_defaults.analysys",
            ),
            (json!({"rtk": {"enabld": true}}), "compression.enabld"),
        ] {
            let error = refuse_unknown_names(&map_of(patch.clone()), &Map::new())
                .expect_err("an unknown nested name must be refused");
            assert!(error.to_string().contains(path), "{patch}: {error}");
        }
    }

    #[test]
    fn a_name_that_is_already_stored_is_accepted_so_old_settings_round_trip() {
        let stored = map_of(json!({
            "captur_bodies": true,
            "junk_legacy": 1,
            "compression": {"enabld": true},
            "doctor": {"enabld": true},
            "capability_defaults": {"analysys": "openai/gpt-4.1"},
            "rtk": {"enabld": true},
        }));
        let patch = stored.clone();
        assert!(refuse_unknown_names(&patch, &stored).is_ok());
    }

    #[test]
    fn every_name_the_dashboard_and_the_scripts_send_is_accepted() {
        let patch = map_of(json!({
            "brand_name": "RRouter",
            "brand_color": "#000",
            "logo_url": null,
            "footer_text": null,
            "capture_bodies": true,
            "context_analytics": true,
            "record_attempts": true,
            "record_audit": true,
            "system_logs": false,
            "usage_retention_days": 30,
            "attempts_retention_days": null,
            "capture_retention_days": null,
            "audit_retention_days": null,
            "system_log_retention_days": null,
            "guardrail_url": null,
            "guardrail_mode": "pre",
            "guardrail_timeout_ms": 1500,
            "guardrail_fail_open": true,
            "guardrail_secret": null,
            "compression": {
                "rtk": false,
                "caveman": true,
                "caveman_level": "full",
                "context_mode": true,
                "context_mode_level": "balanced",
            },
            "doctor": {"enabled": true, "interval_hours": 24},
            "capability_defaults": {
                "search": null,
                "rerank": null,
                "embeddings": null,
                "analysis": "openai/gpt-4.1",
            },
            "panels": [{"id": "acme-audit", "title": "Audit", "url": "/ext/audit.html", "order": 15}],
            "rtk": false,
            "update_check": {"checked_at": 1},
            "update_auto_check": true,
            "update_auto_download": false,
        }));
        assert!(refuse_unknown_names(&patch, &Map::new()).is_ok());
        assert!(validate(&patch).is_ok());
    }

    #[test]
    fn a_get_reply_can_be_sent_straight_back() {
        let mut view = defaults();
        view["compression"] = compression_defaults();
        view["guardrail_secret_set"] = json!(false);
        let patch = map_of(view);
        assert!(refuse_unknown_names(&patch, &Map::new()).is_ok());
        assert!(validate(&patch).is_ok());
    }

    #[test]
    fn limits_name_their_source() {
        let configured = limits_of(&Value::Null, 30).expect("config limits");
        assert_eq!(
            configured.usage,
            Limit {
                days: 30,
                source: LimitSource::Config
            }
        );
        assert_eq!(
            configured.attempts,
            Limit {
                days: 30,
                source: LimitSource::Usage
            }
        );
        assert_eq!(
            configured.system_logs,
            Limit {
                days: 0,
                source: LimitSource::Default
            }
        );

        let stored = json!({"usage_retention_days": 7, "attempts_retention_days": 3});
        let overridden = limits_of(&stored, 30).expect("stored limits");
        assert_eq!(
            overridden.usage,
            Limit {
                days: 7,
                source: LimitSource::Settings
            }
        );
        assert_eq!(
            overridden.attempts,
            Limit {
                days: 3,
                source: LimitSource::Settings
            }
        );
        assert_eq!(
            overridden.captures,
            Limit {
                days: 7,
                source: LimitSource::Usage
            }
        );
        assert_eq!(
            overridden.audit,
            Limit {
                days: 7,
                source: LimitSource::Usage
            }
        );

        let unset = limits_of(&json!({"usage_retention_days": null}), 0).expect("null inherits");
        assert_eq!(
            unset.usage,
            Limit {
                days: 0,
                source: LimitSource::Default
            }
        );
        assert_eq!(
            unset.audit,
            Limit {
                days: 0,
                source: LimitSource::Usage
            }
        );
        assert_eq!(
            limits_of(&json!({"usage_retention_days": 0}), 30)
                .expect("zero is a limit")
                .usage,
            Limit {
                days: 0,
                source: LimitSource::Settings
            }
        );
    }

    #[test]
    fn malformed_limits_fail_closed() {
        for stored in [
            json!({"usage_retention_days": "never"}),
            json!({"audit_retention_days": -1}),
            json!({"capture_retention_days": 1.5}),
            json!({"attempts_retention_days": MAX_RETENTION_DAYS + 1}),
            json!({"system_log_retention_days": [30]}),
        ] {
            let error = limits_of(&stored, 30).expect_err("a malformed limit must not resolve");
            assert!(
                error.to_string().contains("whole number of days"),
                "{stored}: {error}"
            );
        }
    }

    #[test]
    fn the_fingerprint_moves_only_with_the_limits() {
        let thirty = limits_of(&json!({"usage_retention_days": 30}), 0).expect("limits");
        let ten = limits_of(&json!({"usage_retention_days": 10}), 0).expect("limits");
        assert_ne!(thirty.fingerprint(), ten.fingerprint());
        assert_eq!(
            thirty.fingerprint(),
            limits_of(
                &json!({"usage_retention_days": 30, "system_logs": true}),
                90
            )
            .expect("limits")
            .fingerprint()
        );
    }

    #[test]
    fn capture_is_off_by_default() {
        assert_eq!(defaults()["capture_bodies"], json!(false));
        assert!(!capture_bodies());
    }

    #[test]
    fn context_analytics_is_on_by_default() {
        assert_eq!(defaults()["context_analytics"], json!(true));
        assert!(context_analytics());
    }

    #[test]
    fn compression_resolves_defaults_and_legacy_rtk() {
        assert!(defaults().get("rtk").is_none());
        assert!(defaults().get("compression").is_none());

        let expected_defaults = json!({
            "rtk": true,
            "caveman": false,
            "caveman_level": "full",
            "context_mode": false,
            "context_mode_level": "balanced",
        });
        assert_eq!(compression_of(&json!({})), expected_defaults);
        assert_eq!(compression_of(&json!({"rtk": false}))["rtk"], json!(false));
        let both = compression_of(&json!({
            "rtk": false,
            "compression": {"caveman": true, "context_mode": true, "context_mode_level": "gentle"}
        }));
        assert_eq!(both["rtk"], json!(true));
        assert_eq!(both["caveman"], json!(true));
        assert_eq!(both["caveman_level"], json!("full"));
        assert_eq!(both["context_mode"], json!(true));
        assert_eq!(both["context_mode_level"], json!("gentle"));
        assert_eq!(
            compression_of(&json!({"compression": 7})),
            expected_defaults
        );
    }

    #[test]
    fn compression_patches_are_validated_and_deep_merged() {
        for ok in [
            json!({"compression": {"caveman": true}}),
            json!({"compression": {"caveman_level": "ultra"}}),
            json!({"compression": {"context_mode": true}}),
            json!({"compression": {"context_mode_level": "gentle"}}),
            json!({"compression": {"context_mode_level": "balanced"}}),
            json!({"compression": {"context_mode_level": "aggressive"}}),
            json!({"compression": {"unknown": 1}}),
        ] {
            assert!(validate(ok.as_object().expect("object")).is_ok(), "{ok}");
        }
        for bad in [
            json!({"compression": true}),
            json!({"compression": {"caveman": 1}}),
            json!({"compression": {"rtk": "yes"}}),
            json!({"compression": {"caveman_level": "max"}}),
            json!({"compression": {"caveman_level": 3}}),
            json!({"compression": {"context_mode": 1}}),
            json!({"compression": {"context_mode": "yes"}}),
            json!({"compression": {"context_mode": null}}),
            json!({"compression": {"context_mode_level": "max"}}),
            json!({"compression": {"context_mode_level": "Balanced"}}),
            json!({"compression": {"context_mode_level": 3}}),
            json!({"compression": {"context_mode_level": null}}),
        ] {
            assert!(validate(bad.as_object().expect("object")).is_err(), "{bad}");
        }

        let err = validate(
            json!({"compression": {"context_mode": "on"}})
                .as_object()
                .expect("object"),
        )
        .expect_err("non-bool context_mode");
        assert!(
            err.to_string()
                .contains("compression.context_mode must be true or false"),
            "{err}"
        );

        let err = validate(
            json!({"compression": {"context_mode_level": "ultra"}})
                .as_object()
                .expect("object"),
        )
        .expect_err("bad context_mode_level");
        assert!(
            err.to_string().contains(
                "compression.context_mode_level must be one of gentle, balanced, aggressive"
            ),
            "{err}"
        );

        let current = compression_of(&json!({}));
        let patch = json!({"caveman": true});
        assert_eq!(
            merge_compression(Some(&current), patch.as_object().expect("object")),
            json!({
                "rtk": true,
                "caveman": true,
                "caveman_level": "full",
                "context_mode": false,
                "context_mode_level": "balanced",
            })
        );
        let patch = json!({"caveman_level": "lite", "context_mode": true, "junk": 3});
        let merged = merge_compression(Some(&current), patch.as_object().expect("object"));
        assert_eq!(
            merged,
            json!({
                "rtk": true,
                "caveman": false,
                "caveman_level": "lite",
                "context_mode": true,
                "context_mode_level": "balanced",
            })
        );
        let patch = json!({"context_mode_level": "aggressive"});
        let merged = merge_compression(Some(&merged), patch.as_object().expect("object"));
        assert_eq!(
            merged,
            json!({
                "rtk": true,
                "caveman": false,
                "caveman_level": "lite",
                "context_mode": true,
                "context_mode_level": "aggressive",
            })
        );

        apply_compression(&json!({"compression": merged}));
        assert!(context_mode());
        assert_eq!(context_mode_level(), rrouter_rtk::ContextLevel::Aggressive);
        apply_compression(&json!({}));
        assert!(!context_mode());
        assert_eq!(context_mode_level(), rrouter_rtk::ContextLevel::Balanced);
    }

    #[test]
    fn capability_defaults_are_present_null_and_validated() {
        assert_eq!(
            defaults()["capability_defaults"],
            json!({"search": null, "rerank": null, "embeddings": null, "analysis": null})
        );
        for ok in [
            json!({"capability_defaults": {"search": "claude"}}),
            json!({"capability_defaults": {"rerank": "cohere/rerank-v3.5"}}),
            json!({"capability_defaults": {"embeddings": null, "unknown": 1}}),
            json!({"capability_defaults": {"analysis": "openai/gpt-4.1"}}),
            json!({"capability_defaults": {"analysis": null}}),
            json!({"capability_defaults": {}}),
        ] {
            assert!(validate(ok.as_object().expect("object")).is_ok(), "{ok}");
        }
        let over = "x".repeat(MAX_CAPABILITY_DEFAULT_CHARS + 1);
        for bad in [
            json!({"capability_defaults": "claude"}),
            json!({"capability_defaults": {"search": 7}}),
            json!({"capability_defaults": {"search": ""}}),
            json!({"capability_defaults": {"rerank": " cohere"}}),
            json!({"capability_defaults": {"embeddings": over}}),
            json!({"capability_defaults": {"analysis": 7}}),
            json!({"capability_defaults": {"analysis": ""}}),
            json!({"capability_defaults": {"analysis": " openai/gpt-4.1"}}),
            json!({"capability_defaults": {"analysis": over}}),
        ] {
            assert!(validate(bad.as_object().expect("object")).is_err(), "{bad}");
        }
    }

    #[test]
    fn capability_defaults_deep_merge_and_reach_the_request_path() {
        let current = json!({"search": "claude", "rerank": "cohere/rerank-v3.5"});
        let patch = json!({"search": "openai/gpt-5-mini", "analysis": "openai/gpt-4.1"});
        let merged = merge_capability_defaults(Some(&current), patch.as_object().expect("object"));
        assert_eq!(merged["search"], json!("openai/gpt-5-mini"));
        assert_eq!(
            merged["rerank"],
            json!("cohere/rerank-v3.5"),
            "an unmentioned endpoint keeps its default"
        );
        assert_eq!(merged["embeddings"], Value::Null);
        assert_eq!(merged["analysis"], json!("openai/gpt-4.1"));

        apply_capability_defaults(&json!({"capability_defaults": merged}));
        assert_eq!(
            capability_default(Search).as_deref(),
            Some("openai/gpt-5-mini")
        );
        assert_eq!(
            capability_default(Rerank).as_deref(),
            Some("cohere/rerank-v3.5")
        );
        assert_eq!(capability_default(Embeddings), None);
        assert_eq!(
            capability_default(Analysis).as_deref(),
            Some("openai/gpt-4.1")
        );

        apply_capability_defaults(&json!({}));
        assert_eq!(capability_default(Search), None);
        assert_eq!(capability_default(Analysis), None);
    }

    #[test]
    fn doctor_settings_are_default_off_validated_deep_merged_and_mirrored() {
        assert_eq!(
            defaults()["doctor"],
            json!({"enabled": false, "interval_hours": 24})
        );
        for ok in [
            json!({"doctor": {"enabled": true}}),
            json!({"doctor": {"interval_hours": 0}}),
            json!({"doctor": {"interval_hours": 6}}),
            json!({"doctor": {"interval_hours": 168}}),
            json!({"doctor": {"enabled": false, "interval_hours": 12, "unknown": 1}}),
            json!({"doctor": {}}),
        ] {
            assert!(validate(ok.as_object().expect("object")).is_ok(), "{ok}");
        }
        for bad in [
            json!({"doctor": true}),
            json!({"doctor": {"enabled": 1}}),
            json!({"doctor": {"enabled": "yes"}}),
            json!({"doctor": {"enabled": null}}),
            json!({"doctor": {"interval_hours": 5}}),
            json!({"doctor": {"interval_hours": 169}}),
            json!({"doctor": {"interval_hours": -1}}),
            json!({"doctor": {"interval_hours": 6.5}}),
            json!({"doctor": {"interval_hours": "24"}}),
            json!({"doctor": {"interval_hours": null}}),
        ] {
            assert!(validate(bad.as_object().expect("object")).is_err(), "{bad}");
        }
        let err = validate(
            json!({"doctor": {"enabled": "yes"}})
                .as_object()
                .expect("object"),
        )
        .expect_err("bad enabled");
        assert!(
            err.to_string()
                .contains("doctor.enabled must be true or false"),
            "{err}"
        );
        let err = validate(
            json!({"doctor": {"interval_hours": 5}})
                .as_object()
                .expect("object"),
        )
        .expect_err("bad interval");
        assert!(
            err.to_string()
                .contains("doctor.interval_hours must be 0 or between 6 and 168"),
            "{err}"
        );
        let err =
            validate(json!({"doctor": true}).as_object().expect("object")).expect_err("bad doctor");
        assert!(
            err.to_string().contains("doctor must be an object"),
            "{err}"
        );

        let merged = merge_doctor(
            Some(&json!({"enabled": false, "interval_hours": 24})),
            json!({"enabled": true}).as_object().expect("object"),
        );
        assert_eq!(merged, json!({"enabled": true, "interval_hours": 24}));
        let merged = merge_doctor(
            Some(&merged),
            json!({"interval_hours": 0}).as_object().expect("object"),
        );
        assert_eq!(merged, json!({"enabled": true, "interval_hours": 0}));

        apply_doctor(&json!({"doctor": {"enabled": true, "interval_hours": 12}}));
        assert!(doctor_enabled());
        assert_eq!(doctor_interval_hours(), 12);
        apply_doctor(&json!({}));
        assert!(!doctor_enabled());
        assert_eq!(doctor_interval_hours(), 24);
    }
}
