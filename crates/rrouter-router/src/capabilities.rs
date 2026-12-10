pub const QUANTIZATIONS: &[&str] = &["fp16", "bf16", "int8", "int4", "fp8"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub data_collection_deny: bool,
    pub zdr: bool,
    pub quantizations: &'static [&'static str],
    pub sampling_params: bool,
}

pub fn capabilities(provider: &str) -> ProviderCapabilities {
    match provider {
        "openai" | "anthropic" | "claude" => ProviderCapabilities {
            data_collection_deny: true,
            zdr: true,
            quantizations: &[],
            sampling_params: true,
        },
        "xai" | "mistral" | "groq" | "cerebras" | "together" | "deepseek" => ProviderCapabilities {
            data_collection_deny: true,
            zdr: false,
            quantizations: &[],
            sampling_params: true,
        },
        "codex" => ProviderCapabilities {
            data_collection_deny: false,
            zdr: false,
            quantizations: &[],
            sampling_params: false,
        },
        "openrouter" => ProviderCapabilities {
            data_collection_deny: false,
            zdr: false,
            quantizations: &[],
            sampling_params: true,
        },
        "ollama" => ProviderCapabilities {
            data_collection_deny: true,
            zdr: true,
            quantizations: QUANTIZATIONS,
            sampling_params: true,
        },
        _ => ProviderCapabilities {
            data_collection_deny: false,
            zdr: false,
            quantizations: &[],
            sampling_params: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_providers_promise_nothing() {
        let caps = capabilities("some-self-hosted-gateway");
        assert!(!caps.data_collection_deny);
        assert!(!caps.zdr);
        assert!(caps.quantizations.is_empty());
    }

    #[test]
    fn zdr_and_data_policy_are_only_claimed_where_contractual() {
        assert!(capabilities("anthropic").zdr);
        assert!(capabilities("claude").zdr);
        assert!(capabilities("openai").zdr);
        assert!(!capabilities("openrouter").zdr);
        assert!(!capabilities("openrouter").data_collection_deny);
        assert!(!capabilities("codex").data_collection_deny);
    }

    #[test]
    fn only_self_hosted_publishes_quantizations() {
        assert_eq!(capabilities("ollama").quantizations, QUANTIZATIONS);
        assert!(capabilities("openai").quantizations.is_empty());
    }

    #[test]
    fn codex_is_the_provider_that_drops_sampling_controls() {
        assert!(!capabilities("codex").sampling_params);
        assert!(capabilities("openai").sampling_params);
        assert!(capabilities("anthropic").sampling_params);
    }
}
