pub mod cosy;
pub mod encoding;
pub mod pat;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use rrouter_core::{Error, Result};

pub use cosy::{signer, QoderCredentials};
pub use pat::resolve;

pub const PROVIDER_ID: &str = "qoder";

pub const USER_ID_KEY: &str = "user_id";
pub const MACHINE_ID_KEY: &str = "machine_id";
pub const EMAIL_KEY: &str = "email";

const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);

const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

pub const PAT_PREFIX: &str = "pt-";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    configs: Map<String, Value>,
}

impl Catalog {
    pub fn len(&self) -> usize {
        self.configs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.configs.is_empty()
    }

    pub fn config(&self, model: &str) -> Option<&Value> {
        self.configs.get(model)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.configs.keys().map(String::as_str)
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.configs
            .iter()
            .map(|(key, block)| (key.as_str(), block))
    }

    pub fn default_model(&self) -> Option<&str> {
        self.configs
            .get_key_value("auto")
            .map(|(key, _)| key.as_str())
            .or_else(|| self.configs.keys().next().map(String::as_str))
    }
}

pub fn parse_catalog(body: &Value) -> Result<Catalog> {
    let entries = body
        .get("chat")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Translation("qoder: model list has no `chat` array".into()))?;
    let mut configs = Map::with_capacity(entries.len());
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(key) = object.get("key").and_then(Value::as_str) else {
            continue;
        };
        if key.trim().is_empty() {
            continue;
        }
        configs.insert(key.to_string(), Value::Object(object.clone()));
    }
    if configs.is_empty() {
        return Err(Error::Translation(
            "qoder: model list carried no addressable model".into(),
        ));
    }
    Ok(Catalog { configs })
}

pub async fn catalog(
    http: &reqwest::Client,
    credentials: &QoderCredentials,
    base: &str,
) -> Result<Arc<Catalog>> {
    let key = cache_key(credentials, base);
    if let Some(cached) = cached(&key) {
        return Ok(cached);
    }
    let fetched = Arc::new(fetch_catalog(http, credentials, base).await?);
    store(&key, Arc::clone(&fetched));
    Ok(fetched)
}

pub async fn model_config(
    http: &reqwest::Client,
    credentials: &QoderCredentials,
    base: &str,
    model: &str,
) -> Result<Value> {
    let catalog = catalog(http, credentials, base).await?;
    catalog.config(model).cloned().ok_or_else(|| {
        let mut available: Vec<&str> = catalog.keys().take(12).collect();
        available.sort_unstable();
        Error::BadRequest(format!(
            "qoder account does not list model \"{model}\" (available: {}); \
             refusing to send a request the upstream would answer with a different model",
            available.join(", ")
        ))
    })
}

async fn fetch_catalog(
    http: &reqwest::Client,
    credentials: &QoderCredentials,
    base: &str,
) -> Result<Catalog> {
    if credentials.token.starts_with(PAT_PREFIX) {
        return Err(Error::Unauthorized(
            "qoder: a `pt-` personal access token cannot sign COSY requests; supply the \
             `dt-…` device token"
                .into(),
        ));
    }
    let url = rrouter_translate::qoder::models_url(base);
    let mut request = http
        .get(&url)
        .timeout(FETCH_TIMEOUT)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    for (name, value) in cosy::sign_headers(&[], &url, credentials)? {
        request = request.header(name, value);
    }
    let response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            Error::Timeout(format!("qoder model list: {e}"))
        } else {
            Error::Transport(format!("qoder model list: {e}"))
        }
    })?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| Error::Transport(format!("qoder model list body: {e}")))?;
    let payload: Option<Value> = serde_json::from_slice(&bytes).ok();
    if !(200..300).contains(&status) {
        return Err(Error::Upstream {
            provider: PROVIDER_ID.into(),
            status,
            body: String::from_utf8_lossy(&bytes).chars().take(512).collect(),
            payload,
        });
    }
    let body = payload.ok_or_else(|| Error::Translation("qoder: model list is not JSON".into()))?;
    parse_catalog(&body)
}

struct Entry {
    configs: Arc<Catalog>,
    expires: Instant,
}

type Cache = Mutex<HashMap<String, Entry>>;

fn cache() -> &'static Cache {
    static CACHE: LazyLock<Cache> = LazyLock::new(|| Mutex::new(HashMap::new()));
    &CACHE
}

fn cached(key: &str) -> Option<Arc<Catalog>> {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = cache.get(key)?;
    if entry.expires <= Instant::now() {
        cache.remove(key);
        return None;
    }
    Some(Arc::clone(&entry.configs))
}

fn store(key: &str, configs: Arc<Catalog>) {
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(
        key.to_string(),
        Entry {
            configs,
            expires: Instant::now() + CATALOG_TTL,
        },
    );
}

fn cache_key(credentials: &QoderCredentials, base: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(base.trim_end_matches('/').as_bytes());
    hash.update(b"\0");
    hash.update(credentials.user_id.as_bytes());
    hash.update(b"\0");
    hash.update(credentials.token.as_bytes());
    let digest = hash.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_catalog_keeps_raw_blocks_and_drops_unaddressable_entries() {
        let body = json!({
            "chat": [
                {"key": "auto", "display_name": "Auto", "max_input_tokens": 200000, "is_vl": true},
                {"key": "qmodel", "enable": false},
                {"display_name": "no key"},
                {"key": ""},
                "not an object",
            ]
        });
        let catalog = parse_catalog(&body).expect("catalog");
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.default_model(), Some("auto"));
        let auto = catalog.config("auto").expect("auto");
        assert_eq!(auto["is_vl"], json!(true), "the block is stored verbatim");
        assert!(
            catalog.config("qmodel").is_some(),
            "enable:false stays usable"
        );
        assert!(catalog.config("nope").is_none());
    }

    #[test]
    fn a_body_without_a_chat_array_is_an_error() {
        assert!(parse_catalog(&json!({"models": []})).is_err());
        assert!(parse_catalog(&json!({"chat": []})).is_err());
    }

    #[test]
    fn the_cache_key_separates_accounts_origins_and_tokens() {
        let base = QoderCredentials {
            token: "dt-a".into(),
            user_id: "u-1".into(),
            machine_id: "m".into(),
            name: String::new(),
            email: String::new(),
        };
        let key = cache_key(&base, "https://api3.qoder.sh");
        assert_ne!(key, cache_key(&base, "http://127.0.0.1:9"));
        let mut other_token = base.clone();
        other_token.token = "dt-b".into();
        assert_ne!(key, cache_key(&other_token, "https://api3.qoder.sh"));
        let mut other_user = base.clone();
        other_user.user_id = "u-2".into();
        assert_ne!(key, cache_key(&other_user, "https://api3.qoder.sh"));
        assert_eq!(key.len(), 32);
        assert!(!key.contains("dt-a"), "the token is hashed, not embedded");
    }
}
