use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copilot_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copilot_expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub free_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Credentials {
    pub fn has_proxy(&self) -> bool {
        self.proxy_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|url| !url.is_empty())
    }

    pub fn proxy_masked(&self) -> Option<String> {
        let url = self.proxy_url.as_deref()?.trim();
        if url.is_empty() {
            return None;
        }
        let (scheme, rest) = match url.split_once("://") {
            Some((scheme, rest)) => (Some(scheme), rest),
            None => (None, url),
        };
        let masked = match rest.rsplit_once('@') {
            Some((_userinfo, host)) => format!("***@{host}"),
            None => rest.to_string(),
        };
        Some(match scheme {
            Some(scheme) => format!("{scheme}://{masked}"),
            None => masked,
        })
    }

    pub fn is_expired(&self, now: i64) -> bool {
        match self.expires_at {
            Some(at) => at <= now,
            None => false,
        }
    }
}
