use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use rrouter_auth::gemini;
use rrouter_auth::{get, Challenge, CredentialStore, Credentials, OAuthFlows, Refresher};
use rrouter_core::{Error, Result};
use serde_json::json;
use uuid::Uuid;

static ENV: Mutex<()> = Mutex::new(());

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn clear_client() {
    std::env::remove_var(gemini::CLIENT_ID_ENV);
    std::env::remove_var(gemini::CLIENT_SECRET_ENV);
}

fn set_client(id: &str, secret: &str) {
    std::env::set_var(gemini::CLIENT_ID_ENV, id);
    std::env::set_var(gemini::CLIENT_SECRET_ENV, secret);
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("client")
}

struct Store(Mutex<Credentials>);

impl CredentialStore for Store {
    fn load(&self, _id: Uuid) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>> {
        Box::pin(async move { Ok(self.0.lock().expect("row").clone()) })
    }

    fn merge(
        &self,
        _id: Uuid,
        patch: Credentials,
    ) -> Pin<Box<dyn Future<Output = Result<Credentials>> + Send + '_>> {
        Box::pin(async move {
            let mut row = self.0.lock().expect("row");
            if patch.access_token.is_some() {
                row.access_token = patch.access_token;
            }
            if patch.expires_at.is_some() {
                row.expires_at = patch.expires_at;
            }
            Ok(row.clone())
        })
    }
}

fn expired() -> Credentials {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    Credentials {
        access_token: Some("at-old".into()),
        refresh_token: Some("rt-old".into()),
        expires_at: Some(now - 3600),
        ..Credentials::default()
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn sign_in_without_env_fails_with_the_env_message() {
    let _guard = env_lock();
    clear_client();
    let spec = get("gemini-cli").expect("gemini-cli");
    let err = OAuthFlows::new()
        .start_manual(&http(), spec)
        .await
        .expect_err("sign-in must refuse without a client");
    assert!(matches!(err, Error::BadRequest(_)), "{err:?}");
    assert_eq!(err.status(), 400);
    assert!(
        err.to_string().contains(gemini::MISSING_CLIENT_MESSAGE),
        "{err}"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn refresh_without_env_fails_with_the_env_message() {
    let _guard = env_lock();
    clear_client();
    let base = *get("gemini-cli").expect("gemini-cli");
    let store = Store(Mutex::new(expired()));
    let err = Refresher::new(http())
        .fresh(&store, &base, Uuid::new_v4())
        .await
        .expect_err("refresh must refuse without a client");
    assert!(matches!(err, Error::BadRequest(_)), "{err:?}");
    assert_eq!(err.status(), 400);
    assert!(
        err.to_string().contains(gemini::MISSING_CLIENT_MESSAGE),
        "{err}"
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn env_client_reaches_the_authorize_url() {
    let _guard = env_lock();
    set_client("test-client-id", "test-client-secret");
    let spec = get("gemini-cli").expect("gemini-cli");
    let (_, challenge) = OAuthFlows::new()
        .start_manual(&http(), spec)
        .await
        .expect("sign-in starts with an env client");
    let Challenge::Pkce { authorize_url, .. } = challenge else {
        panic!("gemini-cli is a PKCE flow");
    };
    assert!(
        authorize_url.contains("client_id=test-client-id"),
        "{authorize_url}"
    );
    assert!(
        !authorize_url.contains("test-client-secret"),
        "the secret only rides the token exchange: {authorize_url}"
    );
    assert!(authorize_url.contains("code_challenge_method=S256"));
    assert!(authorize_url.contains("access_type=offline"));
    clear_client();
}

struct TokenOverride;

impl TokenOverride {
    fn set(url: &str) -> Self {
        std::env::set_var("RROUTER_ALLOW_INSECURE_OAUTH", "1");
        std::env::set_var("RROUTER_OAUTH_OVERRIDE_GEMINI_CLI_TOKEN", url);
        rrouter_auth::reload_overrides();
        Self
    }
}

impl Drop for TokenOverride {
    fn drop(&mut self) {
        std::env::remove_var("RROUTER_OAUTH_OVERRIDE_GEMINI_CLI_TOKEN");
        std::env::remove_var("RROUTER_ALLOW_INSECURE_OAUTH");
        rrouter_auth::reload_overrides();
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn refresh_sends_the_env_client() {
    let _guard = env_lock();
    set_client("test-client-id", "test-client-secret");
    let server = wiremock::MockServer::start().await;
    let _token = TokenOverride::set(&server.uri());
    let seen = std::sync::Arc::new(Mutex::new(String::new()));
    let seen_for_handler = seen.clone();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(move |req: &wiremock::Request| {
            *seen_for_handler.lock().expect("body") =
                String::from_utf8_lossy(&req.body).into_owned();
            wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "at-fresh",
                "expires_in": 3600
            }))
        })
        .expect(1)
        .mount(&server)
        .await;

    let spec = *get("gemini-cli").expect("gemini-cli");
    let store = Store(Mutex::new(expired()));
    let fresh = Refresher::new(http())
        .fresh(&store, &spec, Uuid::new_v4())
        .await
        .expect("refresh");
    assert_eq!(fresh.access_token.as_deref(), Some("at-fresh"));

    let body = seen.lock().expect("body").clone();
    assert!(body.contains("grant_type=refresh_token"), "{body}");
    assert!(body.contains("refresh_token=rt-old"), "{body}");
    assert!(body.contains("client_id=test-client-id"), "{body}");
    assert!(body.contains("client_secret=test-client-secret"), "{body}");
    clear_client();
}
