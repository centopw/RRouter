use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rrouter_store::{
    hash_secret, random_setup_code, random_token, ApiKey, ModelPreset, Store, Team, User,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "rrouter_session";
pub const CSRF_HEADER: &str = "x-rrouter-csrf";
pub const SESSION_SECS: i64 = 12 * 60 * 60;
pub const REMEMBER_SECS: i64 = 30 * 24 * 60 * 60;

const SETUP_FILE: &str = "setup-code.txt";
const JWT_KEY_FILE: &str = "jwt.key";
const JWT_ISSUER: &str = "rrouter";
const WINDOW: Duration = Duration::from_secs(60);
const LIMIT: u32 = 5;

struct Attempt {
    window_start: Instant,
    count: u32,
}

pub struct Auth {
    setup_path: PathBuf,
    jwt_key: Vec<u8>,
    setup_code: Mutex<Option<String>>,
    retired: Mutex<bool>,
    attempts: Mutex<HashMap<String, Attempt>>,
    cache: crate::auth_cache::AuthCache,
}

impl Auth {
    pub fn load(data_dir: &Path, users_exist: bool) -> Self {
        let auth = Self {
            setup_path: data_dir.join(SETUP_FILE),
            jwt_key: read_or_create_jwt_key(&data_dir.join(JWT_KEY_FILE)),
            setup_code: Mutex::new(read_code(&data_dir.join(SETUP_FILE))),
            retired: Mutex::new(false),
            attempts: Mutex::new(HashMap::new()),
            cache: crate::auth_cache::AuthCache::default(),
        };
        if users_exist {
            auth.retire();
        } else if let Some(code) = auth.code() {
            tracing::info!(
                "Setup code: {code} (open the dashboard at the address below and enter it to create the owner account)"
            );
        }
        auth
    }

    pub fn code(&self) -> Option<String> {
        let retired = self.retired.lock().unwrap_or_else(|e| e.into_inner());
        if *retired {
            return None;
        }
        let mut slot = self.setup_code.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(random_setup_code());
        }
        let code = slot.clone()?;
        write_code(&self.setup_path, &code);
        Some(code)
    }

    pub fn verify(&self, presented: &str) -> bool {
        let Some(expected) = self.code() else {
            return false;
        };
        constant_time_eq(presented.trim(), &expected)
    }

    pub fn retire(&self) {
        *self.retired.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let mut slot = self.setup_code.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
        std::fs::remove_file(&self.setup_path).ok();
    }

    pub fn throttle(&self, key: &str) -> Option<u64> {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get_mut(key)?;
        if entry.window_start.elapsed() >= WINDOW {
            map.remove(key);
            return None;
        }
        if entry.count >= LIMIT {
            return Some((WINDOW - entry.window_start.elapsed()).as_secs().max(1));
        }
        None
    }

    pub fn note_failure(&self, key: &str) {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key.to_string()).or_insert(Attempt {
            window_start: Instant::now(),
            count: 0,
        });
        if entry.window_start.elapsed() >= WINDOW {
            entry.window_start = Instant::now();
            entry.count = 0;
        }
        entry.count += 1;
    }

    pub fn issue_session(&self, user_id: uuid::Uuid, sid: &str, expires_at: i64) -> Option<String> {
        let claims = SessionClaims {
            iss: JWT_ISSUER.to_string(),
            sub: user_id.to_string(),
            sid: sid.to_string(),
            iat: crate::now_unix().max(0) as usize,
            exp: expires_at.max(0) as usize,
        };
        encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(&self.jwt_key),
        )
        .ok()
    }

    pub fn verify_session(&self, token: &str) -> Option<SessionClaims> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[JWT_ISSUER]);
        validation.leeway = 5;
        decode::<SessionClaims>(token, &DecodingKey::from_secret(&self.jwt_key), &validation)
            .ok()
            .map(|data| data.claims)
    }

    pub fn clear_failures(&self, key: &str) {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }

    pub fn session_token(&self, headers: &HeaderMap) -> Option<String> {
        let raw = headers.get(COOKIE)?.to_str().ok()?;
        for part in raw.split(';') {
            let part = part.trim();
            if let Some(value) = part.strip_prefix(&format!("{SESSION_COOKIE}=")) {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
        None
    }

    pub fn current_session_id(&self, headers: &HeaderMap) -> Option<String> {
        let token = self.session_token(headers)?;
        self.verify_session(&token).map(|claims| claims.sid)
    }

    pub async fn current_user(&self, store: &Store, headers: &HeaderMap) -> Option<User> {
        let token = self.session_token(headers)?;
        let claims = self.verify_session(&token)?;
        let user = store
            .session_user(&claims.sid, crate::now_unix())
            .await
            .ok()
            .flatten()?;
        (user.id.to_string() == claims.sub).then_some(user)
    }

    pub async fn api_key(
        &self,
        store: &Store,
        presented: &str,
    ) -> rrouter_core::Result<Option<ApiKey>> {
        let hash = crate::auth_cache::api_key_hash(presented);
        if let Some(cached) = self.cache.get_key(&hash) {
            return Ok(cached.as_deref().cloned());
        }
        let generation = self.cache.generation();
        let key = store.verify_api_key(presented).await?;
        self.cache
            .put_key(&hash, generation, key.clone().map(Arc::new));
        Ok(key)
    }

    pub fn note_last_used(&self, store: Arc<Store>, key: &ApiKey) {
        if !self.cache.note_last_used(&key.key_hash) {
            return;
        }
        let now = crate::now_unix();
        let id = key.id;
        tokio::spawn(async move {
            if let Err(e) = store.touch_api_key_last_used(id, now).await {
                tracing::warn!(error = %e, "api key last-used stamp failed");
            }
        });
    }

    pub async fn team_for(
        &self,
        store: &Store,
        key: &ApiKey,
    ) -> rrouter_core::Result<Option<Arc<Team>>> {
        if key.team_id.is_none() {
            return Ok(None);
        }
        if let Some(cached) = self.cache.get_team(key.id) {
            return Ok(cached);
        }
        let team = store.key_team_row(key.id).await?.map(Arc::new);
        self.cache.put_team(key.id, team.clone());
        Ok(team)
    }

    pub async fn model_target(
        &self,
        store: &Store,
        key_id: Uuid,
        from: &str,
    ) -> rrouter_core::Result<Option<String>> {
        if let Some(models) = self.cache.get_models(key_id) {
            return Ok(models.iter().find(|m| m.from == from).map(|m| m.to.clone()));
        }
        let models = Arc::new(store.key_models(key_id).await?);
        let target = models.iter().find(|m| m.from == from).map(|m| m.to.clone());
        self.cache.put_models(key_id, models);
        Ok(target)
    }

    pub async fn default_preset(
        &self,
        store: &Store,
    ) -> rrouter_core::Result<Arc<Option<ModelPreset>>> {
        if let Some(cached) = self.cache.get_preset() {
            return Ok(cached);
        }
        let generation = self.cache.generation();
        let preset = Arc::new(store.default_model_preset().await?);
        self.cache.put_preset(generation, Arc::clone(&preset));
        Ok(preset)
    }

    pub fn cache_stats(&self) -> crate::auth_cache::CacheStats {
        self.cache.stats()
    }

    pub fn key_changed(&self, key_id: Uuid) {
        self.cache.invalidate_key(key_id);
    }

    pub fn access_changed(&self) {
        self.cache.invalidate_admission();
    }

    pub fn preset_changed(&self) {
        self.cache.invalidate_config();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionClaims {
    pub iss: String,
    pub sub: String,
    pub sid: String,
    pub iat: usize,
    pub exp: usize,
}

#[cfg(unix)]
fn restrict_secret_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            Ok(()) => tracing::warn!(
                path = %path.display(),
                mode = format!("{mode:o}"),
                "tightened secret file permissions to 0600"
            ),
            Err(error) => tracing::error!(
                path = %path.display(),
                mode = format!("{mode:o}"),
                %error,
                "secret file is group/world-readable and could not be repaired"
            ),
        }
    }
}

#[cfg(not(unix))]
fn restrict_secret_file(_path: &Path) {}

fn read_or_create_jwt_key(path: &Path) -> Vec<u8> {
    if let Ok(raw) = std::fs::read_to_string(path) {
        restrict_secret_file(path);
        let raw = raw.trim();
        if raw.len() >= 32 {
            return raw.as_bytes().to_vec();
        }
    }
    let key = random_token();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        if let Ok(mut file) = options.open(path) {
            let _ = file.write_all(key.as_bytes());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::write(path, key.as_bytes());
    }
    key.into_bytes()
}

fn read_code(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    restrict_secret_file(path);
    Some(raw.trim().to_string()).filter(|raw| !raw.is_empty())
}

fn write_code(path: &Path, code: &str) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
        {
            use std::io::Write;
            let _ = file.write_all(format!("{code}\n").as_bytes());
        }
        restrict_secret_file(path);
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::write(path, format!("{code}\n"));
    }
}

pub struct Peer(pub Option<SocketAddr>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Peer(
            parts
                .extensions
                .get::<axum::extract::ConnectInfo<SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

pub fn session_key(token: &str) -> String {
    hash_secret(token)
}

pub fn is_secure(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

pub fn set_session_cookie(resp: &mut Response, token: &str, remember: bool, secure: bool) {
    let mut cookie = format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax");
    if remember {
        cookie.push_str(&format!("; Max-Age={REMEMBER_SECS}"));
    }
    if secure {
        cookie.push_str("; Secure");
    }
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(SET_COOKIE, value);
    }
}

pub fn clear_session_cookie(resp: &mut Response, secure: bool) {
    let mut cookie = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(SET_COOKIE, value);
    }
}

pub fn csrf_ok(headers: &HeaderMap) -> bool {
    headers
        .get(CSRF_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|value| value == "1")
}

pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
    {
        return forwarded;
    }
    peer.map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rrouter-{tag}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).expect("dir");
            Self(path)
        }
    }

    impl std::ops::Deref for TempDir {
        type Target = std::path::Path;

        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn setup_code_lives_on_disk_until_retired() {
        let dir = TempDir::new("auth");
        let auth = Auth::load(&dir, false);
        let code = auth.code().expect("generated");
        assert_eq!(code.len(), 9, "XXXX-XXXX");
        assert!(auth.verify(&code));
        assert!(!auth.verify("0000-0000"));
        let again = Auth::load(&dir, false);
        assert_eq!(again.code().as_deref(), Some(code.as_str()));
        again.retire();
        assert!(!again.verify(&code));
        assert!(!dir.join(SETUP_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn existing_secret_files_are_tightened_to_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("secret-mode");
        let auth = Auth::load(&dir, false);
        let _ = auth.code().expect("setup code");
        let jwt = dir.join(JWT_KEY_FILE);
        let setup = dir.join(SETUP_FILE);
        assert!(jwt.exists(), "jwt key created on load");
        assert!(setup.exists(), "setup code created");

        for path in [&jwt, &setup] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
                .expect("make permissive");
        }
        let _ = Auth::load(&dir, false);
        for path in [&jwt, &setup] {
            let mode = std::fs::metadata(path).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} must be repaired to 0600", path.display());
        }
    }

    #[test]
    fn login_throttle_is_five_per_minute_per_key() {
        let dir = TempDir::new("auth");
        let auth = Auth::load(&dir, true);
        for _ in 0..5 {
            assert!(auth.throttle("a@b.c|1.2.3.4").is_none());
            auth.note_failure("a@b.c|1.2.3.4");
        }
        assert!(auth.throttle("a@b.c|1.2.3.4").is_some());
        assert!(auth.throttle("other@b.c|1.2.3.4").is_none());
        auth.clear_failures("a@b.c|1.2.3.4");
        assert!(auth.throttle("a@b.c|1.2.3.4").is_none());
    }

    #[test]
    fn session_jwt_is_signed_and_tamper_evident() {
        let dir = TempDir::new("jwt");
        let auth = Auth::load(&dir, true);
        let user = uuid::Uuid::new_v4();
        let token = auth
            .issue_session(user, "sid-hash", crate::now_unix() + 60)
            .expect("signed");
        let claims = auth.verify_session(&token).expect("valid");
        assert_eq!(claims.sub, user.to_string());
        assert_eq!(claims.sid, "sid-hash");
        assert!(auth.verify_session(&format!("{token}x")).is_none());
        let expired = auth
            .issue_session(user, "sid-hash", crate::now_unix() - 60)
            .expect("signed");
        assert!(auth.verify_session(&expired).is_none());
    }

    #[test]
    fn cookie_round_trip() {
        use axum::body::Body;
        let dir = TempDir::new("cookie");
        let auth = Auth::load(&dir, true);
        let mut resp = Response::new(Body::empty());
        set_session_cookie(&mut resp, "tok", true, true);
        let header = resp
            .headers()
            .get(SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .expect("cookie");
        assert!(header.starts_with("rrouter_session=tok"));
        assert!(header.contains("HttpOnly"));
        assert!(header.contains("SameSite=Lax"));
        assert!(header.contains("Max-Age=2592000"));
        assert!(header.contains("Secure"));

        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("a=1; rrouter_session=tok; b=2"),
        );
        assert_eq!(auth.session_token(&headers).as_deref(), Some("tok"));
        assert!(!csrf_ok(&headers));
        headers.insert("x-rrouter-csrf", HeaderValue::from_static("1"));
        assert!(csrf_ok(&headers));
    }
}
