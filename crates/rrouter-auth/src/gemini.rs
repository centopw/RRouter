use std::time::Duration;

use rrouter_core::{Error, Result};
use serde_json::{json, Value};

use crate::antigravity::extract_project;
use crate::registry::{LoginFlow, PkceFlow, RefreshBody, RefreshSpec};

pub const PROVIDER_ID: &str = "gemini-cli";

pub const CLIENT_ID_ENV: &str = "RROUTER_GEMINI_CLI_CLIENT_ID";
pub const CLIENT_SECRET_ENV: &str = "RROUTER_GEMINI_CLI_CLIENT_SECRET";

pub const MISSING_CLIENT_MESSAGE: &str = "Gemini CLI sign-in needs \
RROUTER_GEMINI_CLI_CLIENT_ID and RROUTER_GEMINI_CLI_CLIENT_SECRET \
(the installed-app client from the Gemini CLI project)";

pub const CLIENT_FROM_ENV: &str = "";

pub fn client() -> Result<(String, String)> {
    match (env_value(CLIENT_ID_ENV), env_value(CLIENT_SECRET_ENV)) {
        (Some(id), Some(secret)) => Ok((id, secret)),
        _ => Err(Error::BadRequest(MISSING_CLIENT_MESSAGE.to_string())),
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const HOST: &str = "https://cloudcode-pa.googleapis.com";
pub const CALLBACK_PATH: &str = "/oauth2callback";
pub const PROFILE_URL: &str = "https://www.googleapis.com/oauth2/v1/userinfo?alt=json";
pub const ENV_HOST: &str = "RROUTER_GEMINI_CCA_HOST";

pub const SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/userinfo.email \
https://www.googleapis.com/auth/userinfo.profile";

const LOAD_CODE_ASSIST_PATH: &str = "/v1internal:loadCodeAssist";
const ONBOARD_USER_PATH: &str = "/v1internal:onboardUser";
const ONBOARD_POLLS: usize = 5;
const ONBOARD_POLL_INTERVAL: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub const LOGIN: LoginFlow = LoginFlow::Pkce(PkceFlow {
    client_id: CLIENT_FROM_ENV,
    client_secret: None,
    authorize_url: AUTHORIZE_URL,
    token_url: TOKEN_URL,
    scope: SCOPES,
    fixed_port: None,
    redirect_host: "127.0.0.1",
    callback_path: CALLBACK_PATH,
    extra_params: &[("access_type", "offline"), ("prompt", "consent")],
    send_state: true,
    body: RefreshBody::Form,
});

pub const REFRESH: RefreshSpec = RefreshSpec {
    token_url: TOKEN_URL,
    client_id: CLIENT_FROM_ENV,
    client_secret: None,
    body: RefreshBody::Form,
};

pub fn host() -> String {
    std::env::var(ENV_HOST)
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| HOST.to_string())
}

fn metadata() -> Value {
    json!({
        "ideType": "IDE_UNSPECIFIED",
        "platform": "PLATFORM_UNSPECIFIED",
        "pluginType": "GEMINI"
    })
}

fn tier_id(load: &Value) -> String {
    let tiers = load.get("allowedTiers").and_then(Value::as_array);
    let chosen = tiers.and_then(|list| {
        list.iter()
            .find(|tier| tier.get("isDefault").and_then(Value::as_bool) == Some(true))
            .or_else(|| list.first())
    });
    chosen
        .and_then(|tier| {
            tier.get("tierId")
                .or_else(|| tier.get("id"))
                .and_then(Value::as_str)
        })
        .and_then(|tier| {
            let tier = tier.trim();
            (!tier.is_empty()).then(|| tier.to_string())
        })
        .unwrap_or_else(|| "free-tier".to_string())
}

pub async fn discover_project(http: &reqwest::Client, access_token: &str) -> Result<String> {
    discover_with(
        http,
        &host(),
        access_token,
        ONBOARD_POLLS,
        ONBOARD_POLL_INTERVAL,
    )
    .await
}

async fn discover_with(
    http: &reqwest::Client,
    host: &str,
    access_token: &str,
    polls: usize,
    interval: Duration,
) -> Result<String> {
    let load = post_json(
        http,
        &join(host, LOAD_CODE_ASSIST_PATH),
        access_token,
        &json!({ "metadata": metadata() }),
    )
    .await?;
    if let Some(project) = extract_project(&load) {
        return Ok(project);
    }

    let body = json!({
        "tierId": tier_id(&load),
        "metadata": metadata()
    });
    for attempt in 0..polls.max(1) {
        if attempt > 0 {
            tokio::time::sleep(interval).await;
        }
        let value = post_json(http, &join(host, ONBOARD_USER_PATH), access_token, &body).await?;
        if let Some(project) = extract_project(&value) {
            return Ok(project);
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            break;
        }
    }

    Err(Error::BadRequest(format!(
        "{PROVIDER_ID} sign-in found no Code Assist project; enable Gemini Code Assist for this \
         Google account at https://geminicli.com and sign in again"
    )))
}

async fn post_json(
    http: &reqwest::Client,
    url: &str,
    access_token: &str,
    body: &Value,
) -> Result<Value> {
    let resp = http
        .post(url)
        .bearer_auth(access_token)
        .header("accept", "application/json")
        .timeout(REQUEST_TIMEOUT)
        .json(body)
        .send()
        .await
        .map_err(transport)?;
    let status = resp.status();
    let text = resp.text().await.map_err(transport)?;
    if !status.is_success() {
        return Err(Error::Upstream {
            provider: PROVIDER_ID.to_string(),
            status: status.as_u16(),
            body: text.chars().take(512).collect(),
            payload: serde_json::from_str(&text).ok(),
        });
    }
    serde_json::from_str(&text).map_err(|e| Error::Upstream {
        provider: PROVIDER_ID.to_string(),
        status: status.as_u16(),
        body: format!("unparsable project response: {e}"),
        payload: None,
    })
}

fn transport(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(format!("{PROVIDER_ID} project request: {e}"))
    } else {
        Error::Transport(format!("{PROVIDER_ID} project request: {e}"))
    }
}

fn join(base: &str, path: &str) -> String {
    format!("{}{path}", base.trim_end_matches('/'))
}
