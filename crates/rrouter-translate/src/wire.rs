pub const DEFAULT_MAX_TOKENS: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaxTokensKey {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
}

impl MaxTokensKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MaxTokens => "max_tokens",
            Self::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireProfile {
    pub max_tokens_key: MaxTokensKey,
    pub default_max_tokens: Option<u32>,
    pub auto_cache: bool,
}

impl Default for WireProfile {
    fn default() -> Self {
        Self::new(MaxTokensKey::default(), None)
    }
}

impl WireProfile {
    pub const fn new(max_tokens_key: MaxTokensKey, default_max_tokens: Option<u32>) -> Self {
        Self {
            max_tokens_key,
            default_max_tokens,
            auto_cache: true,
        }
    }

    pub const fn with_auto_cache(mut self, auto_cache: bool) -> Self {
        self.auto_cache = auto_cache;
        self
    }

    pub fn max_tokens(&self, requested: Option<u32>) -> u32 {
        self.max_tokens_opt(requested).unwrap_or(DEFAULT_MAX_TOKENS)
    }

    pub fn max_tokens_opt(&self, requested: Option<u32>) -> Option<u32> {
        requested.or(self.default_max_tokens)
    }
}
