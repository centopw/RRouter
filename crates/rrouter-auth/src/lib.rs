pub mod antigravity;
pub mod base_url;
pub mod credentials;
pub mod endpoint;
pub mod flows;
pub mod fresh;
pub mod gemini;
pub mod headers;
pub mod loopback;
pub mod manifest;
pub mod oauth;
pub mod overrides;
pub mod pkce;
pub mod qoder;
pub mod query;
pub mod qwen;
pub mod registry;

pub use base_url::{effective_base_url, validate_base_url_override};
pub use credentials::Credentials;
pub use endpoint::capability_endpoint;
pub use flows::{Challenge, OAuthFlows, SignedIn};
pub use fresh::{
    CredentialStore, RefreshLockFuture, RefreshLockGuard, RefreshLockProvider, Refresher,
    GITHUB_COPILOT_TOKEN_URL, LEAD_SECS,
};
pub use headers::{build_headers, merge_client_headers, resolve_base_url};
pub use loopback::LoopbackServer;
pub use oauth::{DeviceFlow, LoginFlow, PkceFlow, RefreshBody, RefreshSpec};
pub use overrides::{invalid_overrides, override_for, reload_overrides, OverrideKind};
pub use query::with_query;
pub use registry::{
    all, get, is_oauth, login_flow_for, search_spec, AuthStyle, ProviderKind, ProviderSpec,
    SearchSpec, PROVIDERS,
};

#[cfg(test)]
pub(crate) static TEST_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
