use serde::Deserialize;
use serde_json::{Map, Value};

const VENDORED_FREE_TIERS: &str = include_str!("../../data/free-tiers.json");

#[derive(Debug, Clone, Deserialize)]
pub struct VendoredUpstream {
    pub repo: String,
    pub sha: String,
    pub reviewed_at: String,
    pub license: String,
    pub copyright: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VendoredProvider {
    pub id: String,
    pub base_url: String,
    pub auth: String,
    pub free_rule: String,
    pub pool: String,
    #[serde(default)]
    pub provider_caps: Option<VendoredProviderCaps>,
    #[serde(default)]
    pub quota_headers: Map<String, Value>,
    pub tos: String,
    pub src: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VendoredProviderCaps {
    #[serde(default)]
    pub rpd: Option<u32>,
    #[serde(default)]
    pub rpd_low_credit: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VendoredModel {
    pub provider: String,
    pub model: String,
    pub rpm: Option<u32>,
    pub rpd: Option<u32>,
    pub tpm: Option<u32>,
    pub tpd: Option<u32>,
    pub context: Option<u32>,
    pub as_of: String,
    pub src: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VendoredFreeTiers {
    pub upstream: VendoredUpstream,
    pub providers: Vec<VendoredProvider>,
    pub models: Vec<VendoredModel>,
}

pub fn vendored_free_tiers() -> &'static VendoredFreeTiers {
    static TIERS: std::sync::LazyLock<VendoredFreeTiers> = std::sync::LazyLock::new(|| {
        serde_json::from_str(VENDORED_FREE_TIERS).expect("data/free-tiers.json must parse")
    });
    &TIERS
}

pub fn vendored_free_rule(provider: &str) -> Option<&'static str> {
    vendored_free_tiers()
        .providers
        .iter()
        .find(|p| p.id == provider)
        .map(|p| p.free_rule.as_str())
}

pub fn whole_key_free_model(provider: &str, model: &str) -> bool {
    vendored_free_rule(provider) == Some("all-models-on-free-key")
        && vendored_model_limits(provider, model).is_some()
}

pub fn vendored_model_limits(provider: &str, model: &str) -> Option<&'static VendoredModel> {
    let normalized = rrouter_router::free_mode::normalize_model_key(provider, model);
    vendored_free_tiers()
        .models
        .iter()
        .find(|m| m.provider == provider && m.model == normalized)
}

pub fn effective_model_limits(
    rotation: &rrouter_router::FreeRotation,
    provider: &str,
    model: &str,
) -> rrouter_router::free_mode::ModelLimits {
    let base = vendored_model_limits(provider, model)
        .map(|row| rrouter_router::free_mode::ModelLimits {
            rpm: row.rpm.map(u64::from),
            rpd: row.rpd.map(u64::from),
            tpm: row.tpm.map(u64::from),
            tpd: row.tpd.map(u64::from),
        })
        .unwrap_or_default();
    let learned = rotation.learned_model_limits(provider, model);
    rrouter_router::free_mode::ModelLimits::merge_tighter(base, learned)
}

pub fn vendored_provider_daily_cap(provider: &str, low_credit: bool) -> Option<u32> {
    let caps = vendored_free_tiers()
        .providers
        .iter()
        .find(|p| p.id == provider)?
        .provider_caps
        .as_ref()?;
    if low_credit {
        caps.rpd_low_credit.or(caps.rpd)
    } else {
        caps.rpd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_free_tiers_parse_and_expose_rules_and_limits() {
        let tiers = vendored_free_tiers();
        assert_eq!(
            tiers.upstream.repo,
            "https://github.com/tashfeenahmed/freellmapi"
        );
        assert_eq!(
            tiers.upstream.sha,
            "6daa81b8def6a7e1d99fd67a611779913c287076"
        );
        assert_eq!(tiers.upstream.license, "MIT");
        assert!(tiers.upstream.paths.len() >= 8, "tracked paths recorded");

        assert_eq!(vendored_free_rule("groq"), Some("all-models-on-free-key"));
        assert_eq!(
            vendored_free_rule("cerebras"),
            Some("all-models-on-free-key")
        );
        assert_eq!(vendored_free_rule("gemini"), Some("all-models-on-free-key"));
        assert_eq!(
            vendored_free_rule("mistral"),
            Some("all-models-on-free-key")
        );
        assert_eq!(vendored_free_rule("openrouter"), Some("id-suffix:free"));
        assert_eq!(vendored_free_rule("opencode"), None);

        let openrouter = tiers
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .expect("openrouter");
        let caps = openrouter.provider_caps.as_ref().expect("caps");
        assert_eq!(caps.rpd, Some(1000));
        assert_eq!(caps.rpd_low_credit, Some(50));

        let groq = vendored_model_limits("groq", "llama-3.3-70b-versatile").expect("groq row");
        assert_eq!(groq.rpm, Some(30));
        assert_eq!(groq.rpd, Some(1000));
        assert_eq!(groq.tpm, Some(12000));
        assert_eq!(groq.tpd, Some(100000));
        assert_eq!(groq.context, Some(131072));

        let gemini = vendored_model_limits("gemini", "gemini-2.5-flash").expect("gemini row");
        assert_eq!(gemini.rpd, Some(20));

        let cerebras = vendored_model_limits("cerebras", "gpt-oss-120b").expect("cerebras row");
        assert_eq!(cerebras.rpm, Some(5));
        assert_eq!(cerebras.rpd, Some(2400));
        assert_eq!(cerebras.tpm, Some(30000));
        assert_eq!(cerebras.tpd, Some(1000000));
        assert!(vendored_model_limits("cerebras", "qwen-3-coder-480b").is_none());

        let mistral =
            vendored_model_limits("mistral", "mistral-large-latest").expect("mistral row");
        assert_eq!(mistral.context, Some(262144));

        assert!(vendored_model_limits("groq", "does-not-exist").is_none());
    }

    #[test]
    fn whole_key_free_model_widens_only_vendored_rows() {
        assert!(whole_key_free_model("groq", "llama-3.3-70b-versatile"));
        assert!(whole_key_free_model("gemini", "gemini-2.5-flash"));
        assert!(!whole_key_free_model("gemini", "gemini-2.5-pro"));
        assert!(!whole_key_free_model("groq", "gpt-5-expensive"));

        assert!(!whole_key_free_model(
            "openrouter",
            "llama-3.3-70b-versatile"
        ));
        assert!(!whole_key_free_model("opencode", "llama-3.3-70b-versatile"));
        assert!(!whole_key_free_model("unknown", "llama-3.3-70b-versatile"));
    }

    #[test]
    fn vendored_provider_daily_cap_selects_the_tier() {
        assert_eq!(vendored_provider_daily_cap("openrouter", false), Some(1000));
        assert_eq!(vendored_provider_daily_cap("openrouter", true), Some(50));
        assert_eq!(vendored_provider_daily_cap("groq", false), None);
        assert_eq!(vendored_provider_daily_cap("gemini", true), None);
        assert_eq!(vendored_provider_daily_cap("unknown", false), None);
    }

    #[test]
    fn vendored_gemini_normalizes_models_prefix_and_keeps_paid_out() {
        assert!(whole_key_free_model("gemini", "gemini-2.5-flash"));
        assert!(whole_key_free_model("gemini", "models/gemini-2.5-flash"));
        assert_eq!(
            vendored_model_limits("gemini", "models/gemini-2.5-flash").and_then(|m| m.rpd),
            Some(20)
        );
        assert!(!whole_key_free_model("gemini", "models/gemini-2.5-pro"));
        assert!(!whole_key_free_model("gemini", "models/text-embedding-004"));
    }
}
