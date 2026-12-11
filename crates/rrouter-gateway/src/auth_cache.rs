use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use rrouter_store::{ApiKey, KeyModel, ModelAlias, ModelPreset, Team};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const ENTRY_TTL: Duration = Duration::from_secs(5);

pub const LAST_USED_QUIET_SECS: i64 = 60;

const MAX_KEYS: usize = 4096;

pub fn api_key_hash(presented: &str) -> String {
    hex::encode(Sha256::digest(presented.trim().as_bytes()))
}

struct KeyEntry {
    loaded: Instant,
    key: Option<Arc<ApiKey>>,
    last_used_write: AtomicI64,
}

struct TeamEntry {
    loaded: Instant,
    team: Option<Arc<Team>>,
}

struct ModelsEntry {
    loaded: Instant,
    models: Arc<Vec<KeyModel>>,
}

struct Snapshot<T> {
    generation: u64,
    loaded: Instant,
    value: T,
}

#[derive(Default)]
struct Inner {
    generation: u64,
    keys: HashMap<String, KeyEntry>,
    teams: HashMap<Uuid, TeamEntry>,
    models: HashMap<Uuid, ModelsEntry>,
    aliases: Option<Snapshot<Arc<Vec<ModelAlias>>>>,
    preset: Option<Snapshot<Arc<Option<ModelPreset>>>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub size: usize,
}

pub struct AuthCache {
    ttl: Duration,
    inner: RwLock<Inner>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl Default for AuthCache {
    fn default() -> Self {
        Self::with_ttl(ENTRY_TTL)
    }
}

impl AuthCache {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            inner: RwLock::new(Inner::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fresh(&self, loaded: Instant) -> bool {
        loaded.elapsed() < self.ttl
    }

    pub fn generation(&self) -> u64 {
        self.read().generation
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            size: self.read().keys.len(),
        }
    }

    pub fn get_key(&self, hash: &str) -> Option<Option<Arc<ApiKey>>> {
        let inner = self.read();
        match inner.keys.get(hash) {
            Some(entry) if self.fresh(entry.loaded) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(entry.key.clone())
            }
            _ => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    pub fn put_key(&self, hash: &str, generation: u64, key: Option<Arc<ApiKey>>) {
        let mut inner = self.write();
        if inner.generation != generation {
            return;
        }
        if inner.keys.len() >= MAX_KEYS && !inner.keys.contains_key(hash) {
            let ttl = self.ttl;
            inner.keys.retain(|_, entry| entry.loaded.elapsed() < ttl);
            if inner.keys.len() >= MAX_KEYS {
                inner.keys.clear();
            }
        }
        inner.keys.insert(
            hash.to_string(),
            KeyEntry {
                loaded: Instant::now(),
                key,
                last_used_write: AtomicI64::new(0),
            },
        );
    }

    pub fn note_last_used(&self, hash: &str) -> bool {
        let inner = self.read();
        let Some(entry) = inner.keys.get(hash) else {
            return false;
        };
        if entry.key.is_none() {
            return false;
        }
        let now = crate::now_unix();
        let seen = entry.last_used_write.load(Ordering::Relaxed);
        if seen > 0 && now - seen < LAST_USED_QUIET_SECS {
            return false;
        }
        entry
            .last_used_write
            .compare_exchange(seen, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }

    pub fn get_team(&self, key_id: Uuid) -> Option<Option<Arc<Team>>> {
        let inner = self.read();
        let entry = inner.teams.get(&key_id)?;
        self.fresh(entry.loaded).then(|| entry.team.clone())
    }

    pub fn put_team(&self, key_id: Uuid, team: Option<Arc<Team>>) {
        let mut inner = self.write();
        inner.teams.insert(
            key_id,
            TeamEntry {
                loaded: Instant::now(),
                team,
            },
        );
    }

    pub fn get_models(&self, key_id: Uuid) -> Option<Arc<Vec<KeyModel>>> {
        let inner = self.read();
        let entry = inner.models.get(&key_id)?;
        self.fresh(entry.loaded).then(|| Arc::clone(&entry.models))
    }

    pub fn put_models(&self, key_id: Uuid, models: Arc<Vec<KeyModel>>) {
        let mut inner = self.write();
        inner.models.insert(
            key_id,
            ModelsEntry {
                loaded: Instant::now(),
                models,
            },
        );
    }

    pub fn get_aliases(&self) -> Option<Arc<Vec<ModelAlias>>> {
        let inner = self.read();
        let snapshot = inner.aliases.as_ref()?;
        if snapshot.generation != inner.generation || !self.fresh(snapshot.loaded) {
            return None;
        }
        Some(Arc::clone(&snapshot.value))
    }

    pub fn put_aliases(&self, generation: u64, aliases: Arc<Vec<ModelAlias>>) {
        let mut inner = self.write();
        if inner.generation != generation {
            return;
        }
        inner.aliases = Some(Snapshot {
            generation,
            loaded: Instant::now(),
            value: aliases,
        });
    }

    pub fn get_preset(&self) -> Option<Arc<Option<ModelPreset>>> {
        let inner = self.read();
        let snapshot = inner.preset.as_ref()?;
        if snapshot.generation != inner.generation || !self.fresh(snapshot.loaded) {
            return None;
        }
        Some(Arc::clone(&snapshot.value))
    }

    pub fn put_preset(&self, generation: u64, preset: Arc<Option<ModelPreset>>) {
        let mut inner = self.write();
        if inner.generation != generation {
            return;
        }
        inner.preset = Some(Snapshot {
            generation,
            loaded: Instant::now(),
            value: preset,
        });
    }

    pub fn invalidate_admission(&self) {
        let mut inner = self.write();
        inner.generation = inner.generation.wrapping_add(1);
        inner.keys.clear();
        inner.teams.clear();
        inner.models.clear();
    }

    pub fn invalidate_key(&self, key_id: Uuid) {
        let mut inner = self.write();
        inner.generation = inner.generation.wrapping_add(1);
        inner
            .keys
            .retain(|_, entry| entry.key.as_ref().is_some_and(|key| key.id != key_id));
        inner.teams.remove(&key_id);
        inner.models.remove(&key_id);
    }

    pub fn invalidate_config(&self) {
        let mut inner = self.write();
        inner.generation = inner.generation.wrapping_add(1);
        inner.aliases = None;
        inner.preset = None;
    }
}
