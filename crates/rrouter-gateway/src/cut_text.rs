use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use uuid::Uuid;

const TOTAL_BYTES: usize = 64 * 1024 * 1024;

const KEY_BYTES: usize = 16 * 1024 * 1024;

const TEXT_BYTES: usize = 2 * 1024 * 1024;

const TTL: Duration = Duration::from_secs(60 * 60);

type Scope = Option<Uuid>;

struct Entry {
    text: Arc<String>,
    held_at: Duration,
}

#[derive(Default)]
struct ScopeEntries {
    entries: HashMap<String, Entry>,
    bytes: usize,
}

impl ScopeEntries {
    fn oldest(&self) -> Option<&str> {
        self.entries
            .iter()
            .min_by(|a, b| (a.1.held_at, a.0).cmp(&(b.1.held_at, b.0)))
            .map(|(id, _)| id.as_str())
    }
}

#[derive(Default)]
struct Held {
    scopes: HashMap<Scope, ScopeEntries>,
    bytes: usize,
}

impl Held {
    fn expire(&mut self, elapsed: Duration, ttl: Duration) {
        let stale: Vec<(Scope, String)> = self
            .scopes
            .iter()
            .flat_map(|(scope, entries)| {
                entries
                    .entries
                    .iter()
                    .filter(|(_, entry)| elapsed.saturating_sub(entry.held_at) >= ttl)
                    .map(move |(id, _)| (*scope, id.clone()))
            })
            .collect();
        for (scope, id) in stale {
            self.remove(scope, &id);
        }
    }

    fn remove(&mut self, scope: Scope, id: &str) -> usize {
        let Some(entries) = self.scopes.get_mut(&scope) else {
            return 0;
        };
        let Some(entry) = entries.entries.remove(id) else {
            return 0;
        };
        let bytes = entry.text.len();
        entries.bytes -= bytes;
        self.bytes -= bytes;
        if entries.entries.is_empty() {
            self.scopes.remove(&scope);
        }
        bytes
    }

    fn oldest_of(&self, scope: Scope) -> Option<String> {
        self.scopes.get(&scope)?.oldest().map(str::to_string)
    }

    fn oldest(&self) -> Option<(Scope, String)> {
        self.scopes
            .iter()
            .flat_map(|(scope, entries)| {
                entries
                    .entries
                    .iter()
                    .map(move |(id, entry)| (*scope, entry.held_at, id))
            })
            .min_by(|a, b| (a.1, a.2).cmp(&(b.1, b.2)))
            .map(|(scope, _, id)| (scope, id.clone()))
    }

    fn insert(&mut self, scope: Scope, id: String, text: Arc<String>, elapsed: Duration) {
        let bytes = text.len();
        let entries = self.scopes.entry(scope).or_default();
        entries.bytes += bytes;
        entries.entries.insert(
            id,
            Entry {
                text,
                held_at: elapsed,
            },
        );
        self.bytes += bytes;
    }
}

pub struct CutTexts {
    held: RwLock<Held>,
    origin: Instant,
    total_bytes: usize,
    key_bytes: usize,
    text_bytes: usize,
    ttl: Duration,
}

impl Default for CutTexts {
    fn default() -> Self {
        Self::with_limits(TOTAL_BYTES, KEY_BYTES, TEXT_BYTES, TTL)
    }
}

impl fmt::Debug for CutTexts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let held = self
            .held
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        f.debug_struct("CutTexts")
            .field("scopes", &held.scopes.len())
            .field("bytes", &held.bytes)
            .finish()
    }
}

impl CutTexts {
    pub fn with_limits(
        total_bytes: usize,
        key_bytes: usize,
        text_bytes: usize,
        ttl: Duration,
    ) -> Self {
        Self {
            held: RwLock::new(Held::default()),
            origin: Instant::now(),
            total_bytes,
            key_bytes,
            text_bytes,
            ttl,
        }
    }

    pub fn hold(&self, scope: Scope, cuts: Vec<rrouter_rtk::Cut>) {
        self.hold_at(scope, cuts, self.origin.elapsed());
    }

    fn hold_at(&self, scope: Scope, cuts: Vec<rrouter_rtk::Cut>, elapsed: Duration) {
        let mut held = self
            .held
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        held.expire(elapsed, self.ttl);
        for cut in cuts {
            let rrouter_rtk::Cut { id, text } = cut;
            if text.len() > self.text_bytes {
                continue;
            }
            if let Some(entry) = held
                .scopes
                .get_mut(&scope)
                .and_then(|entries| entries.entries.get_mut(&id))
            {
                entry.held_at = elapsed;
                continue;
            }
            let text = Arc::new(text);
            let mut used = held.scopes.get(&scope).map_or(0, |entries| entries.bytes);
            while used + text.len() > self.key_bytes {
                let Some(oldest) = held.oldest_of(scope) else {
                    break;
                };
                used -= held.remove(scope, &oldest);
            }
            if used + text.len() > self.key_bytes {
                continue;
            }
            while held.bytes + text.len() > self.total_bytes {
                let Some((scope, oldest)) = held.oldest() else {
                    break;
                };
                held.remove(scope, &oldest);
            }
            if held.bytes + text.len() > self.total_bytes {
                continue;
            }
            held.insert(scope, id, text, elapsed);
        }
    }

    pub fn held(&self, scope: Scope, id: &str) -> Option<Arc<String>> {
        self.held_at(scope, id, self.origin.elapsed())
    }

    fn held_at(&self, scope: Scope, id: &str, elapsed: Duration) -> Option<Arc<String>> {
        let held = self
            .held
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let entry = held.scopes.get(&scope)?.entries.get(id)?;
        if elapsed.saturating_sub(entry.held_at) >= self.ttl {
            return None;
        }
        Some(Arc::clone(&entry.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_rtk::Cut;

    fn cut(id: &str, bytes: usize) -> Cut {
        Cut {
            id: id.to_string(),
            text: "x".repeat(bytes),
        }
    }

    fn readable(store: &CutTexts, scope: Scope, id: &str, elapsed: Duration) -> Option<String> {
        store
            .held_at(scope, id, elapsed)
            .map(|text| (*text).clone())
    }

    const TTL: Duration = Duration::from_secs(60);

    #[test]
    fn held_text_is_readable_until_its_ttl_passes() {
        let store = CutTexts::with_limits(1024, 1024, 512, TTL);
        store.hold_at(None, vec![cut("a", 100)], Duration::ZERO);
        assert_eq!(
            readable(&store, None, "a", Duration::from_secs(59)).as_deref(),
            Some("x".repeat(100).as_str())
        );
        assert!(readable(&store, None, "a", TTL).is_none());
    }

    #[test]
    fn sending_the_same_text_again_refreshes_its_expiry() {
        let store = CutTexts::with_limits(1024, 1024, 512, TTL);
        store.hold_at(None, vec![cut("a", 100)], Duration::ZERO);
        store.hold_at(None, vec![cut("a", 100)], Duration::from_secs(50));
        assert!(readable(&store, None, "a", Duration::from_secs(59)).is_some());
        assert!(readable(&store, None, "a", Duration::from_secs(109)).is_some());
        assert!(readable(&store, None, "a", Duration::from_secs(110)).is_none());
    }

    #[test]
    fn expired_entries_are_evicted_before_the_limits_apply() {
        let store = CutTexts::with_limits(300, 1024, 512, TTL);
        store.hold_at(None, vec![cut("a", 200)], Duration::ZERO);
        store.hold_at(None, vec![cut("b", 200)], Duration::from_secs(60));
        assert!(readable(&store, None, "a", Duration::from_secs(60)).is_none());
        assert!(readable(&store, None, "b", Duration::from_secs(60)).is_some());
    }

    #[test]
    fn a_key_reaching_its_limit_evicts_only_its_own_entries() {
        let store = CutTexts::with_limits(4096, 512, 512, TTL);
        let key = Some(Uuid::from_u128(7));
        store.hold_at(key, vec![cut("a", 300)], Duration::ZERO);
        store.hold_at(None, vec![cut("a", 300)], Duration::ZERO);
        store.hold_at(key, vec![cut("b", 300)], Duration::from_secs(1));
        assert!(readable(&store, key, "a", Duration::from_secs(1)).is_none());
        assert!(readable(&store, key, "b", Duration::from_secs(1)).is_some());
        assert!(readable(&store, None, "a", Duration::from_secs(1)).is_some());
    }

    #[test]
    fn the_total_limit_evicts_the_oldest_entry_across_keys() {
        let store = CutTexts::with_limits(640, 1024, 512, TTL);
        let key = Some(Uuid::from_u128(7));
        store.hold_at(key, vec![cut("a", 300)], Duration::ZERO);
        store.hold_at(None, vec![cut("a", 300)], Duration::from_secs(1));
        store.hold_at(key, vec![cut("b", 300)], Duration::from_secs(2));
        assert!(readable(&store, key, "a", Duration::from_secs(2)).is_none());
        assert!(readable(&store, None, "a", Duration::from_secs(2)).is_some());
        assert!(readable(&store, key, "b", Duration::from_secs(2)).is_some());
    }

    #[test]
    fn text_over_the_per_text_ceiling_is_not_held() {
        let store = CutTexts::with_limits(4096, 4096, 256, TTL);
        store.hold_at(None, vec![cut("a", 257), cut("b", 256)], Duration::ZERO);
        assert!(readable(&store, None, "a", Duration::ZERO).is_none());
        assert!(readable(&store, None, "b", Duration::ZERO).is_some());
    }

    #[test]
    fn another_key_and_another_id_read_as_absent() {
        let store = CutTexts::with_limits(4096, 4096, 512, TTL);
        let key = Uuid::from_u128(7);
        store.hold_at(None, vec![cut("a", 10)], Duration::ZERO);
        assert!(readable(&store, Some(key), "a", Duration::ZERO).is_none());
        assert!(readable(&store, None, "b", Duration::ZERO).is_none());
    }

    #[test]
    fn reads_share_the_held_allocation_instead_of_copying_it() {
        let store = CutTexts::with_limits(4096, 4096, 1024, TTL);
        store.hold_at(None, vec![cut("a", 600)], Duration::ZERO);
        let first = store.held_at(None, "a", Duration::ZERO).expect("held");
        let second = store.held_at(None, "a", Duration::ZERO).expect("held");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.len(), 600);
    }

    #[test]
    fn anonymous_callers_share_one_scope() {
        let store = CutTexts::with_limits(4096, 4096, 512, TTL);
        store.hold_at(None, vec![cut("a", 10)], Duration::ZERO);
        assert_eq!(
            readable(&store, None, "a", Duration::ZERO).as_deref(),
            Some("x".repeat(10).as_str())
        );
    }

    #[test]
    fn debug_output_carries_no_text() {
        let store = CutTexts::with_limits(4096, 4096, 1024, TTL);
        store.hold_at(None, vec![cut("secret-id", 600)], Duration::ZERO);
        let shown = format!("{store:?}");
        assert!(!shown.contains("secret-id"), "{shown}");
        assert!(!shown.contains("xxx"), "{shown}");
        assert!(shown.contains("bytes: 600"), "{shown}");
    }
}
