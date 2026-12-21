use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use uuid::Uuid;

use rrouter_auth::Credentials;
use rrouter_core::{Error, Result};

use crate::store::connections::{Connection, RawConnection};
use crate::store::Store;

pub const CREDENTIAL_CACHE_MAX: usize = 2048;

#[derive(Default)]
pub(super) struct CredentialCacheEntries {
    generation: u64,
    by_id: HashMap<Uuid, Credentials>,
}

#[derive(Default)]
pub(super) struct CredentialCache {
    entries: RwLock<CredentialCacheEntries>,
    hits: AtomicU64,
    loads: AtomicU64,
}

impl CredentialCache {
    fn get(&self, id: Uuid, generation: u64) -> Option<Credentials> {
        let found = {
            let guard = self
                .entries
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            if guard.generation != generation {
                None
            } else {
                guard.by_id.get(&id).cloned()
            }
        };
        match found {
            Some(creds) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(creds)
            }
            None => {
                self.loads.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    fn insert(&self, id: Uuid, generation: u64, creds: Credentials) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.generation != generation {
            guard.by_id.clear();
            guard.generation = generation;
        }
        if guard.by_id.len() >= CREDENTIAL_CACHE_MAX && !guard.by_id.contains_key(&id) {
            return;
        }
        guard.by_id.insert(id, creds);
    }

    fn remove(&self, id: Uuid) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.by_id.remove(&id);
    }

    fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    fn loads(&self) -> u64 {
        self.loads.load(Ordering::Relaxed)
    }

    fn clear(&self) {
        let mut guard = self
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.by_id.clear();
    }

    fn len(&self) -> usize {
        self.entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .by_id
            .len()
    }
}

impl Store {
    pub fn credential_cache_hits(&self) -> u64 {
        self.credentials.hits()
    }

    pub fn credential_cache_loads(&self) -> u64 {
        self.credentials.loads()
    }

    pub fn credential_cache_len(&self) -> usize {
        self.credentials.len()
    }

    pub(crate) fn invalidate_credential(&self, id: Uuid) {
        self.credentials.remove(id);
    }

    pub(crate) fn clear_credential_cache(&self) {
        self.credentials.clear();
    }

    pub async fn load_credentials(&self, id: Uuid) -> Result<Credentials> {
        let generation = self.config_generation();
        if let Some(cached) = self.credentials.get(id, generation) {
            return Ok(cached);
        }
        let creds = self
            .get_connection(id)
            .await?
            .map(|c| c.credentials)
            .ok_or_else(|| Error::NotFound(format!("connection {id}")))?;
        if self.config_generation() == generation {
            self.credentials.insert(id, generation, creds.clone());
        }
        Ok(creds)
    }

    pub(super) fn seal(&self, id: &Uuid, creds: &Credentials) -> Result<Vec<u8>> {
        let plain = serde_json::to_vec(creds)?;
        self.cipher.seal(id.as_bytes(), &plain)
    }

    pub(super) fn decode(&self, raw: RawConnection) -> Result<Connection> {
        let plain = self.cipher.open(raw.id.as_bytes(), &raw.data)?;
        let credentials: Credentials = serde_json::from_slice(&plain).map_err(|e| {
            Error::Store(format!(
                "credential blob for {} is not valid JSON: {e}",
                raw.id
            ))
        })?;
        Ok(Connection {
            id: raw.id,
            provider: raw.provider,
            auth_type: raw.auth_type,
            name: raw.name,
            email: raw.email,
            priority: raw.priority,
            weight: raw.weight,
            is_active: raw.is_active,
            credentials,
            backoff_level: raw.backoff_level,
            last_error: raw.last_error,
            last_error_code: raw.last_error_code,
            last_error_at: raw.last_error_at,
            refusal: raw.refusal,
            team_id: raw.team_id,
            owner_user_id: raw.owner_user_id,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
        })
    }
}

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

pub const KEY_FILE_NAME: &str = "master.key";

#[cfg(unix)]
fn restrict_key_file(path: &Path) -> Result<()> {
    let metadata =
        fs::metadata(path).map_err(|e| Error::Store(format!("stat {}: {e}", path.display())))?;
    if !metadata.is_file() {
        return Err(Error::Store(format!(
            "{} must be a regular file",
            path.display()
        )));
    }
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::Store(format!("chmod {} 0600: {e}", path.display())))?;
        tracing::warn!(path = %path.display(), mode = format!("{mode:o}"), "tightened master key permissions to 0600");
    }
    Ok(())
}

#[cfg(not(unix))]
fn restrict_key_file(_path: &Path) -> Result<()> {
    Ok(())
}

pub(crate) struct Cipher {
    aead: Aes256Gcm,
}

impl Cipher {
    pub(crate) fn from_hex(hex_key: &str) -> Result<Self> {
        let bytes = hex::decode(hex_key.trim()).map_err(|e| {
            Error::Store(format!(
                "master key must be hex, got {} chars: {e}",
                hex_key.trim().len()
            ))
        })?;
        Self::from_bytes(&bytes)
    }

    pub(crate) fn from_bytes(key: &[u8]) -> Result<Self> {
        if key.len() != KEY_LEN {
            return Err(Error::Store(format!(
                "master key must be {KEY_LEN} bytes (64 hex chars), got {}",
                key.len()
            )));
        }
        let aead = Aes256Gcm::new_from_slice(key)
            .map_err(|e| Error::Store(format!("invalid AES-256-GCM key: {e}")))?;
        Ok(Self { aead })
    }

    pub(crate) fn load_or_create_file(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(KEY_FILE_NAME);
        match fs::read(&path) {
            Ok(bytes) => {
                restrict_key_file(&path)?;
                Self::from_bytes(&bytes)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut key = [0u8; KEY_LEN];
                rand::rngs::OsRng.fill_bytes(&mut key);
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(|e| Error::Store(format!("create {}: {e}", path.display())))?;
                f.write_all(&key)
                    .and_then(|()| f.sync_all())
                    .map_err(|e| Error::Store(format!("write {}: {e}", path.display())))?;
                Self::from_bytes(&key)
            }
            Err(e) => Err(Error::Store(format!("read {}: {e}", path.display()))),
        }
    }

    pub(crate) fn seal(&self, id: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let sealed = self
            .aead
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: id,
                },
            )
            .map_err(|_| Error::Store("credential encryption failed".to_string()))?;
        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    pub(crate) fn open(&self, id: &[u8; 16], blob: &[u8]) -> Result<Vec<u8>> {
        if blob.len() < NONCE_LEN + TAG_LEN {
            return Err(Error::Store(format!(
                "credential blob too short: {} bytes",
                blob.len()
            )));
        }
        let (nonce, body) = blob.split_at(NONCE_LEN);
        self.aead
            .decrypt(Nonce::from_slice(nonce), Payload { msg: body, aad: id })
            .map_err(|_| {
                Error::Store(
                    "credential decryption failed (wrong master key, tampered data, or \
                     blob moved between rows)"
                        .to_string(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cipher() -> Cipher {
        Cipher::from_bytes(&[7u8; KEY_LEN]).expect("static key")
    }

    #[test]
    fn round_trip_and_random_nonce() {
        let c = cipher();
        let id = [1u8; 16];
        let plain = br#"{"access_token":"abc"}"#;
        let a = c.seal(&id, plain).expect("seal");
        let b = c.seal(&id, plain).expect("seal");
        assert_eq!(c.open(&id, &a).expect("open"), plain);
        assert_ne!(
            a, b,
            "two seals of the same plaintext must differ (random nonce)"
        );
        assert_eq!(a.len(), NONCE_LEN + plain.len() + TAG_LEN);
    }

    #[test]
    fn tampered_ciphertext_errors() {
        let c = cipher();
        let id = [2u8; 16];
        let mut blob = c.seal(&id, b"secret payload").expect("seal");
        let last = blob.len() - 1;
        blob[last] ^= 0xff;
        assert!(c.open(&id, &blob).is_err(), "tag mismatch must error");

        let good = c.seal(&id, b"secret payload").expect("seal");
        assert!(c.open(&[9u8; 16], &good).is_err());

        assert!(c.open(&id, &good[..NONCE_LEN]).is_err());
    }

    #[test]
    fn wrong_key_and_bad_hex_rejected() {
        let id = [3u8; 16];
        let blob = Cipher::from_bytes(&[1u8; KEY_LEN])
            .expect("key")
            .seal(&id, b"x")
            .expect("seal");
        assert!(Cipher::from_bytes(&[2u8; KEY_LEN])
            .expect("key")
            .open(&id, &blob)
            .is_err());

        assert!(
            Cipher::from_hex("abcd").is_err(),
            "short hex key must be rejected"
        );
        assert!(
            Cipher::from_hex(&"zz".repeat(32)).is_err(),
            "non-hex must be rejected"
        );
        let ok = Cipher::from_hex(&"ab".repeat(32)).expect("64-char hex");
        assert_eq!(
            ok.open(&id, &ok.seal(&id, b"ok").expect("seal"))
                .expect("open"),
            b"ok"
        );
    }

    #[test]
    fn key_file_mode_and_hex_key_priority() {
        let dir = std::env::temp_dir().join(format!("rrouter-crypto-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("tmp dir");

        Cipher::load_or_create_file(&dir).expect("create");
        let path = dir.join(KEY_FILE_NAME);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "key file must be 0600");
        }
        let first = fs::read(&path).expect("read key");
        assert_eq!(first.len(), KEY_LEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
            Cipher::load_or_create_file(&dir).expect("repair mode");
            let mode = fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "existing key file must be repaired to 0600");
        }
        Cipher::load_or_create_file(&dir).expect("reuse");
        assert_eq!(fs::read(&path).expect("read key"), first);

        fs::remove_dir_all(&dir).ok();
    }
}
