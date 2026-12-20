use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rrouter_core::{Error, Result};
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::credentials::Credentials;
use crate::oauth::{RefreshBody, RefreshSpec};
use crate::overrides::{oauth_client, override_for, OverrideKind};
use crate::registry::{ProviderKind, ProviderSpec};

pub const LEAD_SECS: i64 = 300;

const REFRESH_RETRIES: u32 = 3;
const REFRESH_RETRY_BASE: Duration = Duration::from_millis(250);

pub const GITHUB_COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";

const GITHUB_EDITOR_VERSION: &str = "vscode/1.110.0";
const GITHUB_USER_AGENT: &str = "rrouter/0.1.0";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub const EXTRA_COPILOT_URL: &str = "copilot_token_url";

pub trait CredentialStore: Send + Sync {
    fn load(&self, id: Uuid) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>>;

    fn merge(
        &self,
        id: Uuid,
        patch: Credentials,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>>;
}

pub type RefreshLockGuard = Box<dyn std::any::Any + Send>;
pub type RefreshLockFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RefreshLockGuard>> + Send + 'a>>;

pub trait RefreshLockProvider: Send + Sync {
    fn lock(&self, id: Uuid) -> RefreshLockFuture<'_>;
}

type RefreshLock = Arc<AsyncMutex<()>>;

pub struct Refresher {
    http: reqwest::Client,
    locks: Mutex<HashMap<Uuid, RefreshLock>>,
    dist_lock: Option<Arc<dyn RefreshLockProvider>>,
}

impl Refresher {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            locks: Mutex::new(HashMap::new()),
            dist_lock: None,
        }
    }

    pub fn with_lock_provider(
        http: reqwest::Client,
        provider: Arc<dyn RefreshLockProvider>,
    ) -> Self {
        Self {
            http,
            locks: Mutex::new(HashMap::new()),
            dist_lock: Some(provider),
        }
    }

    pub async fn fresh(
        &self,
        store: &dyn CredentialStore,
        provider: &ProviderSpec,
        id: Uuid,
    ) -> Result<Credentials> {
        self.fresh_via(store, provider, id, |_| Ok(self.http.clone()))
            .await
    }

    pub async fn fresh_via<F>(
        &self,
        store: &dyn CredentialStore,
        provider: &ProviderSpec,
        id: Uuid,
        client_for: F,
    ) -> Result<Credentials>
    where
        F: Fn(&Credentials) -> Result<reqwest::Client> + Send,
    {
        let creds = store.load(id).await?;
        if !self.is_stale(provider, &creds) {
            return Ok(creds);
        }

        let lock = self.lock_for(id);
        let _guard = lock.lock().await;
        let _dist_guard = match &self.dist_lock {
            Some(provider) => Some(provider.lock(id).await?),
            None => None,
        };

        let creds = store.load(id).await?;
        if !self.is_stale(provider, &creds) {
            return Ok(creds);
        }

        let patch = self
            .exchange(provider, &creds, &client_for(&creds)?)
            .await?;
        store.merge(id, patch).await
    }

    pub async fn fresh_after_rejection(
        &self,
        store: &dyn CredentialStore,
        provider: &ProviderSpec,
        id: Uuid,
        rejected: Option<&str>,
    ) -> Result<Credentials> {
        self.fresh_after_rejection_via(store, provider, id, rejected, |_| Ok(self.http.clone()))
            .await
    }

    pub async fn fresh_after_rejection_via<F>(
        &self,
        store: &dyn CredentialStore,
        provider: &ProviderSpec,
        id: Uuid,
        rejected: Option<&str>,
        client_for: F,
    ) -> Result<Credentials>
    where
        F: Fn(&Credentials) -> Result<reqwest::Client> + Send,
    {
        let lock = self.lock_for(id);
        let _guard = lock.lock().await;
        let _dist_guard = match &self.dist_lock {
            Some(provider) => Some(provider.lock(id).await?),
            None => None,
        };

        let creds = store.load(id).await?;
        if rejected.is_some() && creds.access_token.as_deref() != rejected {
            return Ok(creds);
        }

        let patch = self
            .exchange(provider, &creds, &client_for(&creds)?)
            .await?;
        store.merge(id, patch).await
    }

    fn is_stale(&self, provider: &ProviderSpec, c: &Credentials) -> bool {
        let now = now_unix();
        let deadline = match provider.id {
            "github" => {
                if c.copilot_token.is_none() && c.access_token.is_some() {
                    return true;
                }
                c.copilot_expires_at
            }
            _ => match provider.kind {
                ProviderKind::OAuth => c.expires_at,
                ProviderKind::ApiKey | ProviderKind::Local => return false,
            },
        };
        match deadline {
            Some(at) => at - LEAD_SECS <= now,
            None => false,
        }
    }

    fn lock_for(&self, id: Uuid) -> RefreshLock {
        let mut map = lock_map(&self.locks);
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
        map.entry(id).or_default().clone()
    }

    async fn exchange(
        &self,
        provider: &ProviderSpec,
        c: &Credentials,
        http: &reqwest::Client,
    ) -> Result<Credentials> {
        if provider.id == "github" {
            return self.exchange_github_copilot(c, http).await;
        }
        let spec = provider.refresh.ok_or_else(|| {
            Error::Unauthorized(format!(
                "provider {} has no refresh recipe; credential is stale",
                provider.id
            ))
        })?;
        let refresh_token = c.refresh_token.as_deref().ok_or_else(|| {
            Error::Unauthorized(format!(
                "provider {} credential has no refresh token",
                provider.id
            ))
        })?;
        self.exchange_oauth(provider.id, spec, refresh_token, http)
            .await
    }

    async fn exchange_oauth(
        &self,
        provider_id: &str,
        spec: RefreshSpec,
        refresh_token: &str,
        http: &reqwest::Client,
    ) -> Result<Credentials> {
        let token_url = override_for(provider_id, OverrideKind::Token).unwrap_or(spec.token_url);
        let (client_id, client_secret) =
            oauth_client(provider_id, spec.client_id, spec.client_secret)?;

        let mut attempt = 0;
        loop {
            let mut req = http
                .post(token_url)
                .timeout(REQUEST_TIMEOUT)
                .header("accept", "application/json");

            req = match spec.body {
                RefreshBody::Json => {
                    let mut body = serde_json::Map::with_capacity(6);
                    body.insert("grant_type".into(), "refresh_token".into());
                    body.insert("refresh_token".into(), refresh_token.into());
                    body.insert("client_id".into(), client_id.as_ref().into());
                    if let Some(secret) = client_secret.as_deref() {
                        body.insert("client_secret".into(), secret.into());
                    }
                    if provider_id == "codex" {
                        body.insert("scope".into(), "openid profile email offline_access".into());
                    }
                    req.json(&serde_json::Value::Object(body))
                }
                RefreshBody::Form => {
                    let mut form: Vec<(&str, &str)> = vec![
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh_token),
                        ("client_id", client_id.as_ref()),
                    ];
                    if let Some(secret) = client_secret.as_deref() {
                        form.push(("client_secret", secret));
                    }
                    if provider_id == "codex" {
                        form.push(("scope", "openid profile email offline_access"));
                    }
                    req.form(&form)
                }
            };

            let resp = req.send().await.map_err(transport)?;
            let status = resp.status();
            let transient = status.as_u16() == 429 || status.is_server_error();
            if transient && attempt + 1 < REFRESH_RETRIES {
                let delay = REFRESH_RETRY_BASE * (1 << attempt);
                attempt += 1;
                tracing::debug!(
                    provider = provider_id,
                    status = status.as_u16(),
                    attempt,
                    "retrying OAuth refresh after a transient failure"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            if !status.is_success() {
                let body = resp.text().await.map_err(transport)?;
                return Err(refresh_error(provider_id, status.as_u16(), &body));
            }
            let tokens: TokenResponse = resp.json().await.map_err(transport)?;
            if tokens.access_token.is_empty() {
                return Err(Error::Unauthorized(format!(
                    "provider {provider_id} refresh returned an empty access token"
                )));
            }

            let mut patch = Credentials {
                access_token: Some(tokens.access_token),
                refresh_token: tokens.refresh_token.filter(|t| !t.is_empty()),
                ..Credentials::default()
            };
            patch.expires_at = tokens.expires_in.map(|secs| now_unix() + i64::from(secs));
            tracing::debug!(provider = provider_id, "refreshed OAuth credential");
            return Ok(patch);
        }
    }

    async fn exchange_github_copilot(
        &self,
        c: &Credentials,
        http: &reqwest::Client,
    ) -> Result<Credentials> {
        let gh_token = c.access_token.as_deref().ok_or_else(|| {
            Error::Unauthorized("github credential has no access token".to_string())
        })?;

        let url = c
            .extra
            .get(EXTRA_COPILOT_URL)
            .and_then(serde_json::Value::as_str)
            .unwrap_or(GITHUB_COPILOT_TOKEN_URL);

        let resp = http
            .get(url)
            .header("authorization", format!("Bearer {gh_token}"))
            .header("editor-version", GITHUB_EDITOR_VERSION)
            .header("user-agent", GITHUB_USER_AGENT)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(transport)?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.map_err(transport)?;
            return Err(refresh_error("github", status.as_u16(), &body));
        }
        let token: CopilotTokenResponse = resp.json().await.map_err(transport)?;
        if token.token.is_empty() {
            return Err(Error::Unauthorized(
                "github copilot token endpoint returned an empty token".to_string(),
            ));
        }

        let mut patch = Credentials {
            copilot_token: Some(token.token),
            copilot_expires_at: token.expires_at,
            ..Credentials::default()
        };
        patch.extra = serde_json::Map::new();
        tracing::debug!("derived new GitHub Copilot session token");
        Ok(patch)
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct TokenResponse {
    pub(crate) access_token: String,
    #[serde(default)]
    pub(crate) refresh_token: Option<String>,
    #[serde(default)]
    pub(crate) id_token: Option<String>,
    #[serde(default)]
    pub(crate) expires_in: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct CopilotTokenResponse {
    token: String,
    #[serde(default)]
    expires_at: Option<i64>,
}

fn transport(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(format!("credential refresh: {e}"))
    } else {
        Error::Transport(format!("credential refresh: {e}"))
    }
}

fn refresh_error(provider_id: &str, status: u16, body: &str) -> Error {
    Error::Unauthorized(format!(
        "provider {provider_id} refresh failed with HTTP {status}: {}",
        truncate(body, 512)
    ))
}

fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn lock_map(m: &Mutex<HashMap<Uuid, RefreshLock>>) -> MutexGuard<'_, HashMap<Uuid, RefreshLock>> {
    m.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use rrouter_core::Error;
    use uuid::Uuid;

    use super::*;
    use crate::registry;

    struct FakeStore {
        row: Mutex<Credentials>,
        loads: AtomicUsize,
        merges: AtomicUsize,
    }

    impl FakeStore {
        fn new(creds: Credentials) -> Arc<Self> {
            Arc::new(Self {
                row: Mutex::new(creds),
                loads: AtomicUsize::new(0),
                merges: AtomicUsize::new(0),
            })
        }
        fn snapshot(&self) -> Credentials {
            self.row.lock().expect("row").clone()
        }
    }

    impl CredentialStore for FakeStore {
        fn load(
            &self,
            _id: Uuid,
        ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(self.snapshot()) })
        }

        fn merge(
            &self,
            _id: Uuid,
            patch: Credentials,
        ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>> {
            self.merges.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let mut row = self.row.lock().expect("row");
                if patch.access_token.is_some() {
                    row.access_token = patch.access_token;
                }
                if patch.refresh_token.is_some() {
                    row.refresh_token = patch.refresh_token;
                }
                if patch.expires_at.is_some() {
                    row.expires_at = patch.expires_at;
                }
                if patch.copilot_token.is_some() {
                    row.copilot_token = patch.copilot_token;
                }
                if patch.copilot_expires_at.is_some() {
                    row.copilot_expires_at = patch.copilot_expires_at;
                }
                Ok(row.clone())
            })
        }
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("client")
    }

    fn expired(access: &str) -> Credentials {
        Credentials {
            access_token: Some(access.to_string()),
            refresh_token: Some("rt-old".to_string()),
            expires_at: Some(now_unix() - 60),
            ..Credentials::default()
        }
    }

    fn mock_url(server: &wiremock::MockServer) -> &'static str {
        let uri = server.uri();
        let mut urls = MOCK_URLS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(found) = urls.iter().find(|u| **u == uri) {
            return found;
        }
        let url = Box::leak(uri.into_boxed_str());
        urls.push(url);
        url
    }

    static MOCK_URLS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

    fn claude_spec(id: &str, token_url: &'static str, body: RefreshBody) -> ProviderSpec {
        ProviderSpec {
            refresh: Some(RefreshSpec {
                token_url,
                client_id: "test-client",
                client_secret: None,
                body,
            }),
            ..*registry::get(id).expect("registered provider")
        }
    }

    #[tokio::test]
    async fn concurrent_callers_hit_token_endpoint_once() {
        let server = wiremock::MockServer::start().await;
        let hits = Arc::new(AtomicUsize::new(0));

        let hits_for_handler = hits.clone();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |req: &wiremock::Request| {
                hits_for_handler.fetch_add(1, Ordering::SeqCst);
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
                assert_eq!(body["refresh_token"], "rt-old");
                wiremock::ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(50))
                    .set_body_json(serde_json::json!({
                        "access_token": "at-new",
                        "refresh_token": "rt-new",
                        "expires_in": 3600
                    }))
            })
            .mount(&server)
            .await;

        let store = FakeStore::new(expired("at-old"));
        let refresher = Arc::new(Refresher::new(client()));

        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);

        let id = Uuid::new_v4();

        let mut tasks = Vec::with_capacity(20);
        for _ in 0..20 {
            let refresher = refresher.clone();
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                refresher.fresh(store.as_ref(), &spec, id).await
            }));
        }
        let mut tokens = Vec::with_capacity(20);
        for t in tasks {
            let c = t.await.expect("join").expect("fresh");
            tokens.push(c.access_token.expect("access token"));
        }

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "token endpoint must be hit once"
        );
        assert!(
            tokens.iter().all(|t| t == "at-new"),
            "all callers get the new token"
        );
        assert_eq!(store.merges.load(Ordering::SeqCst), 1, "one persist");
        assert_eq!(store.snapshot().refresh_token.as_deref(), Some("rt-new"));
    }

    #[tokio::test]
    async fn second_caller_after_completion_does_not_refresh_again() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-new",
                    "expires_in": 3600
                })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let store = FakeStore::new(expired("at-old"));
        let refresher = Refresher::new(client());
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);
        let id = Uuid::new_v4();

        let first = refresher
            .fresh(store.as_ref(), &spec, id)
            .await
            .expect("first");
        assert_eq!(first.access_token.as_deref(), Some("at-new"));

        let second = refresher
            .fresh(store.as_ref(), &spec, id)
            .await
            .expect("second");
        assert_eq!(second.access_token.as_deref(), Some("at-new"));
        assert_eq!(store.merges.load(Ordering::SeqCst), 1);

        drop(server);
    }

    #[tokio::test]
    async fn rejection_refreshes_a_credential_the_clock_calls_fresh() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-new",
                    "refresh_token": "rt-new",
                    "expires_in": 3600
                })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let store = FakeStore::new(Credentials {
            access_token: Some("at-rejected".to_string()),
            refresh_token: Some("rt-old".to_string()),
            expires_at: Some(now_unix() + 3600),
            ..Credentials::default()
        });
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);

        let c = Refresher::new(client())
            .fresh_after_rejection(store.as_ref(), &spec, Uuid::new_v4(), Some("at-rejected"))
            .await
            .expect("refresh");
        assert_eq!(c.access_token.as_deref(), Some("at-new"));
        assert_eq!(store.snapshot().refresh_token.as_deref(), Some("rt-new"));

        drop(server);
    }

    #[tokio::test]
    async fn concurrent_rejections_of_one_bearer_refresh_once() {
        let server = wiremock::MockServer::start().await;
        let hits = Arc::new(AtomicUsize::new(0));

        let hits_for_handler = hits.clone();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |req: &wiremock::Request| {
                hits_for_handler.fetch_add(1, Ordering::SeqCst);
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
                assert_eq!(body["refresh_token"], "rt-old");
                wiremock::ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(50))
                    .set_body_json(serde_json::json!({
                        "access_token": "at-new",
                        "refresh_token": "rt-new",
                        "expires_in": 3600
                    }))
            })
            .mount(&server)
            .await;

        let store = FakeStore::new(Credentials {
            access_token: Some("at-rejected".to_string()),
            refresh_token: Some("rt-old".to_string()),
            expires_at: Some(now_unix() + 3600),
            ..Credentials::default()
        });
        let refresher = Arc::new(Refresher::new(client()));
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);
        let id = Uuid::new_v4();

        let mut tasks = Vec::with_capacity(8);
        for _ in 0..8 {
            let refresher = refresher.clone();
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                refresher
                    .fresh_after_rejection(store.as_ref(), &spec, id, Some("at-rejected"))
                    .await
            }));
        }
        for task in tasks {
            let c = task.await.expect("join").expect("refresh");
            assert_eq!(c.access_token.as_deref(), Some("at-new"));
        }

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "one refresh for N rejections"
        );
        assert_eq!(store.merges.load(Ordering::SeqCst), 1, "one persist");

        let c = refresher
            .fresh_after_rejection(store.as_ref(), &spec, id, Some("at-rejected"))
            .await
            .expect("refresh");
        assert_eq!(c.access_token.as_deref(), Some("at-new"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn valid_credential_makes_no_http_request() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(wiremock::ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let store = FakeStore::new(Credentials {
            access_token: Some("at-live".to_string()),
            refresh_token: Some("rt".to_string()),
            expires_at: Some(now_unix() + 3600),
            ..Credentials::default()
        });
        let refresher = Refresher::new(client());
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);

        let c = refresher
            .fresh(store.as_ref(), &spec, Uuid::new_v4())
            .await
            .expect("fresh");
        assert_eq!(c.access_token.as_deref(), Some("at-live"));
        assert_eq!(store.loads.load(Ordering::SeqCst), 1);
        assert_eq!(store.merges.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn credential_without_expiry_is_never_refreshed() {
        let store = FakeStore::new(Credentials {
            api_key: Some("sk-static".to_string()),
            ..Credentials::default()
        });
        let refresher = Refresher::new(client());
        let c = refresher
            .fresh(
                store.as_ref(),
                registry::get("openai").expect("openai"),
                Uuid::new_v4(),
            )
            .await
            .expect("fresh");
        assert_eq!(c.api_key.as_deref(), Some("sk-static"));
        assert_eq!(store.merges.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn github_copilot_token_is_rederived_on_expiry() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer gh-token",
            ))
            .and(wiremock::matchers::header(
                "editor-version",
                GITHUB_EDITOR_VERSION,
            ))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "token": "copilot-new",
                    "expires_at": now_unix() + 1800
                })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let mut extra = serde_json::Map::new();
        extra.insert(
            EXTRA_COPILOT_URL.to_string(),
            serde_json::Value::String(server.uri()),
        );
        let store = FakeStore::new(Credentials {
            access_token: Some("gh-token".to_string()),
            copilot_token: Some("copilot-old".to_string()),
            copilot_expires_at: Some(now_unix() - 10),
            extra,
            ..Credentials::default()
        });
        let provider = registry::get("github").expect("github");
        let id = Uuid::new_v4();
        let refresher = Refresher::new(client());

        let c = refresher
            .fresh(store.as_ref(), provider, id)
            .await
            .expect("fresh");
        assert_eq!(c.copilot_token.as_deref(), Some("copilot-new"));
        assert!(c.copilot_expires_at.is_some_and(|at| at > now_unix()));
        assert_eq!(
            c.access_token.as_deref(),
            Some("gh-token"),
            "long-lived GitHub token must not be rewritten"
        );

        let again = refresher
            .fresh(store.as_ref(), provider, id)
            .await
            .expect("fresh");
        assert_eq!(again.copilot_token.as_deref(), Some("copilot-new"));
        assert_eq!(store.merges.load(Ordering::SeqCst), 1);
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn google_refresh_sends_the_env_client_secret_and_no_scope() {
        use std::sync::Mutex as StdMutex;

        let _guard = crate::TEST_ENV
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let names = [
            "GOOGLE_ANTIGRAVITY_CLIENT_ID",
            "GOOGLE_ANTIGRAVITY_CLIENT_SECRET",
            "RROUTER_OAUTH_CLIENT_ID_GOOGLE_ANTIGRAVITY",
            "RROUTER_OAUTH_CLIENT_SECRET_GOOGLE_ANTIGRAVITY",
        ];
        let saved: Vec<(&str, Option<String>)> = names
            .iter()
            .map(|name| (*name, std::env::var(name).ok()))
            .collect();
        for name in names {
            std::env::remove_var(name);
        }
        std::env::set_var("GOOGLE_ANTIGRAVITY_CLIENT_ID", "env-refresh-id");
        std::env::set_var("GOOGLE_ANTIGRAVITY_CLIENT_SECRET", "env-refresh-secret");

        let server = wiremock::MockServer::start().await;
        let seen = Arc::new(StdMutex::new(String::new()));
        let seen_for_handler = seen.clone();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |req: &wiremock::Request| {
                *seen_for_handler.lock().expect("body") =
                    String::from_utf8_lossy(&req.body).into_owned();
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-google",
                    "expires_in": 3600
                }))
            })
            .expect(1)
            .mount(&server)
            .await;

        let google = *registry::get("google-antigravity").expect("google-antigravity");
        let spec = ProviderSpec {
            refresh: Some(RefreshSpec {
                token_url: mock_url(&server),
                ..google.refresh.expect("refresh")
            }),
            ..google
        };
        let store = FakeStore::new(expired("at-old"));

        let fresh = Refresher::new(client())
            .fresh(store.as_ref(), &spec, Uuid::new_v4())
            .await
            .expect("refresh");
        assert_eq!(fresh.access_token.as_deref(), Some("at-google"));

        let body = seen.lock().expect("body").clone();
        assert!(body.contains("grant_type=refresh_token"), "{body}");
        assert!(body.contains("refresh_token=rt-old"), "{body}");
        assert!(body.contains("client_id=env-refresh-id"), "{body}");
        assert!(
            body.contains("client_secret=env-refresh-secret"),
            "the env secret must ride the refresh: {body}"
        );
        assert!(
            !body.contains(crate::antigravity::DEFAULT_CLIENT_SECRET),
            "the override replaces the built-in client: {body}"
        );
        assert!(
            !body.contains("scope="),
            "Google rejects a scope it did not issue: {body}"
        );

        for (name, value) in saved {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn google_refresh_refuses_a_half_configured_client_without_http() {
        let _guard = crate::TEST_ENV
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for name in [
            "GOOGLE_ANTIGRAVITY_CLIENT_ID",
            "GOOGLE_ANTIGRAVITY_CLIENT_SECRET",
            "RROUTER_OAUTH_CLIENT_ID_GOOGLE_ANTIGRAVITY",
            "RROUTER_OAUTH_CLIENT_SECRET_GOOGLE_ANTIGRAVITY",
        ] {
            std::env::remove_var(name);
        }
        std::env::set_var("GOOGLE_ANTIGRAVITY_CLIENT_ID", "only-an-id");

        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let google = *registry::get("google-antigravity").expect("google-antigravity");
        let spec = ProviderSpec {
            refresh: Some(RefreshSpec {
                token_url: mock_url(&server),
                ..google.refresh.expect("refresh")
            }),
            ..google
        };
        let store = FakeStore::new(expired("at-old"));
        let err = Refresher::new(client())
            .fresh(store.as_ref(), &spec, Uuid::new_v4())
            .await
            .expect_err("half-configured client");
        assert!(matches!(err, Error::BadRequest(_)), "{err:?}");
        let message = err.to_string();
        assert!(message.contains("both"), "{message}");
        std::env::remove_var("GOOGLE_ANTIGRAVITY_CLIENT_ID");
        assert_eq!(store.merges.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn transient_refresh_failures_are_retried_then_succeed() {
        let server = wiremock::MockServer::start().await;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_handler = hits.clone();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |_req: &wiremock::Request| {
                let n = hits_for_handler.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    return wiremock::ResponseTemplate::new(500)
                        .set_body_json(serde_json::json!({"error": "backend"}));
                }
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-after-retry",
                    "expires_in": 3600
                }))
            })
            .mount(&server)
            .await;

        let store = FakeStore::new(expired("at-old"));
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Form);

        let fresh = Refresher::new(client())
            .fresh(store.as_ref(), &spec, Uuid::new_v4())
            .await
            .expect("refresh");
        assert_eq!(fresh.access_token.as_deref(), Some("at-after-retry"));
        assert_eq!(hits.load(Ordering::SeqCst), 3, "two 500s, then success");
    }

    #[tokio::test]
    async fn refresh_failure_is_unauthorized_and_not_persisted() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(400)
                    .set_body_json(serde_json::json!({"error": "invalid_grant"})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let store = FakeStore::new(expired("at-old"));
        let refresher = Refresher::new(client());
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Form);

        let err = refresher
            .fresh(store.as_ref(), &spec, Uuid::new_v4())
            .await
            .expect_err("must fail");
        assert!(matches!(err, Error::Unauthorized(_)), "got {err:?}");
        assert_eq!(err.status(), 401);
        assert_eq!(store.merges.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn oauth_provider_without_refresh_token_fails_closed() {
        let store = FakeStore::new(Credentials {
            access_token: Some("at".to_string()),
            expires_at: Some(now_unix() - 1),
            ..Credentials::default()
        });
        let refresher = Refresher::new(client());
        let err = refresher
            .fresh(
                store.as_ref(),
                registry::get("codex").expect("codex"),
                Uuid::new_v4(),
            )
            .await
            .expect_err("must fail");
        assert!(matches!(err, Error::Unauthorized(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn fresh_via_sends_the_refresh_through_the_accounts_client() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "at-new",
                    "expires_in": 3600
                })),
            )
            .expect(0)
            .mount(&server)
            .await;

        let store = FakeStore::new(expired("at-old"));
        let spec = claude_spec("claude", mock_url(&server), RefreshBody::Json);
        let proxied = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:1").expect("proxy"))
            .build()
            .expect("client");

        let err = Refresher::new(client())
            .fresh_via(store.as_ref(), &spec, Uuid::new_v4(), move |_| {
                Ok(proxied.clone())
            })
            .await
            .expect_err("the unreachable proxy must fail the refresh");
        assert!(matches!(err, Error::Transport(_)), "got {err:?}");
        assert_eq!(store.merges.load(Ordering::SeqCst), 0, "nothing persisted");

        drop(server);
    }

    #[tokio::test]
    async fn fresh_via_builds_a_client_only_when_a_refresh_is_needed() {
        let calls = Arc::new(AtomicUsize::new(0));
        let store = FakeStore::new(Credentials {
            access_token: Some("at-live".to_string()),
            refresh_token: Some("rt".to_string()),
            expires_at: Some(now_unix() + 3600),
            ..Credentials::default()
        });
        let calls_for_factory = calls.clone();
        let creds = Refresher::new(client())
            .fresh_via(
                store.as_ref(),
                registry::get("claude").expect("claude"),
                Uuid::new_v4(),
                move |_| {
                    calls_for_factory.fetch_add(1, Ordering::SeqCst);
                    Err(Error::Transport("not reached".into()))
                },
            )
            .await
            .expect("a live credential needs no refresh");
        assert_eq!(creds.access_token.as_deref(), Some("at-live"));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no client was built");
    }
}
