use crate::provider_catalog::ProviderCatalog;
use rrouter_auth::Credentials;
use rrouter_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const DOCUMENT_VERSION: u32 = 1;

const MAX_PROVIDERS: usize = 64;

const MAX_ACCOUNTS_PER_PROVIDER: usize = 64;

const MAX_MODELS_PER_PROVIDER: usize = 500;

const MAX_LABEL_CHARS: usize = 128;

const MAX_PROVIDER_ID_CHARS: usize = 64;

const MAX_RPM: u32 = 100_000;

const MAX_ATTEMPTS: u32 = 64;

const MAX_WEIGHT: u32 = 1000;

const MAX_SELECTED_MODELS: usize = 200;

const MAX_MODEL_ID_CHARS: usize = 200;

const DEFAULT_MAX_ATTEMPTS: u32 = 8;

const DEFAULT_PREFER: &str = "spread";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FreeModeDocument {
    #[serde(default = "document_version")]
    pub version: u32,
    #[serde(default)]
    pub prune: bool,
    #[serde(default)]
    pub routing: RoutingKnobs,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub proxies: BTreeMap<String, String>,
    #[serde(default)]
    pub providers: Vec<ProviderDoc>,
}

fn document_version() -> u32 {
    DOCUMENT_VERSION
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingKnobs {
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_account_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
}

fn enabled_default() -> bool {
    true
}

impl Default for RoutingKnobs {
    fn default() -> Self {
        Self {
            enabled: true,
            per_account_rpm: None,
            max_attempts: None,
            prefer: None,
            models: None,
        }
    }
}

impl RoutingKnobs {
    pub fn value(&self) -> Value {
        let mut value = json!({
            "enabled": self.enabled,
            "per_account_rpm": self.per_account_rpm,
            "max_attempts": self.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS),
            "prefer": self.prefer.as_deref().unwrap_or(DEFAULT_PREFER),
        });
        if let Some(models) = &self.models {
            if let Some(object) = value.as_object_mut() {
                object.insert("models".to_string(), json!(models));
            }
        }
        value
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDoc {
    #[serde(default)]
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomProvider>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default)]
    pub accounts: Vec<AccountDoc>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProvider {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub dialect: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
}

impl FreeModeDocument {
    pub fn proxy_url(&self, account: &AccountDoc) -> Option<String> {
        let raw = account.proxy.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.contains("://") {
            return Some(raw.to_string());
        }
        self.proxies.get(raw).cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub message: String,
    pub details: Vec<String>,
}

impl ValidationError {
    fn new(details: Vec<String>) -> Self {
        Self {
            message: format!("the free-mode document has {} problem(s)", details.len()),
            details,
        }
    }

    fn single(detail: String) -> Self {
        Self {
            message: "the free-mode document is not valid JSON for this schema".to_string(),
            details: vec![detail],
        }
    }
}

pub fn validate(
    value: &Value,
    catalog: &ProviderCatalog,
) -> Result<FreeModeDocument, ValidationError> {
    let mut document: FreeModeDocument = match serde_json::from_value(value.clone()) {
        Ok(document) => document,
        Err(error) => return Err(ValidationError::single(format!("document: {error}"))),
    };
    let mut problems: Vec<String> = Vec::new();

    if document.version != DOCUMENT_VERSION {
        problems.push(format!(
            "version: this build understands version {DOCUMENT_VERSION}, not {}",
            document.version
        ));
    }

    check_routing(&document.routing, &mut problems);

    for (key, url) in &document.proxies {
        if key.trim().is_empty() {
            problems.push("proxies: a proxy needs a name".to_string());
        }
        if !valid_proxy_url(url) {
            problems.push(format!(
                "proxies.{key}: {} is not a scheme://[user:pass@]host[:port] URL with a scheme in \
                 http, https, socks5 or socks5h",
                mask_proxy(url)
            ));
        }
    }

    if document.providers.is_empty() {
        problems.push("providers: at least one provider is required".to_string());
    }
    if document.providers.len() > MAX_PROVIDERS {
        problems.push(format!(
            "providers: at most {MAX_PROVIDERS} providers per document"
        ));
    }

    let mut seen_providers: BTreeSet<String> = BTreeSet::new();
    for (index, entry) in document.providers.iter_mut().enumerate() {
        let path = format!("providers[{index}]");
        match resolve_provider_id(entry, catalog) {
            Ok(id) => {
                if !seen_providers.insert(id.clone()) {
                    problems.push(format!("{path}.provider: {id} appears twice"));
                }
                entry.provider = id;
            }
            Err(detail) => problems.push(format!("{path}.provider: {detail}")),
        }
        if let Some(custom) = &entry.custom {
            check_custom(custom, &path, &mut problems);
        }
        if entry.accounts.is_empty() {
            problems.push(format!("{path}.accounts: at least one account is required"));
        }
        if entry.accounts.len() > MAX_ACCOUNTS_PER_PROVIDER {
            problems.push(format!(
                "{path}.accounts: at most {MAX_ACCOUNTS_PER_PROVIDER} accounts per provider"
            ));
        }
        if entry.models.len() > MAX_MODELS_PER_PROVIDER {
            problems.push(format!(
                "{path}.models: at most {MAX_MODELS_PER_PROVIDER} models per provider"
            ));
        }
        for (model_index, model) in entry.models.iter().enumerate() {
            if model.trim().is_empty() {
                problems.push(format!("{path}.models[{model_index}]: empty model id"));
            }
        }

        let mut seen_labels: BTreeSet<String> = BTreeSet::new();
        for (account_index, account) in entry.accounts.iter().enumerate() {
            let account_path = format!("{path}.accounts[{account_index}]");
            match account.label.as_deref().map(str::trim) {
                Some(label) if !label.is_empty() => {
                    if label.chars().count() > MAX_LABEL_CHARS {
                        problems.push(format!(
                            "{account_path}.label: longer than {MAX_LABEL_CHARS} characters"
                        ));
                    }
                    if !seen_labels.insert(label.to_string()) {
                        problems.push(format!(
                            "{account_path}.label: {} appears twice on this provider",
                            label
                        ));
                    }
                }
                _ => problems.push(format!("{account_path}.label: a label is required")),
            }
            if account
                .api_key
                .as_deref()
                .is_none_or(|key| key.trim().is_empty())
                && account
                    .access_token
                    .as_deref()
                    .is_none_or(|token| token.trim().is_empty())
            {
                problems.push(format!(
                    "{account_path}: one of api_key or access_token is required"
                ));
            }
            if let Some(rpm) = account.rpm {
                if rpm == 0 || rpm > MAX_RPM {
                    problems.push(format!(
                        "{account_path}.rpm: must be between 1 and {MAX_RPM}"
                    ));
                }
            }
            if let Some(weight) = account.weight {
                if weight == 0 || weight > MAX_WEIGHT {
                    problems.push(format!(
                        "{account_path}.weight: must be between 1 and {MAX_WEIGHT}"
                    ));
                }
            }
            if let Some(raw) = account
                .proxy
                .as_deref()
                .map(str::trim)
                .filter(|raw| !raw.is_empty())
            {
                if raw.contains("://") {
                    if !valid_proxy_url(raw) {
                        problems.push(format!(
                            "{account_path}.proxy: {} is not a scheme://[user:pass@]host[:port] URL \
                             with a scheme in http, https, socks5 or socks5h",
                            mask_proxy(raw)
                        ));
                    }
                } else if !document.proxies.contains_key(raw) {
                    problems.push(format!("{account_path}.proxy: unknown proxy key {raw}"));
                }
            }
        }
    }

    if problems.is_empty() {
        Ok(document)
    } else {
        Err(ValidationError::new(problems))
    }
}

fn check_routing(routing: &RoutingKnobs, problems: &mut Vec<String>) {
    if let Some(rpm) = routing.per_account_rpm {
        if rpm == 0 || rpm > MAX_RPM {
            problems.push(format!(
                "routing.per_account_rpm: must be between 1 and {MAX_RPM}"
            ));
        }
    }
    if let Some(attempts) = routing.max_attempts {
        if attempts == 0 || attempts > MAX_ATTEMPTS {
            problems.push(format!(
                "routing.max_attempts: must be between 1 and {MAX_ATTEMPTS}"
            ));
        }
    }
    match routing.prefer.as_deref().map(str::trim) {
        None => {}
        Some("spread") | Some("cheapest") => {}
        Some(other) => problems.push(format!(
            "routing.prefer: {other:?} is not \"spread\" or \"cheapest\""
        )),
    }
    if let Some(models) = &routing.models {
        if models.len() > MAX_SELECTED_MODELS {
            problems.push(format!(
                "routing.models: at most {MAX_SELECTED_MODELS} entries"
            ));
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (index, model) in models.iter().enumerate() {
            let id = model.trim();
            if id.is_empty() {
                problems.push(format!("routing.models[{index}]: a model id is required"));
                continue;
            }
            if model.chars().any(char::is_whitespace) {
                problems.push(format!(
                    "routing.models[{index}]: {id:?} cannot contain whitespace"
                ));
            }
            if id.chars().count() > MAX_MODEL_ID_CHARS {
                problems.push(format!(
                    "routing.models[{index}]: longer than {MAX_MODEL_ID_CHARS} characters"
                ));
            }
            if !seen.insert(id.to_string()) {
                problems.push(format!(
                    "routing.models[{index}]: {id} appears twice; each model id may appear once"
                ));
            }
        }
    }
}

fn resolve_provider_id(entry: &ProviderDoc, catalog: &ProviderCatalog) -> Result<String, String> {
    let declared = entry.provider.trim();
    if declared.is_empty() {
        return Err("a provider id is required".to_string());
    }
    let Some(custom) = &entry.custom else {
        return catalog.provider_for(declared).ok_or_else(|| {
            format!("unknown provider {declared}; add a custom block to declare it")
        });
    };
    let id = custom.id.trim();
    if id.is_empty() {
        return Err("custom.id is required".to_string());
    }
    if !valid_provider_id(id) {
        return Err(format!(
            "custom.id {id:?} must be 1-{MAX_PROVIDER_ID_CHARS} characters of a-z, 0-9, '-', '_' or '.'"
        ));
    }
    if rrouter_auth::get(id).is_some() {
        return Err(format!(
            "custom.id {id} collides with a compiled provider; pick another id"
        ));
    }
    if id != declared && catalog.provider_for(declared).is_none() {
        return Err(format!(
            "unknown provider {declared}; either make custom.id the provider id or name a \
             provider this build knows"
        ));
    }
    Ok(id.to_string())
}

fn check_custom(custom: &CustomProvider, path: &str, problems: &mut Vec<String>) {
    if custom.base_url.trim().is_empty() {
        problems.push(format!("{path}.custom.base_url: a base URL is required"));
    } else if let Err(message) = check_base_url(custom.base_url.trim()) {
        problems.push(format!("{path}.custom.base_url: {message}"));
    }
    if canonical_dialect(&custom.dialect).is_none() {
        problems.push(format!(
            "{path}.custom.dialect: {} is not \"chat\", \"openai\" or \"anthropic\"",
            if custom.dialect.trim().is_empty() {
                "(empty)"
            } else {
                custom.dialect.trim()
            }
        ));
    }
    if custom
        .display
        .as_deref()
        .is_some_and(|display| display.chars().count() > 64)
    {
        problems.push(format!("{path}.custom.display: longer than 64 characters"));
    }
}

fn valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PROVIDER_ID_CHARS
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn check_base_url(raw: &str) -> Result<(), String> {
    let parsed =
        reqwest::Url::parse(raw).map_err(|_| "must be an absolute http(s) URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("must be an absolute http(s) URL".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("must not carry a query or fragment".to_string());
    }
    Ok(())
}

fn valid_proxy_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
        && parsed.host_str().is_some_and(|host| !host.is_empty())
        && parsed.query().is_none()
        && parsed.fragment().is_none()
}

pub(super) fn canonical_dialect(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" | "chat" => Some("openai"),
        "anthropic" | "anthropic_messages" | "messages" => Some("anthropic"),
        _ => None,
    }
}

fn mask_proxy(url: &str) -> String {
    Credentials {
        proxy_url: Some(url.to_string()),
        ..Credentials::default()
    }
    .proxy_masked()
    .unwrap_or_else(|| url.to_string())
}

pub fn public_document(value: &Value) -> Value {
    let mut out = value.clone();
    if let Some(providers) = out.get_mut("providers").and_then(Value::as_array_mut) {
        for entry in providers {
            let Some(accounts) = entry.get_mut("accounts").and_then(Value::as_array_mut) else {
                continue;
            };
            for account in accounts {
                let Some(object) = account.as_object_mut() else {
                    continue;
                };
                let strip = |object: &mut serde_json::Map<String, Value>, key: &str, flag: &str| {
                    match object.remove(key) {
                        Some(value) => {
                            let present =
                                value.as_str().is_some_and(|value| !value.trim().is_empty());
                            object.insert(flag.to_string(), Value::Bool(present));
                        }
                        None => {
                            object.entry(flag.to_string()).or_insert(Value::Bool(false));
                        }
                    }
                };
                strip(object, "api_key", "has_api_key");
                strip(object, "access_token", "has_access_token");
                strip(object, "refresh_token", "has_refresh_token");
                if let Some(Value::String(proxy)) = object.get("proxy").cloned() {
                    if proxy.contains("://") {
                        object.insert("proxy".to_string(), Value::String(mask_proxy(&proxy)));
                    }
                }
            }
        }
    }
    if let Some(proxies) = out.get_mut("proxies").and_then(Value::as_object_mut) {
        for url in proxies.values_mut() {
            if let Some(raw) = url.as_str() {
                if raw.contains("://") {
                    *url = Value::String(mask_proxy(raw));
                }
            }
        }
    }
    out
}

pub(super) async fn load_config_parts(store: &Store) -> rrouter_core::Result<(Value, Value)> {
    let config = store.free_mode_config().await?;
    Ok(match config {
        Some(cfg) if has_imported_document(&cfg.document) => (cfg.document, cfg.routing),
        Some(cfg) => (Value::Null, cfg.routing),
        None => (Value::Null, rrouter_store::zero_config_routing()),
    })
}

pub(super) fn ensure_object(value: &mut Value) -> &mut Map<String, Value> {
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    value.as_object_mut().expect("object initialized above")
}

pub(super) fn has_imported_document(doc: &Value) -> bool {
    doc.is_object() && doc.get("providers").is_some()
}

pub(super) fn public_routing(routing: &Value, enabled: bool, fallback_on_quota: bool) -> Value {
    let mut out = Map::new();
    out.insert("enabled".to_string(), Value::Bool(enabled));
    out.insert(
        "fallback_on_quota".to_string(),
        Value::Bool(fallback_on_quota),
    );
    out.insert(
        "per_account_rpm".to_string(),
        routing
            .get("per_account_rpm")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "max_attempts".to_string(),
        routing
            .get("max_attempts")
            .cloned()
            .unwrap_or_else(|| json!(DEFAULT_MAX_ATTEMPTS)),
    );
    out.insert(
        "prefer".to_string(),
        routing
            .get("prefer")
            .cloned()
            .unwrap_or_else(|| json!(DEFAULT_PREFER)),
    );
    if let Some(models) = routing.get("models") {
        out.insert("models".to_string(), models.clone());
    }
    let disabled = routing
        .get("disabled_models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    out.insert("disabled_models".to_string(), Value::Array(disabled));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proxy_validation_accepts_the_schemes_the_egress_path_supports() {
        assert!(valid_proxy_url("http://10.0.0.1:8080"));
        assert!(valid_proxy_url("https://user:pass@127.0.0.1:1080"));
        assert!(valid_proxy_url("socks5://10.0.0.2:1080"));
        assert!(valid_proxy_url("socks5h://10.0.0.2:1080"));
        assert!(!valid_proxy_url("ftp://10.0.0.1:21"));
        assert!(!valid_proxy_url("10.0.0.1:8080"));
        assert!(!valid_proxy_url("http://"));
        assert!(!valid_proxy_url("http://host:8080/?q=1"));
    }

    #[test]
    fn redaction_never_leaves_a_secret_or_proxy_userinfo() {
        let document = json!({
            "version": 1,
            "proxies": { "p1": "http://user:pass@10.0.0.1:8080" },
            "providers": [{
                "provider": "p",
                "accounts": [{
                    "label": "a",
                    "api_key": "sk-secret",
                    "access_token": "ya29-secret",
                    "proxy": "http://user:pass@10.0.0.2:8080",
                }],
            }],
        });
        let public = public_document(&document);
        let encoded = serde_json::to_string(&public).expect("serialize");
        assert!(!encoded.contains("sk-secret"));
        assert!(!encoded.contains("ya29-secret"));
        assert!(!encoded.contains("user:pass"));
        assert_eq!(public["providers"][0]["accounts"][0]["has_api_key"], true);
        assert_eq!(
            public["providers"][0]["accounts"][0]["has_access_token"],
            true
        );
        assert_eq!(
            public["providers"][0]["accounts"][0]["proxy"],
            "http://***@10.0.0.2:8080"
        );
        assert_eq!(public["proxies"]["p1"], "http://***@10.0.0.1:8080");

        assert_eq!(public_document(&public), public);
    }
}
