pub mod antigravity;
pub mod credentials;
pub mod fresh;
pub mod gemini;
pub mod manifest;
pub mod oauth;
pub mod overrides;
pub mod qoder;
pub mod qwen;
pub mod registry;
pub mod request;
pub mod signin;

pub use credentials::Credentials;
pub use fresh::{
    CredentialStore, RefreshLockFuture, RefreshLockGuard, RefreshLockProvider, Refresher,
    GITHUB_COPILOT_TOKEN_URL, LEAD_SECS,
};
pub use oauth::{DeviceFlow, LoginFlow, PkceFlow, RefreshBody, RefreshSpec};
pub use overrides::{invalid_overrides, override_for, reload_overrides, OverrideKind};
pub use registry::{
    all, get, is_oauth, login_flow_for, search_spec, AuthStyle, ProviderKind, ProviderSpec,
    SearchSpec, PROVIDERS,
};
pub use request::{
    build_headers, capability_endpoint, effective_base_url, merge_client_headers, resolve_base_url,
    validate_base_url_override, with_query,
};
pub use signin::{Challenge, LoopbackServer, OAuthFlows, SignedIn};

#[cfg(test)]
pub(crate) static TEST_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
