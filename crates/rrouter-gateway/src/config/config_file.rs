use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRef {
    pub key_env: Option<String>,
    pub key_file: Option<String>,
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RefVisitor;

        impl<'de> Visitor<'de> for RefVisitor {
            type Value = SecretRef;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a secret reference: {\"key_env\": \"NAME\"} or {\"key_file\": \"PATH\"}",
                )
            }

            fn visit_str<E: de::Error>(self, _value: &str) -> Result<Self::Value, E> {
                Err(E::custom(
                    "inline secrets are not allowed; use {\"key_env\": \"NAME\"} \
                     or {\"key_file\": \"PATH\"}",
                ))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                self.visit_str(&value)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut key_env: Option<String> = None;
                let mut key_file: Option<String> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "key_env" => {
                            if key_env.is_some() {
                                return Err(de::Error::custom("duplicate key \"key_env\""));
                            }
                            key_env = Some(map.next_value::<String>()?);
                        }
                        "key_file" => {
                            if key_file.is_some() {
                                return Err(de::Error::custom("duplicate key \"key_file\""));
                            }
                            key_file = Some(map.next_value::<String>()?);
                        }
                        other => {
                            return Err(de::Error::unknown_field(other, &["key_env", "key_file"]))
                        }
                    }
                }
                Ok(SecretRef { key_env, key_file })
            }
        }

        deserializer.deserialize_any(RefVisitor)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    host: Option<String>,
    port: Option<u16>,
    data_dir: Option<String>,
    master_key: Option<SecretRef>,
    require_api_key: Option<bool>,
    request_timeout_secs: Option<u64>,
    connect_timeout_secs: Option<u64>,
    log_filter: Option<String>,
    static_dir: Option<String>,
    cors_origins: Option<Vec<String>>,
    allow_remote_admin: Option<bool>,
    admin_token: Option<SecretRef>,
    max_concurrency: Option<usize>,
    max_attempts: Option<usize>,
    retry_attempts: Option<usize>,
    retry_base_ms: Option<u64>,
    retry_max_ms: Option<u64>,
    shutdown_grace_secs: Option<u64>,
    strategy: Option<String>,
    cache: Option<String>,
    cache_ttl_secs: Option<u64>,
    cache_max_entries: Option<usize>,
    usage_retention_days: Option<usize>,
    log_format: Option<String>,
    access_log: Option<bool>,
    hedge_ms: Option<u64>,
    canary: Option<String>,
    subscription_reserve_percent: Option<u8>,
    semantic_cache: Option<String>,
    semantic_cache_threshold: Option<f64>,
    semantic_embedding_model: Option<String>,
    semantic_cache_ttl_secs: Option<u64>,
    semantic_cache_max_entries: Option<usize>,
    semantic_embedding_timeout_ms: Option<u64>,
    cache_breakpoints: Option<bool>,
    cache_breakpoint_ttl: Option<String>,
    health_probe_interval_secs: Option<u64>,
    session_header: Option<String>,
    session_lease_ttl_secs: Option<u64>,
    session_lease_max_entries: Option<usize>,
    headroom_hysteresis_delta: Option<f64>,
    budget_diversion_percent: Option<u8>,
    budget_diversion_model: Option<String>,
    rules: Option<rrouter_router::rules::RuleFile>,
    failure_policy: Option<rrouter_router::FailurePolicy>,
    health: Option<rrouter_router::health::HealthConfig>,
    #[serde(default)]
    egress: Option<serde_json::Value>,
}

#[derive(Debug)]
pub struct FileLayer {
    pub path: PathBuf,
    values: BTreeMap<&'static str, String>,
    failure_policy: Option<rrouter_router::FailurePolicy>,
    health: Option<rrouter_router::health::HealthConfig>,
    rules: Option<rrouter_router::RuleSet>,
    session_header: Option<String>,
    budget_diversion_percent: Option<u8>,
    budget_diversion_model: Option<String>,
}

impl FileLayer {
    pub fn load(path: &Path, env: EnvLookup<'_>) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("config file {}: cannot read: {e}; set RROUTER_CONFIG to a readable JSON file, or unset it", path.display()))?;
        Self::parse(path, &text, env)
    }

    pub(crate) fn parse(path: &Path, text: &str, env: EnvLookup<'_>) -> Result<Self, String> {
        let label = |message: String| format!("config file {}: {message}", path.display());

        if text.trim().is_empty() {
            return Err(label(
                "the file is empty; put one JSON object in it, for example \
                 {\"require_api_key\": true}, or unset RROUTER_CONFIG to configure from the \
                 environment alone"
                    .to_string(),
            ));
        }

        if let Err(error) = serde_json::from_str::<StrictValue>(text) {
            let message = error.to_string();
            if let Some(key) = duplicate_key(&message) {
                let line = last_line_containing(text, &key);
                let at = line.map_or(String::new(), |line| format!(" (line {line})"));
                return Err(label(format!("duplicate key {key:?}{at}; remove one")));
            }
            return Err(label(syntax(&message, text)));
        }

        let file: FileConfig =
            serde_json::from_str(text).map_err(|e| label(explain(&e.to_string(), text)))?;

        let mut problems: Vec<String> = Vec::new();
        if file.host.is_some() {
            problems.push(
                "\"host\" is fixed at startup and cannot come from the file; \
                 set RROUTER_HOST instead"
                    .to_string(),
            );
        }
        if file.port.is_some() {
            problems.push(
                "\"port\" is fixed at startup and cannot come from the file; \
                 set RROUTER_PORT instead"
                    .to_string(),
            );
        }
        if !problems.is_empty() {
            return Err(label(problems.join("; ")));
        }

        if let Some(egress) = &file.egress {
            crate::egress::parse_pool(egress)
                .map_err(|error| label(format!("egress: {}", redact(&error))))?;
        }

        let rules = match file.rules {
            None => None,
            Some(rules) => Some(
                rules
                    .into_set()
                    .map_err(|error| label(format!("rules: {}", redact(&error))))?,
            ),
        };

        let mut values = BTreeMap::new();
        insert(&mut values, "data_dir", file.data_dir);
        insert(&mut values, "log_filter", file.log_filter);
        insert(&mut values, "static_dir", file.static_dir);
        insert(&mut values, "strategy", file.strategy);
        insert(&mut values, "cache", file.cache);
        insert(&mut values, "log_format", file.log_format);
        insert_num(&mut values, "require_api_key", file.require_api_key);
        insert_num(&mut values, "allow_remote_admin", file.allow_remote_admin);
        insert_num(&mut values, "access_log", file.access_log);
        insert_num(&mut values, "hedge_ms", file.hedge_ms);
        insert(&mut values, "canary", file.canary);
        insert_num(
            &mut values,
            "subscription_reserve_percent",
            file.subscription_reserve_percent,
        );
        insert(&mut values, "semantic_cache", file.semantic_cache);
        insert_num(
            &mut values,
            "semantic_cache_threshold",
            file.semantic_cache_threshold,
        );
        insert(
            &mut values,
            "semantic_embedding_model",
            file.semantic_embedding_model,
        );
        insert_num(
            &mut values,
            "semantic_cache_ttl_secs",
            file.semantic_cache_ttl_secs,
        );
        insert_num(
            &mut values,
            "semantic_cache_max_entries",
            file.semantic_cache_max_entries,
        );
        insert_num(
            &mut values,
            "semantic_embedding_timeout_ms",
            file.semantic_embedding_timeout_ms,
        );
        insert_num(
            &mut values,
            "request_timeout_secs",
            file.request_timeout_secs,
        );
        insert_num(
            &mut values,
            "connect_timeout_secs",
            file.connect_timeout_secs,
        );
        insert_num(&mut values, "max_concurrency", file.max_concurrency);
        insert_num(&mut values, "max_attempts", file.max_attempts);
        insert_num(&mut values, "retry_attempts", file.retry_attempts);
        insert_num(&mut values, "retry_base_ms", file.retry_base_ms);
        insert_num(&mut values, "retry_max_ms", file.retry_max_ms);
        insert_num(&mut values, "shutdown_grace_secs", file.shutdown_grace_secs);
        insert_num(&mut values, "cache_ttl_secs", file.cache_ttl_secs);
        insert_num(&mut values, "cache_max_entries", file.cache_max_entries);
        insert_num(
            &mut values,
            "usage_retention_days",
            file.usage_retention_days,
        );
        insert_num(&mut values, "cache_breakpoints", file.cache_breakpoints);
        insert(
            &mut values,
            "cache_breakpoint_ttl",
            file.cache_breakpoint_ttl,
        );
        insert_num(
            &mut values,
            "health_probe_interval_secs",
            file.health_probe_interval_secs,
        );
        insert_num(
            &mut values,
            "session_lease_ttl_secs",
            file.session_lease_ttl_secs,
        );
        insert_num(
            &mut values,
            "session_lease_max_entries",
            file.session_lease_max_entries,
        );
        insert_num(
            &mut values,
            "headroom_hysteresis_delta",
            file.headroom_hysteresis_delta,
        );
        if let Some(origins) = file.cors_origins {
            values.insert("cors_origins", origins.join(","));
        }

        for (field, secret) in [
            ("master_key", file.master_key),
            ("admin_token", file.admin_token),
        ] {
            if let Some(secret) = secret {
                let value = resolve_secret(path, field, &secret, env)?;
                values.insert(field, value);
            }
        }

        Ok(Self {
            path: path.to_path_buf(),
            values,
            failure_policy: file.failure_policy,
            health: file.health,
            rules,
            session_header: file.session_header,
            budget_diversion_percent: file.budget_diversion_percent,
            budget_diversion_model: file.budget_diversion_model,
        })
    }

    pub fn rules(&self) -> Option<&rrouter_router::RuleSet> {
        self.rules.as_ref()
    }

    pub fn session_header(&self) -> Option<&str> {
        self.session_header.as_deref()
    }

    pub fn budget_diversion_percent(&self) -> Option<u8> {
        self.budget_diversion_percent
    }

    pub fn budget_diversion_model(&self) -> Option<&str> {
        self.budget_diversion_model.as_deref()
    }

    pub fn failure_policy(&self) -> Option<&rrouter_router::FailurePolicy> {
        self.failure_policy.as_ref()
    }

    pub fn health(&self) -> Option<&rrouter_router::health::HealthConfig> {
        self.health.as_ref()
    }

    pub fn get(&self, field: &str) -> Option<&str> {
        self.values.get(field).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

fn insert(values: &mut BTreeMap<&'static str, String>, field: &'static str, value: Option<String>) {
    if let Some(value) = value {
        values.insert(field, value);
    }
}

fn insert_num<T: ToString>(
    values: &mut BTreeMap<&'static str, String>,
    field: &'static str,
    value: Option<T>,
) {
    if let Some(value) = value {
        values.insert(field, value.to_string());
    }
}

fn resolve_secret(
    path: &Path,
    field: &str,
    secret: &SecretRef,
    env: EnvLookup<'_>,
) -> Result<String, String> {
    let label =
        |message: String| format!("config file {}: field {field:?}: {message}", path.display());
    match (&secret.key_env, &secret.key_file) {
        (Some(name), None) => {
            let value = env(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    label(format!(
                        "key_env {name:?} is not set in the environment (or is empty)"
                    ))
                })?;
            Ok(value)
        }
        (None, Some(source)) => {
            let raw = std::fs::read_to_string(source)
                .map_err(|e| label(format!("key_file {source:?} cannot be read: {e}")))?;
            let raw = raw.trim().to_string();
            if raw.is_empty() {
                return Err(label(format!("key_file {source:?} is empty")));
            }
            if raw.contains(['\n', '\r']) {
                return Err(label(format!(
                    "key_file {source:?} must contain a single line; found embedded \
                     newlines (point it at a file holding only the secret)"
                )));
            }
            Ok(raw)
        }
        (Some(_), Some(_)) => Err(label(
            "key_env and key_file are mutually exclusive; keep one".to_string(),
        )),
        (None, None) => Err(label(
            "needs \"key_env\" or \"key_file\"; inline values are not allowed".to_string(),
        )),
    }
}

fn duplicate_key(message: &str) -> Option<String> {
    let rest = message.split(StrictValue::DUP_MARKER).nth(1)?;
    let key = rest.trim().trim_end_matches('"').trim_start_matches('"');
    let key = key.split_whitespace().next().unwrap_or(key);
    (!key.is_empty()).then(|| key.to_string())
}

fn last_line_containing(text: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(&needle))
        .map(|(index, _)| index + 1)
        .last()
}

const FILE_HINT: &str = "see docs/CONFIG.md for every key the file takes";

const ADDRESS: &str = "base_url \"";
const ECHO_MARKERS: [(&str, char); 3] = [(ADDRESS, '"'), ("string \"", '"'), ("variant `", '`')];

fn redact(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut open: Option<char> = None;
    let mut span = String::new();
    let mut escaped = false;
    for ch in message.chars() {
        if let Some(quote) = open {
            if escaped {
                escaped = false;
                span.push(ch);
            } else if ch == '\\' && quote == '"' {
                escaped = true;
            } else if ch == quote {
                let shown = if out.ends_with(ADDRESS) {
                    address(&span)
                } else {
                    "…".to_string()
                };
                out.push_str(&shown);
                out.push(quote);
                open = None;
                span.clear();
            } else {
                span.push(ch);
            }
            continue;
        }
        out.push(ch);
        if let Some((_, quote)) = ECHO_MARKERS
            .iter()
            .find(|(marker, _)| out.ends_with(*marker))
        {
            open = Some(*quote);
        }
    }
    out
}

fn address(raw: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        return "…".to_string();
    };
    if url.cannot_be_a_base() {
        return "…".to_string();
    }
    url.set_path("");
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.to_string()
}

fn explain(message: &str, text: &str) -> String {
    let (reason, position) = split_position(message);
    let here = position_suffix(position);

    if reason.contains("struct FileConfig") {
        return format!(
            "the file must hold one JSON object at the top level, for example \
             {{\"require_api_key\": true}}{here}"
        );
    }
    if reason.contains("inline secrets are not allowed") {
        return format!("{}{here}", secret_field(text, position));
    }
    if let Some((kind, received, expected)) = invalid(reason) {
        return typed(text, position, kind == "value", received, expected, here);
    }
    if let Some(rest) = reason.strip_prefix("unknown field `") {
        let name = rest.split('`').next().unwrap_or(rest);
        let path = field_at(text, position.map(|(line, column)| (line, column + 1)));
        return format!("{}{here}", unknown_setting(name, path.as_deref(), reason));
    }
    if let Some(rest) = reason.strip_prefix("unknown variant ") {
        return match rest.rsplit_once(", expected one of ") {
            Some((_, names)) => format!(
                "a name here must be one of {}{here}",
                quoted(names).join(", ")
            ),
            None => {
                format!("a name here is not one of the values the key accepts{here}; {FILE_HINT}")
            }
        };
    }
    format!("a value in the file is not the shape its key takes{here}; {FILE_HINT}")
}

fn syntax(message: &str, text: &str) -> String {
    let (reason, position) = split_position(message);
    let here = position_suffix(position);
    if reason.starts_with("trailing comma") {
        return format!(
            "a trailing comma is not JSON{here}; remove the comma before the closing brace or bracket"
        );
    }
    if reason.starts_with("expected value") && !looks_like_json(text) {
        return format!(
            "the file must be JSON, not YAML or TOML: quote every name and wrap the settings in \
             one object, for example {{\"require_api_key\": true}}{here}"
        );
    }
    if reason.starts_with("EOF while parsing") {
        return format!(
            "the file ends in the middle of a value{here}; check that it was not truncated and \
             that every brace and bracket is closed"
        );
    }
    format!(
        "{reason}{here}; the file must be one JSON object, for example {{\"require_api_key\": true}}; \
         {FILE_HINT}"
    )
}

fn looks_like_json(text: &str) -> bool {
    matches!(
        text.trim_start().chars().next(),
        Some('{' | '[' | '"' | '-' | 't' | 'f' | 'n') | Some('0'..='9')
    )
}

fn split_position(message: &str) -> (&str, Option<(usize, usize)>) {
    let Some(index) = message.rfind(" at line ") else {
        return (message, None);
    };
    let rest = &message[index + " at line ".len()..];
    let Some((line, column)) = rest.split_once(" column ") else {
        return (message, None);
    };
    match (line.trim().parse(), column.trim().parse()) {
        (Ok(line), Ok(column)) => (&message[..index], Some((line, column))),
        _ => (message, None),
    }
}

fn position_suffix(position: Option<(usize, usize)>) -> String {
    match position {
        Some((line, column)) => format!(" (line {line} column {column})"),
        None => String::new(),
    }
}

fn invalid(reason: &str) -> Option<(&'static str, &str, &str)> {
    let (kind, rest) = if let Some(rest) = reason.strip_prefix("invalid type: ") {
        ("type", rest)
    } else {
        ("value", reason.strip_prefix("invalid value: ")?)
    };
    let (received, expected) = rest.split_once(", expected ")?;
    Some((kind, received, expected))
}

fn received_kind(received: &str) -> &'static str {
    match received.split_whitespace().next().unwrap_or_default() {
        "string" | "character" => "a text value",
        "integer" | "floating" => "a number",
        "boolean" => "true or false",
        "sequence" => "a list",
        "map" => "an object",
        "unit" => "null",
        _ => "a value of another kind",
    }
}

fn takes(expected: &str) -> Option<&'static str> {
    Some(match expected {
        "u8" => "a whole number from 0 to 255, without quotes",
        "u16" => "a whole number from 0 to 65535, without quotes, for example 8080",
        "u32" | "u64" | "usize" => "a whole number without quotes, for example 8",
        "i64" => "a whole number without quotes",
        "f64" => "a number without quotes, for example 0.5",
        "a boolean" => "true or false, without quotes",
        "a string" => "text in double quotes",
        "a sequence" => "a list in square brackets, for example [\"https://example.com\"]",
        _ => return None,
    })
}

fn typed(
    text: &str,
    position: Option<(usize, usize)>,
    out_of_range: bool,
    received: &str,
    expected: &str,
    here: String,
) -> String {
    let field = field_at(text, position);
    if let Some(field) = field.as_deref() {
        if let Some(variable) = bind_env(field) {
            return bind_message(field, variable, &here);
        }
    }
    let named = field.as_ref().map_or_else(
        || "a secret setting".to_string(),
        |f| format!("field {f:?}"),
    );
    if expected.contains("secret reference") {
        return format!(
            "{named} takes {{\"key_env\": \"NAME\"}} to read an environment variable or \
             {{\"key_file\": \"PATH\"}} to read a file, never the secret itself{here}"
        );
    }
    if out_of_range {
        if let (Some(field), Some(range)) = (&field, range(expected)) {
            return format!(
                "field {field:?} takes a whole number {range}, and this one is outside it{here}"
            );
        }
    }
    if expected.starts_with("struct ") {
        if let Some(field) = &field {
            return format!(
                "field {field:?} takes an object in braces, in the shape docs/CONFIG.md shows{here}"
            );
        }
    }
    let kind = received_kind(received);
    let words = takes(expected);
    match (field, words) {
        (Some(field), Some(words)) => format!("field {field:?} takes {words}{here}"),
        (Some(field), None) => {
            format!("field {field:?} does not take {kind}{here}; {FILE_HINT}")
        }
        (None, Some(words)) => {
            format!("a setting here takes {words}, but the value is {kind}{here}; {FILE_HINT}")
        }
        (None, None) => format!("a value here is {kind}, in the wrong shape{here}; {FILE_HINT}"),
    }
}

fn range(expected: &str) -> Option<&'static str> {
    Some(match expected {
        "u8" => "from 0 to 255",
        "u16" => "from 0 to 65535",
        "u32" | "u64" | "usize" => "that is not negative",
        _ => return None,
    })
}

fn secret_field(text: &str, position: Option<(usize, usize)>) -> String {
    match field_at(text, position) {
        Some(field) => format!(
            "field {field:?}: inline secrets are not allowed; use {{\"key_env\": \"NAME\"}} to read \
             an environment variable or {{\"key_file\": \"PATH\"}} to read a file"
        ),
        None => "inline secrets are not allowed; use {\"key_env\": \"NAME\"} or \
                 {\"key_file\": \"PATH\"}"
            .to_string(),
    }
}

fn unknown_setting(name: &str, path: Option<&str>, reason: &str) -> String {
    let shown = match path {
        Some(path) if path.ends_with(name) => path,
        _ => name,
    };
    let variable = format!("RROUTER_{}", name.to_ascii_uppercase());
    let candidates = expected_names(reason);
    if shown == name && !candidates.contains(&name) && super::env_names::known(&variable) {
        return format!(
            "\"{shown}\" is not a config file setting; it is set only by the environment variable \
             {variable}, so remove it from the file"
        );
    }
    match nearest(name, &candidates) {
        Some(near) => match bind_env(near) {
            Some(variable) => format!(
                "\"{shown}\" is not a config file setting; \"{near}\" cannot come from the file, \
                 it is fixed at startup: set {variable} in the environment"
            ),
            None => format!(
                "\"{shown}\" is not a config file setting; did you mean \"{near}\"? {FILE_HINT}"
            ),
        },
        None => format!("\"{shown}\" is not a config file setting; {FILE_HINT}"),
    }
}

fn expected_names(reason: &str) -> Vec<&str> {
    let Some((_, rest)) = reason.rsplit_once("expected one of ") else {
        return Vec::new();
    };
    quoted(rest)
}

fn bind_env(field: &str) -> Option<&'static str> {
    match field {
        "host" => Some("RROUTER_HOST"),
        "port" => Some("RROUTER_PORT"),
        _ => None,
    }
}

fn bind_message(field: &str, variable: &str, here: &str) -> String {
    format!(
        "\"{field}\" is fixed at startup and cannot come from the file; \
         set {variable} instead{here}"
    )
}

fn quoted(list: &str) -> Vec<&str> {
    list.split('`').skip(1).step_by(2).collect()
}

fn nearest<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    for candidate in candidates {
        let score = distance(name, candidate);
        if best.is_none_or(|(closest, _)| score < closest) {
            best = Some((score, candidate));
        }
    }
    best.filter(|(score, _)| *score <= 2).map(|(_, near)| near)
}

fn distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = previous.clone();
    for (row, left_char) in left.chars().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let cost = usize::from(left_char != *right_char);
            current[column + 1] = (previous[column + 1] + 1)
                .min(current[column] + 1)
                .min(previous[column] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

fn field_at(text: &str, position: Option<(usize, usize)>) -> Option<String> {
    let (line, column) = position?;
    let offset = offset_of(text, line, column)?;
    let mut in_object: Vec<bool> = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut expect_key = false;
    let mut key_start = 0usize;
    for (index, ch) in text.char_indices() {
        if index >= offset {
            break;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
                if expect_key {
                    path.truncate(in_object.len() - 1);
                    path.push(text[key_start..index].to_string());
                }
            }
            continue;
        }
        match ch {
            '{' => {
                in_object.push(true);
                expect_key = true;
            }
            '[' => {
                in_object.push(false);
                expect_key = false;
            }
            '}' | ']' => {
                in_object.pop();
                path.truncate(in_object.len());
                expect_key = false;
            }
            ',' => expect_key = in_object.last().copied().unwrap_or(false),
            '"' => {
                in_string = true;
                key_start = index + 1;
            }
            _ => {}
        }
    }
    (!path.is_empty()).then(|| path.join("."))
}

fn offset_of(text: &str, line: usize, column: usize) -> Option<usize> {
    let mut start = 0usize;
    for (index, current) in text.split('\n').enumerate() {
        if index + 1 == line {
            let mut offset = start;
            for ch in current.chars().take(column.saturating_sub(1)) {
                offset += ch.len_utf8();
            }
            return Some(offset);
        }
        start += current.len() + 1;
    }
    None
}

struct StrictValue;

impl StrictValue {
    const DUP_MARKER: &'static str = "\u{1}duplicate-key:";
}

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictVisitor;

        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = StrictValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object without duplicate keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format!(
                            "{}{key}",
                            StrictValue::DUP_MARKER
                        )));
                    }
                    map.next_value::<StrictValue>()?;
                }
                Ok(StrictValue)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<StrictValue>()?.is_some() {}
                Ok(StrictValue)
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictValue)
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                StrictValue::deserialize(d)
            }
        }

        deserializer.deserialize_any(StrictVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{file_at, temp_file};

    #[test]
    fn a_multi_line_key_file_is_refused() {
        let material = "deadbeef".repeat(8);
        let key = temp_file("multiline-key", &format!("{material}\n{material}\n"));
        let json = format!(r#"{{"master_key":{{"key_file":"{}"}}}}"#, key.display());
        let error = file_at("/etc/rrouter.json", &json).expect_err("multi-line key file");
        std::fs::remove_file(&key).ok();

        assert!(error.contains("single line"), "{error}");
        assert!(
            !error.contains(&material),
            "the material must never be echoed: {error}"
        );
    }

    #[test]
    fn a_key_file_may_end_with_whitespace() {
        let material = "cafe".repeat(16);
        let key = temp_file("newline-key", &format!("{material}\n\n"));
        let json = format!(r#"{{"master_key":{{"key_file":"{}"}}}}"#, key.display());
        let layer = file_at("/etc/rrouter.json", &json).expect("a trailing newline is normal");
        std::fs::remove_file(&key).ok();

        assert_eq!(layer.get("master_key"), Some(material.as_str()));
    }
}
