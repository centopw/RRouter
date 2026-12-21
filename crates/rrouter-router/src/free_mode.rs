use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use uuid::Uuid;

pub const WINDOW: Duration = Duration::from_secs(60);

pub const SOURCE_PUBLIC_CATALOG: &str = "public-catalog";

pub const SOURCE_PUBLIC_CATALOG_UNUSABLE: &str = "public-catalog-unusable";

pub const ANONYMOUS_CONNECTION: Uuid = Uuid::nil();

pub fn is_anonymous_connection(connection: Uuid) -> bool {
    connection.is_nil()
}

pub fn logged_connection_id(connection: Uuid) -> Option<Uuid> {
    (!connection.is_nil()).then_some(connection)
}

pub fn supports_anonymous_free(provider: &str) -> bool {
    provider == "opencode"
}

pub fn is_free_ref(model: &str) -> bool {
    model == "free" || model.starts_with("free:") || model.starts_with("free/")
}

pub fn normalize_model_key<'a>(provider: &str, model: &'a str) -> &'a str {
    if provider == "gemini" {
        model.strip_prefix("models/").unwrap_or(model)
    } else {
        model
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitKind {
    RequestsPerMinute,
    RequestsPerDay,
    TokensPerMinute,
    TokensPerDay,
}

impl LimitKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::RequestsPerMinute => "rpm",
            Self::RequestsPerDay => "rpd",
            Self::TokensPerMinute => "tpm",
            Self::TokensPerDay => "tpd",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModelLimits {
    pub rpm: Option<u64>,
    pub rpd: Option<u64>,
    pub tpm: Option<u64>,
    pub tpd: Option<u64>,
}

impl ModelLimits {
    pub fn is_empty(&self) -> bool {
        self.rpm.is_none() && self.rpd.is_none() && self.tpm.is_none() && self.tpd.is_none()
    }

    pub fn tighten(&mut self, kind: LimitKind, value: u64) -> bool {
        if value == 0 {
            return false;
        }
        let slot = match kind {
            LimitKind::RequestsPerMinute => &mut self.rpm,
            LimitKind::RequestsPerDay => &mut self.rpd,
            LimitKind::TokensPerMinute => &mut self.tpm,
            LimitKind::TokensPerDay => &mut self.tpd,
        };
        match *slot {
            Some(existing) if existing <= value => false,
            _ => {
                *slot = Some(value);
                true
            }
        }
    }

    pub fn merge_tighter(base: Self, learned: Self) -> Self {
        let min_opt = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        };
        Self {
            rpm: min_opt(base.rpm, learned.rpm),
            rpd: min_opt(base.rpd, learned.rpd),
            tpm: min_opt(base.tpm, learned.tpm),
            tpd: min_opt(base.tpd, learned.tpd),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCapHit {
    DailyPark {
        retry_after_secs: u64,
    },
    Rpd {
        used: u32,
        limit: u64,
        retry_after_secs: u64,
    },
    Tpd {
        used: u64,
        limit: u64,
        retry_after_secs: u64,
    },
    Rpm {
        used: u32,
        limit: u64,
        retry_after_secs: u64,
    },
    Tpm {
        used: u64,
        limit: u64,
        retry_after_secs: u64,
    },
}

impl ModelCapHit {
    pub fn retry_after_secs(self) -> u64 {
        match self {
            Self::DailyPark { retry_after_secs }
            | Self::Rpd {
                retry_after_secs, ..
            }
            | Self::Tpd {
                retry_after_secs, ..
            }
            | Self::Rpm {
                retry_after_secs, ..
            }
            | Self::Tpm {
                retry_after_secs, ..
            } => retry_after_secs.max(1),
        }
    }

    pub fn describe(self, provider: &str, model: &str) -> String {
        match self {
            Self::DailyPark { retry_after_secs } => format!(
                "{provider}/{model} daily free-tier quota exhausted; parked until UTC midnight ({retry_after_secs}s remaining)"
            ),
            Self::Rpd { used, limit, .. } => format!(
                "{provider}/{model} free-tier daily request cap ({used}/{limit} RPD) reached; parked until UTC midnight"
            ),
            Self::Tpd { used, limit, .. } => format!(
                "{provider}/{model} free-tier daily token cap ({used}/{limit} TPD) reached; parked until UTC midnight"
            ),
            Self::Rpm {
                used,
                limit,
                retry_after_secs,
            } => format!(
                "{provider}/{model} free-tier minute request cap ({used}/{limit} RPM) reached; retry in {retry_after_secs}s"
            ),
            Self::Tpm {
                used,
                limit,
                retry_after_secs,
            } => format!(
                "{provider}/{model} free-tier minute token cap ({used}/{limit} TPM) reached; retry in {retry_after_secs}s"
            ),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FreeRotation {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    sends: HashMap<Uuid, Window>,
    turn: u64,
    provider_limits: HashMap<(Uuid, String), Instant>,
    provider_days: HashMap<(Uuid, String), ProviderDay>,
    model_days: HashMap<(Uuid, String), ModelDay>,
    model_minutes: HashMap<(Uuid, String), ModelMinute>,
    model_daily_parks: HashMap<(Uuid, String), Instant>,
    learned_limits: HashMap<(String, String), ModelLimits>,
    seeded_from_usage: bool,
}

#[derive(Debug, Default)]
struct ProviderDay {
    day_start: u64,
    count: u32,
}

impl ProviderDay {
    fn note(&mut self, day_start: u64, count: u32) {
        self.reset_if_new_day(day_start);
        self.count = self.count.saturating_add(count);
    }

    fn day_count(&mut self, day_start: u64) -> u32 {
        self.reset_if_new_day(day_start);
        self.count
    }

    fn reset_if_new_day(&mut self, day_start: u64) {
        if self.day_start != day_start {
            self.day_start = day_start;
            self.count = 0;
        }
    }
}

#[derive(Debug, Default)]
struct ModelDay {
    day_start: u64,
    requests: u32,
    tokens: u64,
}

impl ModelDay {
    fn note(&mut self, day_start: u64, requests: u32, tokens: u64) {
        self.reset_if_new_day(day_start);
        self.requests = self.requests.saturating_add(requests);
        self.tokens = self.tokens.saturating_add(tokens);
    }

    fn usage(&mut self, day_start: u64) -> (u32, u64) {
        self.reset_if_new_day(day_start);
        (self.requests, self.tokens)
    }

    fn reset_if_new_day(&mut self, day_start: u64) {
        if self.day_start != day_start {
            self.day_start = day_start;
            self.requests = 0;
            self.tokens = 0;
        }
    }
}

#[derive(Debug, Default)]
struct ModelMinute {
    requests: VecDeque<Instant>,
    tokens: VecDeque<(Instant, u64)>,
}

impl ModelMinute {
    fn prune(&mut self, now: Instant) {
        while let Some(oldest) = self.requests.front() {
            if now.duration_since(*oldest) < WINDOW {
                break;
            }
            self.requests.pop_front();
        }
        while let Some((oldest, _)) = self.tokens.front() {
            if now.duration_since(*oldest) < WINDOW {
                break;
            }
            self.tokens.pop_front();
        }
    }

    fn request_count(&self) -> u32 {
        self.requests.len().min(u32::MAX as usize) as u32
    }

    fn request_reset_secs(&self, now: Instant) -> u64 {
        self.requests
            .front()
            .map(|oldest| {
                WINDOW
                    .saturating_sub(now.duration_since(*oldest))
                    .as_secs()
                    .max(1)
            })
            .unwrap_or(1)
    }

    fn token_sum(&self) -> u64 {
        self.tokens
            .iter()
            .fold(0u64, |acc, (_, tok)| acc.saturating_add(*tok))
    }

    fn token_reset_secs(&self, now: Instant) -> u64 {
        self.tokens
            .front()
            .map(|(oldest, _)| {
                WINDOW
                    .saturating_sub(now.duration_since(*oldest))
                    .as_secs()
                    .max(1)
            })
            .unwrap_or(1)
    }
}

pub fn utc_day_start(now_unix: u64) -> u64 {
    now_unix - (now_unix % 86_400)
}

pub fn seconds_until_utc_midnight(now_unix: u64) -> u64 {
    utc_day_start(now_unix)
        .saturating_add(86_400)
        .saturating_sub(now_unix)
        .max(1)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct Window {
    at: VecDeque<Instant>,
    rpm: Option<u32>,
}

impl Window {
    fn prune(&mut self, now: Instant) {
        while let Some(oldest) = self.at.front() {
            if now.duration_since(*oldest) < WINDOW {
                break;
            }
            self.at.pop_front();
        }
    }

    fn pressure(&self) -> f64 {
        match self.rpm {
            Some(rpm) if rpm > 0 => (self.at.len() as f64 / f64::from(rpm)).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }
}

impl FreeRotation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit(&self, connection: Uuid, rpm: Option<u32>) -> bool {
        let now = tokio::time::Instant::now().into_std();
        let mut state = self.lock();
        let window = state.sends.entry(connection).or_default();
        window.prune(now);
        window.rpm = rpm;
        match rpm {
            Some(rpm) if rpm > 0 => window.at.len() < rpm as usize,
            _ => true,
        }
    }

    pub fn note(&self, connection: Uuid) {
        let now = tokio::time::Instant::now().into_std();
        let mut state = self.lock();
        let window = state.sends.entry(connection).or_default();
        window.prune(now);
        window.at.push_back(now);
    }

    pub fn pressure(&self, connection: Uuid) -> f64 {
        let now = tokio::time::Instant::now().into_std();
        let mut state = self.lock();
        let Some(window) = state.sends.get_mut(&connection) else {
            return 0.0;
        };
        window.prune(now);
        window.pressure()
    }

    pub fn last_used(&self, connection: Uuid) -> Option<Instant> {
        let state = self.lock();
        state.sends.get(&connection)?.at.back().copied()
    }

    pub fn turn(&self) -> u64 {
        let mut state = self.lock();
        let turn = state.turn;
        state.turn = state.turn.wrapping_add(1);
        turn
    }

    pub fn record_provider_limit(&self, connection: Uuid, provider: &str, wait: Duration) {
        self.record_provider_limit_at(
            connection,
            provider,
            wait,
            tokio::time::Instant::now().into_std(),
        );
    }

    pub fn record_provider_limit_at(
        &self,
        connection: Uuid,
        provider: &str,
        wait: Duration,
        now: Instant,
    ) {
        let mut state = self.lock();
        let until = now + wait.max(Duration::from_secs(1));
        state
            .provider_limits
            .insert((connection, provider.to_string()), until);
    }

    pub fn provider_limit_wait(&self, connection: Uuid, provider: &str) -> Option<Duration> {
        self.provider_limit_wait_at(connection, provider, tokio::time::Instant::now().into_std())
    }

    pub fn provider_limit_wait_at(
        &self,
        connection: Uuid,
        provider: &str,
        now: Instant,
    ) -> Option<Duration> {
        let mut state = self.lock();
        let key = (connection, provider.to_string());
        let until = *state.provider_limits.get(&key)?;
        if now >= until {
            state.provider_limits.remove(&key);
            return None;
        }
        Some(until.duration_since(now))
    }

    pub fn clear_provider_limit(&self, connection: Uuid, provider: &str) {
        let mut state = self.lock();
        state
            .provider_limits
            .remove(&(connection, provider.to_string()));
    }

    pub fn note_provider_day(&self, connection: Uuid, provider: &str) {
        self.note_provider_day_at(connection, provider, now_unix_secs());
    }

    pub fn note_provider_day_at(&self, connection: Uuid, provider: &str, now_unix: u64) {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let entry = state
            .provider_days
            .entry((connection, provider.to_string()))
            .or_default();
        if entry.day_start != day_start {
            entry.day_start = day_start;
            entry.count = 0;
        }
        entry.count = entry.count.saturating_add(1);
    }

    pub fn provider_day_count(&self, connection: Uuid, provider: &str) -> u32 {
        self.provider_day_count_at(connection, provider, now_unix_secs())
    }

    pub fn provider_day_count_at(&self, connection: Uuid, provider: &str, now_unix: u64) -> u32 {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let entry = state
            .provider_days
            .entry((connection, provider.to_string()))
            .or_default();
        entry.day_count(day_start)
    }

    pub fn note_model_send(&self, connection: Uuid, model: &str) {
        self.note_model_send_at(
            connection,
            model,
            tokio::time::Instant::now().into_std(),
            now_unix_secs(),
        );
    }

    pub fn note_model_send_at(
        &self,
        connection: Uuid,
        model: &str,
        now_instant: Instant,
        now_unix: u64,
    ) {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let key = (connection, model.to_string());
        let day = state.model_days.entry(key.clone()).or_default();
        day.note(day_start, 1, 0);

        let minute = state.model_minutes.entry(key).or_default();
        minute.prune(now_instant);
        minute.requests.push_back(now_instant);
    }

    pub fn note_model_day(&self, connection: Uuid, model: &str) {
        self.note_model_day_at(connection, model, now_unix_secs());
    }

    pub fn note_model_day_at(&self, connection: Uuid, model: &str, now_unix: u64) {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let entry = state
            .model_days
            .entry((connection, model.to_string()))
            .or_default();
        entry.note(day_start, 1, 0);
    }

    pub fn model_day_count(&self, connection: Uuid, model: &str) -> u32 {
        self.model_day_count_at(connection, model, now_unix_secs())
    }

    pub fn model_day_count_at(&self, connection: Uuid, model: &str, now_unix: u64) -> u32 {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let entry = state
            .model_days
            .entry((connection, model.to_string()))
            .or_default();
        entry.usage(day_start).0
    }

    pub fn is_tracking_model(&self, connection: Uuid, model: &str) -> bool {
        let state = self.lock();
        state
            .model_days
            .contains_key(&(connection, model.to_string()))
    }

    pub fn note_model_tokens_if_tracked(&self, connection: Uuid, model: &str, tokens: u64) {
        if tokens == 0 {
            return;
        }
        self.note_model_tokens_if_tracked_at(
            connection,
            model,
            tokens,
            tokio::time::Instant::now().into_std(),
            now_unix_secs(),
        );
    }

    pub fn note_model_tokens_if_tracked_at(
        &self,
        connection: Uuid,
        model: &str,
        tokens: u64,
        now_instant: Instant,
        now_unix: u64,
    ) {
        if tokens == 0 {
            return;
        }
        let mut state = self.lock();
        let key = (connection, model.to_string());
        let Some(day) = state.model_days.get_mut(&key) else {
            return;
        };
        day.note(utc_day_start(now_unix), 0, tokens);

        let minute = state.model_minutes.entry(key).or_default();
        minute.prune(now_instant);
        minute.tokens.push_back((now_instant, tokens));
    }

    pub fn note_model_tokens(&self, connection: Uuid, model: &str, tokens: u64) {
        self.note_model_tokens_at(
            connection,
            model,
            tokens,
            tokio::time::Instant::now().into_std(),
            now_unix_secs(),
        );
    }

    pub fn note_model_tokens_at(
        &self,
        connection: Uuid,
        model: &str,
        tokens: u64,
        now_instant: Instant,
        now_unix: u64,
    ) {
        if tokens == 0 {
            return;
        }
        let mut state = self.lock();
        let key = (connection, model.to_string());
        let day = state.model_days.entry(key.clone()).or_default();
        day.note(utc_day_start(now_unix), 0, tokens);

        let minute = state.model_minutes.entry(key).or_default();
        minute.prune(now_instant);
        minute.tokens.push_back((now_instant, tokens));
    }

    pub fn model_day_tokens(&self, connection: Uuid, model: &str) -> u64 {
        self.model_day_tokens_at(connection, model, now_unix_secs())
    }

    pub fn model_day_tokens_at(&self, connection: Uuid, model: &str, now_unix: u64) -> u64 {
        let mut state = self.lock();
        let day_start = utc_day_start(now_unix);
        let Some(entry) = state.model_days.get_mut(&(connection, model.to_string())) else {
            return 0;
        };
        entry.usage(day_start).1
    }

    pub fn record_model_daily_park(&self, connection: Uuid, model: &str, wait: Duration) {
        self.record_model_daily_park_at(
            connection,
            model,
            wait,
            tokio::time::Instant::now().into_std(),
        );
    }

    pub fn record_model_daily_park_at(
        &self,
        connection: Uuid,
        model: &str,
        wait: Duration,
        now: Instant,
    ) {
        let mut state = self.lock();
        let until = now + wait.max(Duration::from_secs(1));
        state
            .model_daily_parks
            .insert((connection, model.to_string()), until);
    }

    pub fn model_daily_park_wait(&self, connection: Uuid, model: &str) -> Option<Duration> {
        self.model_daily_park_wait_at(connection, model, tokio::time::Instant::now().into_std())
    }

    pub fn model_daily_park_wait_at(
        &self,
        connection: Uuid,
        model: &str,
        now: Instant,
    ) -> Option<Duration> {
        let mut state = self.lock();
        let key = (connection, model.to_string());
        let until = *state.model_daily_parks.get(&key)?;
        if now >= until {
            state.model_daily_parks.remove(&key);
            return None;
        }
        Some(until.duration_since(now))
    }

    pub fn clear_model_daily_park(&self, connection: Uuid, model: &str) {
        let mut state = self.lock();
        state
            .model_daily_parks
            .remove(&(connection, model.to_string()));
    }

    pub fn learn_model_limit(
        &self,
        provider: &str,
        model: &str,
        kind: LimitKind,
        value: u64,
    ) -> bool {
        if value == 0 {
            return false;
        }
        let mut state = self.lock();
        let key = (
            provider.to_string(),
            normalize_model_key(provider, model).to_string(),
        );
        state
            .learned_limits
            .entry(key)
            .or_default()
            .tighten(kind, value)
    }

    pub fn learned_model_limits(&self, provider: &str, model: &str) -> ModelLimits {
        let state = self.lock();
        let key = (
            provider.to_string(),
            normalize_model_key(provider, model).to_string(),
        );
        state.learned_limits.get(&key).copied().unwrap_or_default()
    }

    pub fn check_model_caps(
        &self,
        connection: Uuid,
        model: &str,
        limits: ModelLimits,
    ) -> Option<ModelCapHit> {
        self.check_model_caps_at(
            connection,
            model,
            limits,
            tokio::time::Instant::now().into_std(),
            now_unix_secs(),
        )
    }

    pub fn check_model_caps_at(
        &self,
        connection: Uuid,
        model: &str,
        limits: ModelLimits,
        now_instant: Instant,
        now_unix: u64,
    ) -> Option<ModelCapHit> {
        let mut state = self.lock();
        let key = (connection, model.to_string());

        if let Some(&until) = state.model_daily_parks.get(&key) {
            if now_instant >= until {
                state.model_daily_parks.remove(&key);
            } else {
                return Some(ModelCapHit::DailyPark {
                    retry_after_secs: until.duration_since(now_instant).as_secs().max(1),
                });
            }
        }

        if limits.is_empty() {
            return None;
        }

        let day_start = utc_day_start(now_unix);
        let (day_requests, day_tokens) = state
            .model_days
            .get_mut(&key)
            .map_or((0, 0), |day| day.usage(day_start));
        if let Some(rpd) = limits.rpd.filter(|&v| v > 0) {
            if u64::from(day_requests) >= rpd {
                let wait_secs = seconds_until_utc_midnight(now_unix);
                state
                    .model_daily_parks
                    .insert(key, now_instant + Duration::from_secs(wait_secs));
                return Some(ModelCapHit::Rpd {
                    used: day_requests,
                    limit: rpd,
                    retry_after_secs: wait_secs,
                });
            }
        }
        if let Some(tpd) = limits.tpd.filter(|&v| v > 0) {
            if day_tokens >= tpd {
                let wait_secs = seconds_until_utc_midnight(now_unix);
                state
                    .model_daily_parks
                    .insert(key, now_instant + Duration::from_secs(wait_secs));
                return Some(ModelCapHit::Tpd {
                    used: day_tokens,
                    limit: tpd,
                    retry_after_secs: wait_secs,
                });
            }
        }

        if let Some(minute) = state.model_minutes.get_mut(&key) {
            minute.prune(now_instant);
            if let Some(rpm) = limits.rpm.filter(|&v| v > 0) {
                let used = minute.request_count();
                if u64::from(used) >= rpm {
                    return Some(ModelCapHit::Rpm {
                        used,
                        limit: rpm,
                        retry_after_secs: minute.request_reset_secs(now_instant),
                    });
                }
            }
            if let Some(tpm) = limits.tpm.filter(|&v| v > 0) {
                let used = minute.token_sum();
                if used >= tpm {
                    return Some(ModelCapHit::Tpm {
                        used,
                        limit: tpm,
                        retry_after_secs: minute.token_reset_secs(now_instant),
                    });
                }
            }
        }

        None
    }

    pub fn needs_usage_seed(&self) -> bool {
        !self.lock().seeded_from_usage
    }

    pub fn seed_from_usage_at(&self, rows: &[(Uuid, String, String, u32, u64)], now_unix: u64) {
        let mut state = self.lock();
        if state.seeded_from_usage {
            return;
        }
        state.seeded_from_usage = true;
        let day_start = utc_day_start(now_unix);
        for (conn, provider, model, requests, tokens) in rows {
            if *requests > 0 {
                let pday = state
                    .provider_days
                    .entry((*conn, provider.clone()))
                    .or_default();
                pday.note(day_start, *requests);
            }
            let norm = normalize_model_key(provider, model).to_string();
            let mday = state.model_days.entry((*conn, norm)).or_default();
            mday.note(day_start, *requests, *tokens);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_marker_never_leaks_a_uuid() {
        assert!(is_anonymous_connection(ANONYMOUS_CONNECTION));
        assert_eq!(logged_connection_id(ANONYMOUS_CONNECTION), None);
        let real = Uuid::new_v4();
        assert!(!is_anonymous_connection(real));
        assert_eq!(logged_connection_id(real), Some(real));
        assert!(supports_anonymous_free("opencode"));
        assert!(!supports_anonymous_free("opencode-go"));
        assert!(!supports_anonymous_free("openrouter"));
    }

    #[tokio::test(start_paused = true)]
    async fn provider_limit_expires_and_can_be_cleared() {
        let rot = FreeRotation::new();
        let now = tokio::time::Instant::now().into_std();
        rot.record_provider_limit_at(
            ANONYMOUS_CONNECTION,
            "opencode",
            Duration::from_secs(60),
            now,
        );
        assert_eq!(
            rot.provider_limit_wait_at(
                ANONYMOUS_CONNECTION,
                "opencode",
                now + Duration::from_secs(10)
            ),
            Some(Duration::from_secs(50))
        );
        assert_eq!(
            rot.provider_limit_wait_at(
                ANONYMOUS_CONNECTION,
                "opencode",
                now + Duration::from_secs(60)
            ),
            None
        );

        rot.record_provider_limit_at(
            ANONYMOUS_CONNECTION,
            "opencode",
            Duration::from_secs(60),
            now,
        );
        rot.clear_provider_limit(ANONYMOUS_CONNECTION, "opencode");
        assert_eq!(
            rot.provider_limit_wait_at(ANONYMOUS_CONNECTION, "opencode", now),
            None
        );
    }

    #[test]
    fn provider_day_count_rolls_over_at_utc_midnight() {
        let rot = FreeRotation::new();
        let conn = Uuid::new_v4();
        let day_start = 1_767_312_000;
        let t0 = day_start + 1800;

        assert_eq!(rot.provider_day_count_at(conn, "openrouter", t0), 0);
        rot.note_provider_day_at(conn, "openrouter", t0);
        rot.note_provider_day_at(conn, "openrouter", t0 + 60);
        assert_eq!(rot.provider_day_count_at(conn, "openrouter", t0 + 120), 2);

        let next_day = day_start + 86_400;
        assert_eq!(
            rot.provider_day_count_at(conn, "openrouter", next_day + 60),
            0,
            "the day window rolls over at UTC midnight"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn per_model_rpd_tpd_rpm_tpm_and_daily_park_to_utc_midnight() {
        let rot = FreeRotation::new();
        let conn = Uuid::new_v4();
        let day_start = 1_767_312_000;
        let now_unix = day_start + 3_600;
        let t0 = tokio::time::Instant::now().into_std();

        let limits = ModelLimits {
            rpm: Some(2),
            rpd: Some(3),
            tpm: Some(1_000),
            tpd: Some(2_000),
        };

        rot.note_model_send_at(conn, "gemini-2.5-flash", t0, now_unix);
        rot.note_model_send_at(
            conn,
            "gemini-2.5-flash",
            t0 + Duration::from_secs(5),
            now_unix + 5,
        );
        assert!(matches!(
            rot.check_model_caps_at(
                conn,
                "gemini-2.5-flash",
                limits,
                t0 + Duration::from_secs(10),
                now_unix + 10,
            ),
            Some(ModelCapHit::Rpm {
                used: 2,
                limit: 2,
                ..
            })
        ));

        let t1 = t0 + Duration::from_secs(61);
        let u1 = now_unix + 61;
        assert_eq!(
            rot.check_model_caps_at(conn, "gemini-2.5-flash", limits, t1, u1),
            None
        );
        rot.note_model_tokens_if_tracked_at(conn, "gemini-2.5-flash", 1_200, t1, u1);
        assert!(matches!(
            rot.check_model_caps_at(
                conn,
                "gemini-2.5-flash",
                limits,
                t1 + Duration::from_secs(1),
                u1 + 1
            ),
            Some(ModelCapHit::Tpm {
                used: 1_200,
                limit: 1_000,
                ..
            })
        ));

        let t2 = t1 + Duration::from_secs(61);
        let u2 = u1 + 61;
        rot.note_model_send_at(conn, "gemini-2.5-flash", t2, u2);
        let hit = rot.check_model_caps_at(conn, "gemini-2.5-flash", limits, t2, u2);
        let expected_wait = seconds_until_utc_midnight(u2);
        assert!(expected_wait > 3_600, "test expects > 1 h left in day");
        assert_eq!(
            hit,
            Some(ModelCapHit::Rpd {
                used: 3,
                limit: 3,
                retry_after_secs: expected_wait,
            })
        );
        assert!(matches!(
            rot.check_model_caps_at(conn, "gemini-2.5-flash", limits, t2 + Duration::from_secs(3600), u2 + 3600),
            Some(ModelCapHit::DailyPark { retry_after_secs }) if retry_after_secs > 70_000
        ));

        let t_next = t2 + Duration::from_secs(expected_wait + 1);
        let u_next = u2 + expected_wait + 1;
        assert_eq!(
            rot.check_model_caps_at(conn, "gemini-2.5-flash", limits, t_next, u_next),
            None
        );
        assert_eq!(rot.model_day_count_at(conn, "gemini-2.5-flash", u_next), 0);
        assert_eq!(rot.model_day_tokens_at(conn, "gemini-2.5-flash", u_next), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn tpd_exhaustion_parks_until_midnight_and_untracked_models_stay_untouched() {
        let rot = FreeRotation::new();
        let free_conn = Uuid::new_v4();
        let paid_conn = Uuid::new_v4();
        let day_start = 1_767_312_000;
        let now_unix = day_start + 7_200;
        let t0 = tokio::time::Instant::now().into_std();

        rot.note_model_tokens_if_tracked_at(
            paid_conn,
            "llama-3.3-70b-versatile",
            500_000,
            t0,
            now_unix,
        );
        assert!(!rot.is_tracking_model(paid_conn, "llama-3.3-70b-versatile"));
        assert_eq!(
            rot.model_day_tokens_at(paid_conn, "llama-3.3-70b-versatile", now_unix),
            0
        );

        rot.note_model_send_at(free_conn, "llama-3.3-70b-versatile", t0, now_unix);
        rot.note_model_tokens_if_tracked_at(
            free_conn,
            "llama-3.3-70b-versatile",
            100_000,
            t0,
            now_unix,
        );
        let limits = ModelLimits {
            tpd: Some(100_000),
            ..Default::default()
        };
        assert_eq!(
            rot.check_model_caps_at(free_conn, "llama-3.3-70b-versatile", limits, t0, now_unix),
            Some(ModelCapHit::Tpd {
                used: 100_000,
                limit: 100_000,
                retry_after_secs: seconds_until_utc_midnight(now_unix),
            })
        );
    }

    #[test]
    fn learned_limits_only_tighten_and_usage_seed_is_idempotent() {
        let rot = FreeRotation::new();
        assert!(rot.learn_model_limit(
            "gemini",
            "models/gemini-2.5-flash",
            LimitKind::RequestsPerDay,
            15
        ));
        assert!(!rot.learn_model_limit(
            "gemini",
            "gemini-2.5-flash",
            LimitKind::RequestsPerDay,
            50
        ));
        assert!(rot.learn_model_limit("gemini", "gemini-2.5-flash", LimitKind::RequestsPerDay, 10));
        assert_eq!(
            rot.learned_model_limits("gemini", "models/gemini-2.5-flash")
                .rpd,
            Some(10)
        );
        let merged = ModelLimits::merge_tighter(
            ModelLimits {
                rpd: Some(20),
                tpm: Some(250_000),
                ..Default::default()
            },
            rot.learned_model_limits("gemini", "gemini-2.5-flash"),
        );
        assert_eq!(merged.rpd, Some(10));
        assert_eq!(merged.tpm, Some(250_000));

        let conn = Uuid::new_v4();
        let now_unix = 1_767_312_000 + 600;
        let rows = vec![(
            conn,
            "gemini".to_string(),
            "models/gemini-2.5-flash".to_string(),
            20,
            42_000,
        )];
        assert!(rot.needs_usage_seed());
        rot.seed_from_usage_at(&rows, now_unix);
        assert!(!rot.needs_usage_seed());
        rot.seed_from_usage_at(&rows, now_unix);
        assert_eq!(rot.provider_day_count_at(conn, "gemini", now_unix), 20);
        assert_eq!(
            rot.model_day_count_at(conn, "gemini-2.5-flash", now_unix),
            20
        );
        assert_eq!(
            rot.model_day_tokens_at(conn, "gemini-2.5-flash", now_unix),
            42_000
        );
    }
}
