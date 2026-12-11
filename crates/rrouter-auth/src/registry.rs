use std::collections::HashMap;
use std::sync::LazyLock;

use rrouter_core::Dialect;

use crate::overrides::{override_for, OverrideKind};
use rrouter_translate::search::SearchMode;
use rrouter_translate::{MaxTokensKey, WireProfile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    OAuth,
    ApiKey,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthStyle {
    Bearer,
    XApiKey,
    ApiKeyHeader,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefreshBody {
    Json,
    Form,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshSpec {
    pub token_url: &'static str,
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub body: RefreshBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFlow {
    Pkce(PkceFlow),
    DeviceCode(DeviceFlow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PkceFlow {
    pub client_id: &'static str,
    pub client_secret: Option<&'static str>,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    pub scope: &'static str,
    pub fixed_port: Option<u16>,
    pub redirect_host: &'static str,
    pub callback_path: &'static str,
    pub extra_params: &'static [(&'static str, &'static str)],
    pub send_state: bool,
    pub body: RefreshBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFlow {
    pub client_id: &'static str,
    pub device_code_url: &'static str,
    pub token_url: &'static str,
    pub scope: &'static str,
    pub pkce: bool,
}

impl LoginFlow {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Pkce(_) => "pkce",
            Self::DeviceCode(_) => "device_code",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub display: &'static str,
    pub kind: ProviderKind,
    pub base_url: &'static str,
    pub base_url_requires_override: bool,
    pub responses_url: Option<&'static str>,
    pub models_url: Option<&'static str>,
    pub messages_url: Option<&'static str>,
    pub images_url: Option<&'static str>,
    pub audio_speech_url: Option<&'static str>,
    pub audio_transcriptions_url: Option<&'static str>,
    pub audio_voices_url: Option<&'static str>,
    pub default_dialect: Dialect,
    pub auth: AuthStyle,
    pub extra_headers: &'static [(&'static str, &'static str)],
    pub auth_header: &'static str,
    pub query: &'static [(&'static str, &'static str)],
    pub max_tokens_key: MaxTokensKey,
    pub passthrough_headers: &'static [&'static str],
    pub default_max_tokens: Option<u32>,
    pub refresh: Option<RefreshSpec>,
    pub profile_url: Option<&'static str>,
    pub login: Option<LoginFlow>,
    pub stream_only: bool,
}

impl ProviderSpec {
    pub const fn login_flow(&self) -> Option<LoginFlow> {
        self.login
    }

    pub const fn is_oauth(&self) -> bool {
        matches!(self.kind, ProviderKind::OAuth)
    }

    pub fn base_url_for<'a>(&'a self, override_url: Option<&'a str>) -> &'a str {
        override_url.unwrap_or(self.base_url)
    }

    pub fn rerank_url(&self) -> Option<&'static str> {
        rerank_endpoint(self.id)
    }

    pub fn files_url(&self) -> Option<&'static str> {
        files_endpoint(self.id)
    }

    pub fn batches_url(&self) -> Option<&'static str> {
        batches_endpoint(self.id)
    }

    pub fn wire_profile(&self) -> WireProfile {
        WireProfile::new(self.max_tokens_key, self.default_max_tokens)
    }
}

const ANTHROPIC_OAUTH_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CODEX_OAUTH_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

const CLAUDE_REFRESH: RefreshSpec = RefreshSpec {
    token_url: "https://api.anthropic.com/v1/oauth/token",
    client_id: ANTHROPIC_OAUTH_CLIENT,
    client_secret: None,
    body: RefreshBody::Json,
};

const CODEX_REFRESH: RefreshSpec = RefreshSpec {
    token_url: "https://auth.openai.com/oauth/token",
    client_id: CODEX_OAUTH_CLIENT,
    client_secret: None,
    body: RefreshBody::Form,
};

const GOOGLE_ANTIGRAVITY_REFRESH: RefreshSpec = RefreshSpec {
    token_url: crate::antigravity::TOKEN_URL,
    client_id: crate::antigravity::DEFAULT_CLIENT_ID,
    client_secret: Some(crate::antigravity::DEFAULT_CLIENT_SECRET),
    body: RefreshBody::Form,
};

const CLAUDE_HEADERS: &[(&str, &str)] = &[
    ("anthropic-version", "2023-06-01"),
    (
        "anthropic-beta",
        "oauth-2025-04-20,interleaved-thinking-2025-05-14",
    ),
    ("user-agent", "claude-cli/2.1.318 (external, cli)"),
];

const CODEX_HEADERS: &[(&str, &str)] = &[("originator", "codex_cli_rs"), ("version", "0.159.0")];

const GITHUB_HEADERS: &[(&str, &str)] = &[
    ("copilot-integration-id", "vscode-chat"),
    ("editor-version", "vscode/1.110.0"),
    ("X-Initiator", "user"),
];

const ANTHROPIC_HEADERS: &[(&str, &str)] = &[("anthropic-version", "2023-06-01")];

pub const CLAUDE_LOGIN: LoginFlow = LoginFlow::Pkce(PkceFlow {
    client_id: ANTHROPIC_OAUTH_CLIENT,
    client_secret: None,
    authorize_url: "https://claude.ai/oauth/authorize",
    token_url: "https://api.anthropic.com/v1/oauth/token",
    scope: "org:create_api_key user:profile user:inference",
    fixed_port: None,
    redirect_host: "localhost",
    callback_path: "/callback",
    extra_params: &[("code", "true")],
    send_state: true,
    body: RefreshBody::Json,
});

pub const CODEX_LOGIN: LoginFlow = LoginFlow::Pkce(PkceFlow {
    client_id: CODEX_OAUTH_CLIENT,
    client_secret: None,
    authorize_url: "https://auth.openai.com/oauth/authorize",
    token_url: "https://auth.openai.com/oauth/token",
    scope: "openid profile email offline_access",
    fixed_port: Some(1455),
    redirect_host: "127.0.0.1",
    callback_path: "/auth/callback",
    extra_params: &[
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "codex_cli_rs"),
    ],
    send_state: false,
    body: RefreshBody::Form,
});

pub const GITHUB_LOGIN: LoginFlow = LoginFlow::DeviceCode(DeviceFlow {
    client_id: "Iv1.b507a08c87ecfe98",
    device_code_url: "https://github.com/login/device/code",
    token_url: "https://github.com/login/oauth/access_token",
    scope: "read:user",
    pkce: false,
});

pub const GOOGLE_ANTIGRAVITY_LOGIN: LoginFlow = LoginFlow::Pkce(PkceFlow {
    client_id: crate::antigravity::DEFAULT_CLIENT_ID,
    client_secret: Some(crate::antigravity::DEFAULT_CLIENT_SECRET),
    authorize_url: crate::antigravity::AUTHORIZE_URL,
    token_url: crate::antigravity::TOKEN_URL,
    scope: crate::antigravity::SCOPES,
    fixed_port: None,
    redirect_host: "localhost",
    callback_path: crate::antigravity::CALLBACK_PATH,
    extra_params: &[("access_type", "offline"), ("prompt", "consent")],
    send_state: false,
    body: RefreshBody::Form,
});

pub const OPENROUTER_LOGIN: LoginFlow = LoginFlow::Pkce(PkceFlow {
    client_id: "",
    client_secret: None,
    authorize_url: "https://openrouter.ai/auth",
    token_url: "https://openrouter.ai/api/v1/auth/keys",
    scope: "",
    fixed_port: None,
    redirect_host: "localhost",
    callback_path: "/callback",
    extra_params: &[("key_label", "RRouter")],
    send_state: true,
    body: RefreshBody::Json,
});

pub static PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "claude",
        display: "Claude (Anthropic OAuth)",
        kind: ProviderKind::OAuth,
        base_url: "https://api.anthropic.com/v1/messages",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: Some("https://api.anthropic.com/v1/messages"),
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::AnthropicMessages,
        auth: AuthStyle::Bearer,
        extra_headers: CLAUDE_HEADERS,
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &["anthropic-beta"],
        default_max_tokens: Some(32_000),
        refresh: Some(CLAUDE_REFRESH),
        profile_url: Some("https://api.anthropic.com/api/oauth/profile"),
        stream_only: false,
        login: Some(CLAUDE_LOGIN),
    },
    ProviderSpec {
        id: "codex",
        display: "Codex (ChatGPT OAuth)",
        kind: ProviderKind::OAuth,
        base_url: "https://chatgpt.com/backend-api/codex/responses",
        base_url_requires_override: false,
        responses_url: Some("https://chatgpt.com/backend-api/codex/responses"),
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiResponses,
        auth: AuthStyle::Bearer,
        extra_headers: CODEX_HEADERS,
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxCompletionTokens,
        passthrough_headers: &["openai-beta", "x-codex-beta-features"],
        default_max_tokens: None,
        refresh: Some(CODEX_REFRESH),
        login: Some(CODEX_LOGIN),
        profile_url: Some("https://auth.openai.com/userinfo"),
        stream_only: true,
    },
    ProviderSpec {
        id: "github",
        display: "GitHub Copilot",
        kind: ProviderKind::OAuth,
        base_url: "https://api.githubcopilot.com/chat/completions",
        base_url_requires_override: false,
        responses_url: Some("https://api.githubcopilot.com/responses"),
        models_url: None,
        messages_url: Some("https://api.githubcopilot.com/v1/messages"),
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: GITHUB_HEADERS,
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxCompletionTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: Some(GITHUB_LOGIN),
        profile_url: Some("https://api.github.com/user"),
        stream_only: false,
    },
    ProviderSpec {
        id: crate::antigravity::PROVIDER_ID,
        display: "Google Antigravity",
        kind: ProviderKind::OAuth,
        base_url: rrouter_translate::google_cca::DAILY_HOST,
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::GoogleCodeAssist,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: Some(GOOGLE_ANTIGRAVITY_REFRESH),
        login: Some(GOOGLE_ANTIGRAVITY_LOGIN),
        profile_url: Some(crate::antigravity::PROFILE_URL),
        stream_only: false,
    },
    ProviderSpec {
        id: crate::gemini::PROVIDER_ID,
        display: "Gemini CLI (Google OAuth)",
        kind: ProviderKind::OAuth,
        base_url: crate::gemini::HOST,
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::GoogleCodeAssist,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: Some(crate::gemini::REFRESH),
        login: Some(crate::gemini::LOGIN),
        profile_url: Some(crate::gemini::PROFILE_URL),
        stream_only: false,
    },
    ProviderSpec {
        id: crate::qwen::PROVIDER_ID,
        display: "Qwen Code (Qwen OAuth)",
        kind: ProviderKind::OAuth,
        base_url: crate::qwen::CHAT_URL,
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: Some(crate::qwen::REFRESH),
        login: Some(crate::qwen::LOGIN),
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: crate::qoder::PROVIDER_ID,
        display: "Qoder",
        kind: ProviderKind::ApiKey,
        base_url: rrouter_translate::qoder::DEFAULT_BASE,
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::QoderAgent,
        auth: AuthStyle::None,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: true,
    },
    ProviderSpec {
        id: "openai",
        display: "OpenAI",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.openai.com/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: Some("https://api.openai.com/v1/responses"),
        models_url: None,
        messages_url: None,
        images_url: Some("https://api.openai.com/v1/images/generations"),
        audio_speech_url: Some("https://api.openai.com/v1/audio/speech"),
        audio_transcriptions_url: Some("https://api.openai.com/v1/audio/transcriptions"),
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxCompletionTokens,
        passthrough_headers: &["openai-beta", "x-codex-beta-features"],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "opencode",
        display: "OpenCode",
        kind: ProviderKind::ApiKey,
        base_url: "https://opencode.ai/inference/openai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: Some("https://opencode.ai/inference/openai/v1/responses"),
        models_url: Some("https://opencode.ai/inference/v1/models"),
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &["openai-beta"],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "anthropic",
        display: "Anthropic",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.anthropic.com/v1/messages",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: Some("https://api.anthropic.com/v1/messages"),
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::AnthropicMessages,
        auth: AuthStyle::XApiKey,
        extra_headers: ANTHROPIC_HEADERS,
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &["anthropic-beta"],
        default_max_tokens: Some(32_000),
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "opencode-go",
        display: "OpenCode Go",
        kind: ProviderKind::ApiKey,
        base_url: "https://opencode.ai/inference/go/openai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: Some("https://opencode.ai/inference/go/openai/v1/responses"),
        models_url: Some("https://opencode.ai/inference/go/v1/models"),
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &["openai-beta"],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "deepseek",
        display: "DeepSeek",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.deepseek.com/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "gemini",
        display: "Google Gemini",
        kind: ProviderKind::ApiKey,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "groq",
        display: "Groq",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.groq.com/openai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: Some("https://api.groq.com/openai/v1/audio/speech"),
        audio_transcriptions_url: Some("https://api.groq.com/openai/v1/audio/transcriptions"),
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "openrouter",
        display: "OpenRouter",
        kind: ProviderKind::ApiKey,
        base_url: "https://openrouter.ai/api/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: Some(OPENROUTER_LOGIN),
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "xai",
        display: "xAI",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.x.ai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: Some("https://api.x.ai/v1/responses"),
        models_url: None,
        messages_url: None,
        images_url: Some("https://api.x.ai/v1/images/generations"),
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "mistral",
        display: "Mistral",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.mistral.ai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "together",
        display: "Together AI",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.together.xyz/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: Some("https://api.together.xyz/v1/images/generations"),
        audio_speech_url: Some("https://api.together.xyz/v1/audio/speech"),
        audio_transcriptions_url: Some("https://api.together.xyz/v1/audio/transcriptions"),
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "cerebras",
        display: "Cerebras",
        kind: ProviderKind::ApiKey,
        base_url: "https://api.cerebras.ai/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: None,
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::Bearer,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
    ProviderSpec {
        id: "ollama",
        display: "Ollama (local)",
        kind: ProviderKind::Local,
        base_url: "http://localhost:11434/v1/chat/completions",
        base_url_requires_override: false,
        responses_url: None,
        models_url: Some("http://localhost:11434/api/tags"),
        messages_url: None,
        images_url: None,
        audio_speech_url: None,
        audio_transcriptions_url: None,
        audio_voices_url: None,
        default_dialect: Dialect::OpenAiChat,
        auth: AuthStyle::None,
        extra_headers: &[],
        auth_header: "",
        query: &[],
        max_tokens_key: MaxTokensKey::MaxTokens,
        passthrough_headers: &[],
        default_max_tokens: None,
        refresh: None,
        login: None,
        profile_url: None,
        stream_only: false,
    },
];

include!(concat!(env!("OUT_DIR"), "/community.rs"));

pub fn all() -> impl Iterator<Item = &'static ProviderSpec> {
    PROVIDERS.iter().chain(COMMUNITY_PROVIDERS.iter())
}

static BY_ID: LazyLock<HashMap<&'static str, &'static ProviderSpec>> = LazyLock::new(|| {
    let all: Vec<_> = all().collect();
    let mut map = HashMap::with_capacity(all.len());
    for spec in all {
        map.insert(spec.id, spec);
    }
    map
});

pub fn get(id: &str) -> Option<&'static ProviderSpec> {
    BY_ID.get(id).copied()
}

pub fn login_flow_for(provider: &str) -> Option<LoginFlow> {
    let flow = get(provider)?.login?;
    Some(match flow {
        LoginFlow::Pkce(mut p) => {
            if let Some(url) = override_for(provider, OverrideKind::Authorize) {
                p.authorize_url = url;
            }
            if let Some(url) = override_for(provider, OverrideKind::Token) {
                p.token_url = url;
            }
            LoginFlow::Pkce(p)
        }
        LoginFlow::DeviceCode(mut d) => {
            if let Some(url) = override_for(provider, OverrideKind::Token) {
                d.token_url = url;
            }
            if let Some(url) = override_for(provider, OverrideKind::Device) {
                d.device_code_url = url;
            }
            LoginFlow::DeviceCode(d)
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchSpec {
    pub mode: SearchMode,
    pub default_model: &'static str,
}

pub fn search_spec(provider: &str) -> Option<SearchSpec> {
    match provider {
        "claude" | "anthropic" => Some(SearchSpec {
            mode: SearchMode::Anthropic,
            default_model: "claude-sonnet-4-5",
        }),
        "openai" => Some(SearchSpec {
            mode: SearchMode::OpenAiResponses,
            default_model: "gpt-5-mini",
        }),
        "codex" => Some(SearchSpec {
            mode: SearchMode::OpenAiResponses,
            default_model: "gpt-5.6-luna",
        }),
        "xai" => Some(SearchSpec {
            mode: SearchMode::OpenAiResponses,
            default_model: "grok-4",
        }),
        "gemini" => Some(SearchSpec {
            mode: SearchMode::Gemini,
            default_model: "gemini-2.5-flash",
        }),
        _ => None,
    }
}

const CORE_RERANK: &[(&str, &str)] = &[];

pub fn rerank_endpoint(provider: &str) -> Option<&'static str> {
    CORE_RERANK
        .iter()
        .chain(COMMUNITY_RERANK.iter())
        .find(|(id, _)| *id == provider)
        .map(|(_, url)| *url)
}

const CORE_FILES: &[(&str, &str)] = &[("openai", "https://api.openai.com/v1/files")];

const CORE_BATCHES: &[(&str, &str)] = &[("openai", "https://api.openai.com/v1/batches")];

fn capability(
    table: &'static [(&'static str, &'static str)],
    provider: &str,
) -> Option<&'static str> {
    table
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, url)| *url)
}

pub fn files_endpoint(provider: &str) -> Option<&'static str> {
    capability(CORE_FILES, provider).or_else(|| capability(COMMUNITY_FILES, provider))
}

pub fn batches_endpoint(provider: &str) -> Option<&'static str> {
    capability(CORE_BATCHES, provider).or_else(|| capability(COMMUNITY_BATCHES, provider))
}

pub fn is_oauth(id: &str) -> bool {
    get(id).is_some_and(ProviderSpec::is_oauth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_reachable() {
        let all: Vec<_> = all().collect();
        for (i, spec) in all.iter().enumerate() {
            assert!(
                get(spec.id).is_some_and(|s| std::ptr::eq(s, *spec)),
                "{} not reachable",
                spec.id
            );
            assert_eq!(BY_ID.len(), all.len());
            assert!(
                all[..i].iter().all(|p| p.id != spec.id),
                "duplicate id {}",
                spec.id
            );
        }
    }

    #[test]
    fn no_trailing_slash_and_expected_styles() {
        for spec in PROVIDERS {
            assert!(!spec.base_url.ends_with('/'), "{} base_url", spec.id);
            assert_eq!(
                spec.is_oauth(),
                matches!(spec.kind, ProviderKind::OAuth),
                "{}",
                spec.id
            );
        }
        assert!(is_oauth("claude"));
        assert!(is_oauth("codex"));
        assert!(is_oauth("github"));
        assert!(is_oauth("google-antigravity"));
        assert!(!is_oauth("openai"));
        assert!(!is_oauth("anthropic"));
        assert!(!is_oauth("ollama"));
        assert!(get("nope").is_none());
    }

    #[test]
    fn transport_table_matches_spec() {
        let claude = get("claude").expect("claude");
        assert_eq!(claude.base_url, "https://api.anthropic.com/v1/messages");
        assert_eq!(claude.default_dialect, Dialect::AnthropicMessages);
        assert_eq!(claude.refresh.map(|r| r.body), Some(RefreshBody::Json));

        let codex = get("codex").expect("codex");
        assert_eq!(
            codex.base_url,
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(codex.default_dialect, Dialect::OpenAiResponses);
        assert_eq!(codex.refresh.map(|r| r.body), Some(RefreshBody::Form));

        let github = get("github").expect("github");
        assert_eq!(
            github.responses_url,
            Some("https://api.githubcopilot.com/responses")
        );
        assert_eq!(
            github.messages_url,
            Some("https://api.githubcopilot.com/v1/messages")
        );

        let ollama = get("ollama").expect("ollama");
        assert_eq!(ollama.kind, ProviderKind::Local);
        assert_eq!(ollama.auth, AuthStyle::None);

        for spec in PROVIDERS {
            match spec.kind {
                ProviderKind::OAuth if spec.id == "github" => assert!(spec.refresh.is_none()),
                ProviderKind::OAuth => assert!(spec.refresh.is_some(), "{}", spec.id),
                ProviderKind::ApiKey | ProviderKind::Local => {
                    assert!(spec.refresh.is_none(), "{}", spec.id)
                }
            }
        }
    }

    #[test]
    fn opencode_go_is_a_separate_transport_from_paid_opencode() {
        let go = get("opencode-go").expect("opencode-go");
        assert_eq!(go.display, "OpenCode Go");
        assert_eq!(
            go.base_url,
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        );
        assert_eq!(
            go.responses_url,
            Some("https://opencode.ai/inference/go/openai/v1/responses")
        );
        assert_eq!(
            go.models_url,
            Some("https://opencode.ai/inference/go/v1/models")
        );
        assert_eq!(go.messages_url, None);
        assert_eq!(go.auth, AuthStyle::Bearer);
        assert_eq!(go.default_dialect, Dialect::OpenAiChat);

        let paid = get("opencode").expect("opencode");
        assert_eq!(
            paid.base_url,
            "https://opencode.ai/inference/openai/v1/chat/completions"
        );
        assert_ne!(paid.base_url, go.base_url);
    }

    #[test]
    fn native_search_specs_name_an_endpoint_and_a_default_model() {
        for provider in ["claude", "anthropic", "openai", "codex", "xai", "gemini"] {
            let spec = get(provider).unwrap_or_else(|| panic!("{provider}"));
            let search = search_spec(provider).unwrap_or_else(|| panic!("{provider} search"));
            assert!(!search.default_model.is_empty(), "{provider}");
            match search.mode {
                SearchMode::Anthropic => assert!(
                    spec.messages_url.is_some(),
                    "{provider} searches through Messages"
                ),
                SearchMode::OpenAiResponses => assert!(
                    spec.responses_url.is_some(),
                    "{provider} searches through Responses"
                ),
                SearchMode::Gemini => {}
            }
        }
        assert!(search_spec("groq").is_none());
        assert_eq!(
            get("xai").expect("xai").responses_url,
            Some("https://api.x.ai/v1/responses")
        );
    }

    #[test]
    fn google_antigravity_is_a_cca_oauth_provider() {
        let spec = get("google-antigravity").expect("google-antigravity");
        assert_eq!(spec.display, "Google Antigravity");
        assert_eq!(spec.kind, ProviderKind::OAuth);
        assert_eq!(spec.auth, AuthStyle::Bearer);
        assert_eq!(spec.default_dialect, Dialect::GoogleCodeAssist);
        assert_eq!(spec.base_url, "https://daily-cloudcode-pa.googleapis.com");
        assert_eq!(spec.profile_url, Some(crate::antigravity::PROFILE_URL));
        assert_eq!(spec.models_url, None);

        let LoginFlow::Pkce(login) = spec.login.expect("login") else {
            panic!("antigravity signs in with PKCE");
        };
        assert_eq!(
            login.authorize_url,
            "https://accounts.google.com/o/oauth2/v2/auth"
        );
        assert_eq!(login.token_url, "https://oauth2.googleapis.com/token");
        assert_eq!(
            login.fixed_port, None,
            "the desktop client accepts any loopback port"
        );
        assert_eq!(login.redirect_host, "localhost");
        assert_eq!(login.callback_path, "/callback");
        assert_eq!(login.body, RefreshBody::Form);
        assert_eq!(login.client_id, crate::antigravity::DEFAULT_CLIENT_ID);
        assert_eq!(
            login.client_secret,
            Some(crate::antigravity::DEFAULT_CLIENT_SECRET)
        );
        for scope in [
            "cloud-platform",
            "userinfo.email",
            "userinfo.profile",
            "cclog",
            "experimentsandconfigs",
        ] {
            assert!(
                login.scope.contains(scope),
                "missing scope {scope}: {}",
                login.scope
            );
        }
        assert!(login.extra_params.contains(&("access_type", "offline")));
        assert!(login.extra_params.contains(&("prompt", "consent")));

        let refresh = spec.refresh.expect("refresh");
        assert_eq!(refresh.token_url, "https://oauth2.googleapis.com/token");
        assert_eq!(refresh.client_id, crate::antigravity::DEFAULT_CLIENT_ID);
        assert_eq!(
            refresh.client_secret,
            Some(crate::antigravity::DEFAULT_CLIENT_SECRET)
        );
        assert_eq!(refresh.body, RefreshBody::Form);
    }

    #[test]
    fn gemini_cli_reuses_the_installed_app_pkce_flow() {
        let spec = get("gemini-cli").expect("gemini-cli");
        assert_eq!(spec.kind, ProviderKind::OAuth);
        assert_eq!(spec.auth, AuthStyle::Bearer);
        assert_eq!(spec.default_dialect, Dialect::GoogleCodeAssist);
        assert_eq!(spec.base_url, "https://cloudcode-pa.googleapis.com");
        assert_eq!(spec.profile_url, Some(crate::gemini::PROFILE_URL));

        let LoginFlow::Pkce(login) = spec.login.expect("login") else {
            panic!("gemini-cli signs in with PKCE");
        };
        assert_eq!(
            login.authorize_url,
            "https://accounts.google.com/o/oauth2/v2/auth"
        );
        assert_eq!(login.token_url, "https://oauth2.googleapis.com/token");
        assert_eq!(login.client_id, crate::gemini::CLIENT_FROM_ENV);
        assert_eq!(login.client_secret, None);
        assert_eq!(login.redirect_host, "127.0.0.1");
        assert_eq!(login.callback_path, "/oauth2callback");
        assert_eq!(
            login.fixed_port, None,
            "the CLI binds any free loopback port"
        );
        assert_eq!(login.body, RefreshBody::Form);
        assert!(login.send_state);
        assert!(login.extra_params.contains(&("access_type", "offline")));
        for scope in ["cloud-platform", "userinfo.email", "userinfo.profile"] {
            assert!(
                login.scope.contains(scope),
                "missing scope {scope}: {}",
                login.scope
            );
        }

        let refresh = spec.refresh.expect("refresh");
        assert_eq!(refresh.token_url, "https://oauth2.googleapis.com/token");
        assert_eq!(refresh.client_id, crate::gemini::CLIENT_FROM_ENV);
        assert_eq!(
            refresh.client_secret, None,
            "the installed-app secret comes from RROUTER_GEMINI_CLI_CLIENT_SECRET"
        );
        assert_eq!(refresh.body, RefreshBody::Form);
    }

    #[test]
    fn qwen_code_signs_in_with_a_pkce_device_code() {
        let spec = get("qwen-code").expect("qwen-code");
        assert_eq!(spec.kind, ProviderKind::OAuth);
        assert_eq!(spec.auth, AuthStyle::Bearer);
        assert_eq!(spec.default_dialect, Dialect::OpenAiChat);
        assert_eq!(spec.base_url, "https://portal.qwen.ai/v1/chat/completions");
        assert_eq!(spec.profile_url, None);

        let LoginFlow::DeviceCode(login) = spec.login.expect("login") else {
            panic!("qwen-code signs in with a device code");
        };
        assert_eq!(login.client_id, crate::qwen::CLIENT_ID);
        assert_eq!(
            login.device_code_url,
            "https://chat.qwen.ai/api/v1/oauth2/device/code"
        );
        assert_eq!(login.token_url, "https://chat.qwen.ai/api/v1/oauth2/token");
        assert!(login.pkce, "Qwen binds the device code to a PKCE verifier");
        assert_eq!(login.scope, "openid profile email model.completion");

        let refresh = spec.refresh.expect("refresh");
        assert_eq!(refresh.token_url, login.token_url);
        assert_eq!(refresh.client_id, crate::qwen::CLIENT_ID);
        assert_eq!(refresh.client_secret, None);
        assert_eq!(refresh.body, RefreshBody::Form);
    }

    #[test]
    fn qoder_is_an_upstream_only_dialect_with_no_bearer() {
        let spec = get("qoder").expect("qoder");
        assert_eq!(spec.display, "Qoder");
        assert_eq!(spec.kind, ProviderKind::ApiKey);
        assert_eq!(spec.default_dialect, Dialect::QoderAgent);
        assert_eq!(spec.base_url, "https://api3.qoder.sh");
        assert_eq!(spec.auth, AuthStyle::None);
        assert!(spec.login.is_none(), "no OAuth flow is implemented");
        assert!(spec.refresh.is_none());
        assert!(spec.stream_only, "the endpoint is SSE-only");
        assert_eq!(spec.models_url, None, "the catalog is COSY-signed");
    }

    #[test]
    fn wire_shape_is_declared_for_every_provider() {
        for spec in all() {
            if spec.auth == AuthStyle::ApiKeyHeader {
                assert!(
                    !spec.auth_header.is_empty(),
                    "{} uses api-key auth but names no header",
                    spec.id
                );
                assert!(
                    spec.auth_header
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                    "{} auth_header `{}` is not a header name",
                    spec.id,
                    spec.auth_header
                );
                assert_ne!(
                    spec.auth_header, "authorization",
                    "{} must use bearer auth for Authorization",
                    spec.id
                );
            } else {
                assert!(
                    spec.auth_header.is_empty(),
                    "{} names an auth header without api-key auth",
                    spec.id
                );
            }
            for (name, value) in spec.query {
                assert!(
                    !name.is_empty()
                        && !value.is_empty()
                        && value.chars().all(
                            |c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-')
                        ),
                    "{} query `{name}` is not a literal parameter",
                    spec.id
                );
            }
            for name in spec.passthrough_headers {
                assert!(
                    matches!(
                        *name,
                        "anthropic-beta" | "openai-beta" | "x-codex-beta-features"
                    ),
                    "{} would forward {name}",
                    spec.id
                );
            }
        }
    }

    #[test]
    fn only_the_openai_surface_uses_max_completion_tokens() {
        for spec in all() {
            let expected = match spec.id {
                "openai" | "codex" | "github" | "azure" => MaxTokensKey::MaxCompletionTokens,
                _ => MaxTokensKey::MaxTokens,
            };
            assert_eq!(spec.max_tokens_key, expected, "{}", spec.id);
        }
        let claude = get("claude").expect("claude").wire_profile();
        assert_eq!(claude.max_tokens_key, MaxTokensKey::MaxTokens);
        assert_eq!(claude.default_max_tokens, Some(32_000));
        assert_eq!(
            get("mistral")
                .expect("mistral")
                .wire_profile()
                .default_max_tokens,
            None
        );
    }

    #[test]
    fn passthrough_headers_are_protocol_betas_only() {
        assert_eq!(
            get("claude").expect("claude").passthrough_headers,
            &["anthropic-beta"]
        );
        assert_eq!(
            get("openai").expect("openai").passthrough_headers,
            &["openai-beta", "x-codex-beta-features"]
        );
        assert_eq!(
            get("codex").expect("codex").passthrough_headers,
            &["openai-beta", "x-codex-beta-features"]
        );
        assert!(get("mistral")
            .expect("mistral")
            .passthrough_headers
            .is_empty());
        assert!(get("github")
            .expect("github")
            .passthrough_headers
            .is_empty());
    }

    #[test]
    fn only_openai_declares_files_and_batches() {
        assert_eq!(
            get("openai").expect("openai").files_url(),
            Some("https://api.openai.com/v1/files")
        );
        assert_eq!(
            get("openai").expect("openai").batches_url(),
            Some("https://api.openai.com/v1/batches")
        );
        assert_eq!(
            files_endpoint("openai"),
            Some("https://api.openai.com/v1/files")
        );
        assert_eq!(
            batches_endpoint("openai"),
            Some("https://api.openai.com/v1/batches")
        );

        for id in ["mistral", "together", "claude", "azure", "cohere", "jina"] {
            let spec = get(id).expect(id);
            assert_eq!(spec.files_url(), None, "{id}");
            assert_eq!(spec.batches_url(), None, "{id}");
            assert_eq!(files_endpoint(id), None, "{id}");
            assert_eq!(batches_endpoint(id), None, "{id}");
        }

        for (id, url) in CORE_FILES.iter().chain(CORE_BATCHES) {
            assert!(get(id).is_some(), "{id} is not a provider");
            assert!(url.starts_with("https://"), "{id}");
            assert!(!url.ends_with('/') && !url.contains('?'), "{id}");
        }
    }

    #[test]
    fn endpoint_overrides_apply_and_reject_insecure_hosts() {
        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("registry::tests::override_probe")
            .arg("--nocapture")
            .env(
                "RROUTER_OAUTH_OVERRIDE_CLAUDE_AUTHORIZE",
                "https://oauth.example.test/authorize",
            )
            .env(
                "RROUTER_OAUTH_OVERRIDE_CODEX_TOKEN",
                "http://oauth.example.test/token",
            )
            .env_remove("RROUTER_ALLOW_INSECURE_OAUTH")
            .output()
            .expect("run override probe");
        assert!(
            output.status.success(),
            "override probe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn override_probe() {
        if std::env::var("RROUTER_OAUTH_OVERRIDE_CLAUDE_AUTHORIZE").as_deref()
            != Ok("https://oauth.example.test/authorize")
        {
            return;
        }
        let flow = login_flow_for("claude").expect("claude login flow");
        let LoginFlow::Pkce(flow) = flow else {
            panic!("claude must use PKCE");
        };
        assert_eq!(flow.authorize_url, "https://oauth.example.test/authorize");
        assert_eq!(flow.token_url, "https://api.anthropic.com/v1/oauth/token");
        assert!(crate::invalid_overrides()
            .iter()
            .any(|entry| entry.contains("RROUTER_OAUTH_OVERRIDE_CODEX_TOKEN")));
    }
}
