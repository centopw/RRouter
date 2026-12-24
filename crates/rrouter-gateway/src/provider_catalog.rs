use std::collections::{BTreeMap, HashMap};

use axum::http::{header, HeaderMap, HeaderValue};
use rrouter_auth::{Credentials, ProviderSpec};
use rrouter_core::Dialect;
use rrouter_store::{ProviderProfile, Store};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::model_shapes::{normalize, FetchedModel};

pub const MAX_FETCHED_IDS: usize = 5000;

pub fn models_url(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    let root = ["/chat/completions", "/v1/messages", "/messages"]
        .iter()
        .find_map(|suffix| trimmed.strip_suffix(suffix))
        .unwrap_or(trimmed);
    if root.ends_with("/v1") {
        format!("{root}/models")
    } else {
        format!("{root}/v1/models")
    }
}

pub fn parse_models(body: &Value) -> Vec<FetchedModel> {
    parse_models_checked(body).0
}

pub fn parse_models_checked(body: &Value) -> (Vec<FetchedModel>, bool) {
    let entries = match body {
        Value::Array(entries) => entries,
        Value::Object(object) => match ["data", "models"]
            .iter()
            .find_map(|key| object.get(*key).and_then(Value::as_array))
        {
            Some(entries) => entries,
            None => return (Vec::new(), false),
        },
        _ => return (Vec::new(), false),
    };
    let mut readable = true;
    let mut out: Vec<FetchedModel> = Vec::with_capacity(entries.len());
    for entry in entries {
        let model = match entry {
            Value::String(id) => FetchedModel {
                id: id.trim().to_string(),
                display: None,
                context: None,
                max_output: None,
                caps: Value::Object(Map::new()),
                cost: None,
                model_type: None,
                recommended_api: None,
                apis: Vec::new(),
                chat_usable: true,
            },
            Value::Object(object) => fetched_model(object),
            _ => {
                readable = false;
                continue;
            }
        };
        if model.id.is_empty() {
            readable = false;
            continue;
        }
        if out.iter().any(|seen| seen.id == model.id) {
            continue;
        }
        out.push(model);
    }
    (out, readable)
}

pub fn has_more_pages(body: &Value) -> bool {
    let Some(object) = body.as_object() else {
        return false;
    };
    if object.get("has_more").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if object.get("has_more").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    [
        "next_page_token",
        "nextPageToken",
        "next",
        "cursor",
        "next_cursor",
    ]
    .iter()
    .any(|key| {
        object.get(*key).is_some_and(|value| match value {
            Value::Null | Value::Bool(false) => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        })
    })
}

fn fetched_model(object: &Map<String, Value>) -> FetchedModel {
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let facts = normalize(object);
    let first_text = |keys: &[&str]| keys.iter().find_map(|key| text(key));
    let model_type = text("type");
    let recommended_api = text("recommended_api");
    let apis: Vec<String> = object
        .get("api")
        .and_then(Value::as_object)
        .map(|map| {
            map.keys()
                .map(|k| k.trim())
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let chat_usable = is_chat_usable(model_type.as_deref(), recommended_api.as_deref(), &apis);
    let mut caps = upstream_caps(object, facts.caps);
    if let Some(map) = caps.as_object_mut() {
        if let Some(kind) = &model_type {
            map.insert("model_type".to_string(), Value::String(kind.clone()));
        }
        if let Some(rec) = &recommended_api {
            map.insert("recommended_api".to_string(), Value::String(rec.clone()));
        }
        if !apis.is_empty() {
            let api_values = Value::Array(apis.iter().cloned().map(Value::String).collect());
            if bounded(&api_values, 1024) {
                map.insert("apis".to_string(), api_values);
            }
        }
        if !chat_usable {
            map.insert("chat_usable".to_string(), Value::Bool(false));
        }
    }
    FetchedModel {
        id: text("id")
            .or_else(|| first_text(&["model_name", "key", "model"]))
            .or_else(|| {
                text("name").map(|name| {
                    name.strip_prefix("models/")
                        .map(str::to_string)
                        .unwrap_or(name)
                })
            })
            .unwrap_or_default(),
        display: text("display_name")
            .or_else(|| text("displayName"))
            .or_else(|| text("name")),
        context: facts.context,
        max_output: facts.max_output,
        caps,
        cost: facts.cost,
        model_type,
        recommended_api,
        apis,
        chat_usable,
    }
}

pub(crate) fn is_supported_api_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "chat-completions"
            | "chat_completions"
            | "responses"
            | "messages"
            | "chat"
            | "openai"
            | "anthropic"
    )
}

pub fn is_chat_usable(
    model_type: Option<&str>,
    recommended_api: Option<&str>,
    apis: &[String],
) -> bool {
    if let Some(kind) = model_type {
        let lower = kind.trim().to_ascii_lowercase();
        if !lower.is_empty()
            && !matches!(
                lower.as_str(),
                "chat"
                    | "text"
                    | "llm"
                    | "vlm"
                    | "model"
                    | "completion"
                    | "completions"
                    | "language"
                    | "text-generation"
                    | "base"
                    | "fine-tuned"
            )
        {
            return false;
        }
    }
    if !apis.is_empty() {
        return apis.iter().any(|api| is_supported_api_name(api));
    }
    if let Some(rec) = recommended_api {
        return is_supported_api_name(rec);
    }
    true
}

fn upstream_caps(entry: &Map<String, Value>, mut caps: Map<String, Value>) -> Value {
    if let Some(native) = entry.get("capabilities").and_then(Value::as_object) {
        let mut extra = match caps.remove("native") {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        for key in [
            "thinkingFormat",
            "thinkingCanDisable",
            "thinkingRange",
            "thinkingEffortSupported",
            "thinkingOffType",
            "forcedToolChoice",
        ] {
            let Some(value) = native.get(key) else {
                continue;
            };
            let keep = match key {
                "thinkingFormat" | "thinkingOffType" => value.is_string(),
                "thinkingCanDisable" | "thinkingEffortSupported" | "forcedToolChoice" => {
                    value.is_boolean()
                }
                "thinkingRange" => value.is_object() || value.is_array() || value.is_null(),
                _ => false,
            };
            if keep {
                extra.insert(key.to_string(), value.clone());
            }
        }
        if !extra.is_empty() {
            caps.insert("native".to_string(), Value::Object(extra));
        }
    }
    if let Some(api) = entry
        .get("api_capabilities")
        .filter(|value| value.is_object() && bounded(value, 4096))
    {
        caps.insert("api_capabilities".to_string(), api.clone());
    }
    Value::Object(caps)
}

fn bounded(value: &Value, max_bytes: usize) -> bool {
    serde_json::to_string(value).is_ok_and(|encoded| encoded.len() <= max_bytes)
}

pub fn can_list(provider: &str) -> bool {
    !matches!(provider, "codex" | "azure")
}

pub const MAX_CODE_LEN: usize = 16;

pub fn default_code(provider: &str) -> String {
    match provider {
        "openai" => "oai".to_string(),
        "github" => "gh".to_string(),
        "opencode" => "oc".to_string(),
        "opencode-go" => "ocg".to_string(),
        "anthropic" => "ant".to_string(),
        "deepseek" => "ds".to_string(),
        "gemini" => "gem".to_string(),
        "openrouter" => "or".to_string(),
        "mistral" => "mis".to_string(),
        "together" => "tog".to_string(),
        "cerebras" => "cer".to_string(),
        "ollama" => "oll".to_string(),
        "azure" => "az".to_string(),
        "cohere" => "coh".to_string(),
        "fireworks" => "fw".to_string(),
        other => sanitize(other),
    }
}

fn sanitize(provider: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in provider.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("provider");
    }
    out.truncate(MAX_CODE_LEN);
    out
}

pub fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_CODE_LEN
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !code.starts_with('.')
        && code != "rrouter"
}

pub fn parse_dialect(name: &str) -> Option<Dialect> {
    match name {
        "openai" | "openai_chat" => Some(Dialect::OpenAiChat),
        "anthropic" | "anthropic_messages" => Some(Dialect::AnthropicMessages),
        _ => None,
    }
}

pub fn dialect_name(dialect: Dialect) -> Option<&'static str> {
    match dialect {
        Dialect::OpenAiChat => Some("openai"),
        Dialect::AnthropicMessages => Some("anthropic"),
        _ => None,
    }
}

fn transport_for(dialect: Dialect) -> Option<&'static ProviderSpec> {
    match dialect {
        Dialect::OpenAiChat => rrouter_auth::get("openai"),
        Dialect::AnthropicMessages => rrouter_auth::get("anthropic"),
        _ => None,
    }
}

pub fn endpoint_for(
    spec: &ProviderSpec,
    override_url: Option<&str>,
    inbound: Dialect,
) -> (String, Dialect) {
    let (native, dialect) = match native_url(spec, inbound) {
        Some(url) => (url, inbound),
        None => (spec.base_url, spec.default_dialect),
    };
    let url = match override_url {
        Some(base) => rewrite_base(native, base),
        None => native.to_string(),
    };
    (rrouter_auth::with_query(&url, spec), dialect)
}

fn native_url(spec: &ProviderSpec, inbound: Dialect) -> Option<&'static str> {
    match inbound {
        Dialect::AnthropicMessages => spec.messages_url,
        Dialect::OpenAiResponses => spec.responses_url,
        Dialect::OpenAiChat if spec.default_dialect == Dialect::OpenAiChat => Some(spec.base_url),
        Dialect::OpenAiChat => None,
        Dialect::OpenAiEmbeddings => None,
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => None,
    }
}

pub(crate) fn rewrite_base(native: &str, override_base: &str) -> String {
    let (Ok(native_url), Ok(over)) = (
        reqwest::Url::parse(native),
        reqwest::Url::parse(override_base),
    ) else {
        return override_base.to_string();
    };
    let mut out = over;
    out.set_path(native_url.path());
    out.to_string()
}

pub(crate) fn provider_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
) -> rrouter_core::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in rrouter_auth::build_headers(spec, creds)? {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.append(name, value);
        }
    }
    Ok(headers)
}

pub(crate) fn opencode_session(client: Option<&HeaderMap>, affinity: u64) -> String {
    if let Some(value) = crate::headers::session_value(client, "x-opencode-session") {
        return value;
    }
    let mut digest = Sha256::new();
    digest.update(b"opencode-go\0rrouter\0");
    digest.update(affinity.to_le_bytes());
    let digest = digest.finalize();
    let mut out = String::with_capacity(36);
    out.push_str("ses_");
    use std::fmt::Write;
    for byte in &digest[..16] {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn response_text(value: &Value) -> Option<String> {
    let choice = value.get("choices")?.get(0)?;
    let content = choice.get("message").and_then(|m| m.get("content"));
    match content {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(parts)) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => choice
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

pub fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("custom");
    }
    out.truncate(48);
    out
}

pub struct ProviderCatalog {
    profiles: BTreeMap<String, ProviderProfile>,
    provider_codes: HashMap<String, String>,
    code_to_provider: BTreeMap<String, String>,
}

impl Default for ProviderCatalog {
    fn default() -> Self {
        let mut catalog = Self {
            profiles: BTreeMap::new(),
            provider_codes: HashMap::new(),
            code_to_provider: BTreeMap::new(),
        };
        for spec in rrouter_auth::all() {
            let code = default_code(spec.id);
            catalog
                .code_to_provider
                .insert(code.clone(), spec.id.to_string());
            catalog.provider_codes.insert(spec.id.to_string(), code);
        }
        catalog
    }
}

impl ProviderCatalog {
    pub async fn load(store: &Store) -> rrouter_core::Result<Self> {
        let mut catalog = Self {
            profiles: BTreeMap::new(),
            provider_codes: HashMap::new(),
            code_to_provider: BTreeMap::new(),
        };
        for spec in rrouter_auth::all() {
            store
                .seed_provider_profile(spec.id, &default_code(spec.id))
                .await?;
        }
        for profile in store.list_provider_profiles().await? {
            if profile.display.is_some()
                && (profile.base_url.is_none()
                    || profile.dialect.as_deref().and_then(parse_dialect).is_none())
            {
                continue;
            }
            catalog
                .provider_codes
                .insert(profile.provider.clone(), profile.code.clone());
            catalog
                .code_to_provider
                .insert(profile.code.clone(), profile.provider.clone());
            catalog.profiles.insert(profile.provider.clone(), profile);
        }
        let missing: Vec<(String, String)> = rrouter_auth::all()
            .filter(|spec| !catalog.provider_codes.contains_key(spec.id))
            .map(|spec| (spec.id.to_string(), default_code(spec.id)))
            .collect();
        for (provider, code) in missing {
            catalog
                .code_to_provider
                .insert(code.clone(), provider.clone());
            catalog.provider_codes.insert(provider, code);
        }
        Ok(catalog)
    }

    pub fn spec(&self, provider: &str) -> Option<&'static ProviderSpec> {
        if let Some(spec) = rrouter_auth::get(provider) {
            return Some(spec);
        }
        let profile = self.profiles.get(provider)?;
        transport_for(parse_dialect(profile.dialect.as_deref()?)?)
    }

    pub fn dialect(&self, provider: &str) -> Option<Dialect> {
        if let Some(spec) = rrouter_auth::get(provider) {
            return Some(spec.default_dialect);
        }
        parse_dialect(self.profiles.get(provider)?.dialect.as_deref()?)
    }

    pub fn code(&self, provider: &str) -> String {
        self.provider_codes
            .get(provider)
            .cloned()
            .unwrap_or_else(|| default_code(provider))
    }

    pub fn provider_for(&self, segment: &str) -> Option<String> {
        if self.spec(segment).is_some() {
            return Some(segment.to_string());
        }
        self.code_to_provider.get(segment).cloned()
    }

    pub fn profile(&self, provider: &str) -> Option<&ProviderProfile> {
        self.profiles.get(provider)
    }

    pub fn is_custom(&self, provider: &str) -> bool {
        self.profiles
            .get(provider)
            .is_some_and(|profile| profile.display.is_some())
    }

    pub fn customs(&self) -> impl Iterator<Item = &ProviderProfile> {
        self.profiles.values().filter(|p| p.display.is_some())
    }

    pub fn custom_base_url(&self, provider: &str) -> Option<&str> {
        self.profiles
            .get(provider)
            .filter(|profile| profile.display.is_some())
            .and_then(|profile| profile.base_url.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn providers_without_a_plain_model_list_cannot_be_fetched() {
        assert!(!can_list("codex"));
        assert!(!can_list("azure"));
        assert!(can_list("google-antigravity"));
        assert!(can_list("openai"));
        assert!(can_list("mistral"));
        assert!(can_list("claude"));
    }

    fn spec_with_api_version() -> ProviderSpec {
        ProviderSpec {
            id: "acme",
            display: "Acme AI",
            kind: rrouter_auth::registry::ProviderKind::ApiKey,
            base_url: "https://api.acme.ai/v1/chat/completions",
            base_url_requires_override: false,
            responses_url: None,
            models_url: None,
            messages_url: None,
            images_url: None,
            audio_speech_url: None,
            audio_transcriptions_url: None,
            audio_voices_url: None,
            default_dialect: Dialect::OpenAiChat,
            auth: rrouter_auth::registry::AuthStyle::Bearer,
            extra_headers: &[],
            auth_header: "",
            query: &[("api-version", "2024-10-21")],
            max_tokens_key: rrouter_translate::MaxTokensKey::MaxTokens,
            passthrough_headers: &[],
            default_max_tokens: None,
            refresh: None,
            profile_url: None,
            login: None,
            stream_only: false,
        }
    }

    #[test]
    fn endpoint_appends_a_manifest_declared_query_parameter() {
        let (url, dialect) = endpoint_for(&spec_with_api_version(), None, Dialect::OpenAiChat);
        assert_eq!(dialect, Dialect::OpenAiChat);
        assert!(
            url.ends_with("chat/completions?api-version=2024-10-21"),
            "{url}"
        );
    }

    #[test]
    fn endpoint_keeps_a_query_the_connection_already_sets() {
        let (url, _) = endpoint_for(
            &spec_with_api_version(),
            Some("http://127.0.0.1:9?api-version=preview"),
            Dialect::OpenAiChat,
        );
        assert!(url.contains("api-version=preview"), "{url}");
        assert_eq!(url.matches("api-version").count(), 1, "{url}");
        assert!(
            url.starts_with("http://127.0.0.1:9/v1/chat/completions"),
            "{url}"
        );
    }

    #[test]
    fn azure_declares_no_query_parameter() {
        let spec = rrouter_auth::get("azure").expect("azure manifest");
        assert!(spec.query.is_empty(), "the GA surface needs no api-version");
        let (url, _) = endpoint_for(spec, None, Dialect::OpenAiChat);
        assert!(!url.contains("api-version"), "{url}");
    }

    #[test]
    fn override_moves_origin_but_keeps_native_path() {
        assert_eq!(
            rewrite_base(
                "https://api.openai.com/v1/chat/completions",
                "http://127.0.0.1:9/"
            ),
            "http://127.0.0.1:9/v1/chat/completions"
        );
    }

    #[test]
    fn models_url_drops_operation_and_avoids_v1_v1() {
        assert_eq!(
            models_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.anthropic.com/v1/messages"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.githubcopilot.com/chat/completions"),
            "https://api.githubcopilot.com/v1/models"
        );
        assert_eq!(
            models_url("http://127.0.0.1:9/"),
            "http://127.0.0.1:9/v1/models"
        );
        assert_eq!(
            models_url("https://api.groq.com/openai/v1"),
            "https://api.groq.com/openai/v1/models"
        );
    }

    #[test]
    fn parse_models_dedupes_and_ignores_empty() {
        let body = json!({"data": [{"id": "a"}, {"id": "a"}, {"id": ""}, {"id": "b"}]});
        let parsed = parse_models(&body);
        assert_eq!(
            parsed
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        let parsed = parse_models(&json!(["x", "x", " "]));
        assert_eq!(
            parsed
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["x"]
        );
        assert!(parse_models(&json!({"nope": []})).is_empty());
    }

    #[test]
    fn parse_models_checked_reports_only_unreadable_entries() {
        let (parsed, complete) =
            parse_models_checked(&json!({"data": [{"id": "a"}, {"id": "a"}, "b", "b"]}));
        assert_eq!(
            parsed
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"],
            "duplicates still parse"
        );
        assert!(complete);

        let (parsed, complete) =
            parse_models_checked(&json!({"data": [{"id": "a"}, {"id": ""}, {"nope": 1}, 7]}));
        assert_eq!(parsed.len(), 1);
        assert!(!complete, "an id-less or non-object entry is unreadable");

        assert!(!parse_models_checked(&json!({"nope": []})).1);
    }

    #[test]
    fn has_more_pages_reads_the_common_continuation_keys() {
        assert!(!has_more_pages(&json!({"data": []})));
        assert!(!has_more_pages(&json!({"data": [], "has_more": false})));
        assert!(!has_more_pages(&json!({"data": [], "next": null})));
        assert!(!has_more_pages(&json!(["a"])));
        assert!(has_more_pages(&json!({"data": [], "has_more": true})));
        assert!(has_more_pages(
            &json!({"data": [], "next_page_token": "p2"})
        ));
        assert!(has_more_pages(&json!({"data": [], "next": "p2"})));
        assert!(has_more_pages(&json!({"data": [], "cursor": 9})));
        assert!(has_more_pages(&json!({"data": [], "nextPageToken": "p3"})));
        assert!(has_more_pages(&json!({"data": [], "next_cursor": "c3"})));
        assert!(
            !has_more_pages(&json!({"data": [], "next": ""})),
            "an empty continuation is not a next page"
        );
        assert!(!has_more_pages(
            &json!({"data": [], "next_page_token": false})
        ));
        assert!(!has_more_pages(
            &json!({"data": [], "has_more": false, "next": "p2"})
        ));
        assert!(!has_more_pages(&json!({"data": [], "next_cursor": null})));
    }

    #[test]
    fn parse_models_keeps_deepseek_limits_modalities_and_effort() {
        let body = json!({"object": "list", "data": [{
            "id": "deepseek-flash",
            "object": "model",
            "owned_by": "deepseek",
            "name": "DeepSeek-V4.1-Flash",
            "context_window": 1_048_576,
            "max_output_tokens": 393_216,
            "input_modalities": ["text", "image", "audio"],
            "output_modalities": ["text", "image"],
            "effort": {
                "supported_levels": ["low", "high", "max"],
                "default_level": "high",
                "ignored": true
            },
            "api_capabilities": {
                "anthropic_messages": {"system_prompt_update": "in-history"}
            }
        }]});
        let model = &parse_models(&body)[0];
        assert_eq!(model.display.as_deref(), Some("DeepSeek-V4.1-Flash"));
        assert_eq!(model.context, Some(1_048_576));
        assert_eq!(model.max_output, Some(393_216));
        assert_eq!(model.caps["vision"], true);
        assert_eq!(model.caps["audio_input"], true);
        assert_eq!(model.caps["image_output"], true);
        assert_eq!(model.caps["audio_output"], false);
        assert_eq!(
            model.caps["effort"],
            json!({"supported_levels": ["low", "high", "max"], "default_level": "high"})
        );
        assert_eq!(
            model.caps["api_capabilities"],
            json!({"anthropic_messages": {"system_prompt_update": "in-history"}})
        );
    }

    #[test]
    fn parse_models_reads_nested_limits_and_thinking_keys() {
        let body = json!({"data": [{
            "id": "core",
            "capabilities": {
                "vision": true,
                "pdf": true,
                "audioInput": false,
                "videoInput": false,
                "imageOutput": false,
                "audioOutput": false,
                "search": true,
                "tools": true,
                "reasoning": true,
                "thinkingFormat": "claude-adaptive",
                "thinkingCanDisable": true,
                "thinkingRange": null,
                "contextWindow": 200_000,
                "maxOutput": 128_000
            }
        }]});
        let model = &parse_models(&body)[0];
        assert_eq!(model.context, Some(200_000));
        assert_eq!(model.max_output, Some(128_000));
        assert_eq!(model.caps["vision"], true);
        assert_eq!(model.caps["audio_input"], false);
        assert_eq!(
            model.caps["native"],
            json!({
                "thinkingFormat": "claude-adaptive",
                "thinkingCanDisable": true,
                "thinkingRange": null
            })
        );
    }

    #[test]
    fn parse_models_leaves_an_id_only_list_unenriched() {
        let body = json!({"data": [{
            "id": "gpt-4.1", "object": "model", "created": 1, "owned_by": "system"
        }]});
        let model = &parse_models(&body)[0];
        assert_eq!(model.context, None);
        assert_eq!(model.max_output, None);
        assert_eq!(model.caps, json!({}));
    }

    #[test]
    fn parse_models_refuses_hostile_metadata() {
        let body = json!({"data": [{
            "id": "x",
            "context_window": 0,
            "max_output_tokens": -1,
            "effort": {"supported_levels": [1, 2]},
            "api_capabilities": "nope",
            "capabilities": {"thinkingFormat": 5, "tools": "yes"}
        }]});
        let model = &parse_models(&body)[0];
        assert_eq!(model.context, None);
        assert_eq!(model.max_output, None);
        assert_eq!(model.caps, json!({}));
    }
}
