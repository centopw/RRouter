use std::collections::{BTreeMap, HashMap};

use rrouter_auth::ProviderSpec;
use rrouter_core::Dialect;
use rrouter_store::{ProviderProfile, Store};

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

impl crate::state::AppState {
    pub fn provider_spec(&self, provider: &str) -> Option<&'static ProviderSpec> {
        self.providers.read().ok()?.spec(provider)
    }

    pub fn provider_code(&self, provider: &str) -> String {
        self.providers
            .read()
            .map(|catalog| catalog.code(provider))
            .unwrap_or_else(|_| provider.to_string())
    }

    pub fn provider_currency(&self, provider: &str) -> (String, f64) {
        self.providers
            .read()
            .ok()
            .and_then(|catalog| {
                catalog
                    .profile(provider)
                    .map(|p| (p.currency.clone(), p.usd_rate))
            })
            .unwrap_or_else(|| ("USD".to_string(), 1.0))
    }

    pub fn provider_by_ref(&self, segment: &str) -> Option<String> {
        self.providers.read().ok()?.provider_for(segment)
    }

    pub fn provider_dialect(&self, provider: &str) -> Option<Dialect> {
        self.providers.read().ok()?.dialect(provider)
    }

    pub fn custom_base_url(&self, provider: &str) -> Option<String> {
        self.providers
            .read()
            .ok()?
            .custom_base_url(provider)
            .map(str::to_string)
    }

    pub fn provider_is_custom(&self, provider: &str) -> bool {
        self.providers
            .read()
            .is_ok_and(|catalog| catalog.is_custom(provider))
    }

    pub async fn reload_providers(&self) -> rrouter_core::Result<()> {
        let next = ProviderCatalog::load(self.store.as_ref()).await?;
        if let Ok(mut current) = self.providers.write() {
            *current = next;
        }
        Ok(())
    }
}
