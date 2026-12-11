use crate::registry::{DeviceFlow, LoginFlow, RefreshBody, RefreshSpec};

pub const PROVIDER_ID: &str = "qwen-code";

pub const CLIENT_ID: &str = "f0304373b74a44d2b584a3fb70ca9e56";

pub const DEVICE_CODE_URL: &str = "https://chat.qwen.ai/api/v1/oauth2/device/code";
pub const TOKEN_URL: &str = "https://chat.qwen.ai/api/v1/oauth2/token";
pub const CHAT_URL: &str = "https://portal.qwen.ai/v1/chat/completions";
pub const SCOPES: &str = "openid profile email model.completion";

pub const LOGIN: LoginFlow = LoginFlow::DeviceCode(DeviceFlow {
    client_id: CLIENT_ID,
    device_code_url: DEVICE_CODE_URL,
    token_url: TOKEN_URL,
    scope: SCOPES,
    pkce: true,
});

pub const REFRESH: RefreshSpec = RefreshSpec {
    token_url: TOKEN_URL,
    client_id: CLIENT_ID,
    client_secret: None,
    body: RefreshBody::Form,
};

pub const RESOURCE_URL_KEY: &str = "resource_url";
