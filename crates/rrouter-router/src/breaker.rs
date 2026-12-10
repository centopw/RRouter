use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

const OPEN_SERVER_ERROR: Duration = Duration::from_secs(30);
const OPEN_AUTH_ERROR: Duration = Duration::from_secs(300);
const BACKOFF_BASE: Duration = Duration::from_secs(30);
const BACKOFF_CAP: Duration = Duration::from_secs(3600);
const PROBE_TAKEN: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeTicket {
    None,
    Probe { epoch: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open { until: Instant },
    HalfOpen { probes: u8 },
}

struct Policy {
    failures: u32,
    open_for: Duration,
    probes: u8,
}

struct ModelEntry {
    until: Instant,
    strikes: u32,
}

struct Entry {
    state: BreakerState,
    consecutive_failures: u32,
    rate_limit_strikes: u32,
    epoch: u64,
}

impl Entry {
    fn new() -> Self {
        Self {
            state: BreakerState::Closed,
            consecutive_failures: 0,
            rate_limit_strikes: 0,
            epoch: 0,
        }
    }
}

pub struct Breaker {
    policy: Policy,
    entries: Mutex<HashMap<Uuid, Entry>>,
    model_entries: Mutex<HashMap<(Uuid, String), ModelEntry>>,
}

impl Default for Breaker {
    fn default() -> Self {
        Self::new()
    }
}

impl Breaker {
    pub fn new() -> Self {
        Self::with_policy(3, OPEN_SERVER_ERROR, 1)
    }

    pub fn with_policy(failures: u32, open_for: Duration, probes: u8) -> Self {
        Self {
            policy: Policy {
                failures: failures.max(1),
                open_for,
                probes: probes.max(1),
            },
            entries: Mutex::new(HashMap::new()),
            model_entries: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn model_lock(&self) -> std::sync::MutexGuard<'_, HashMap<(Uuid, String), ModelEntry>> {
        self.model_entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn check_model(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.check_model_at(conn, model, Instant::now())
    }

    pub fn check_model_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<Duration> {
        let mut map = self.model_lock();
        let key = (conn, model.to_string());
        let entry = map.get(&key)?;
        if now >= entry.until {
            map.remove(&key);
            return None;
        }
        Some(entry.until.duration_since(now))
    }

    pub fn check_candidate(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.check_candidate_at(conn, model, Instant::now())
    }

    pub fn check_candidate_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<Duration> {
        let connection = self.check_at(conn, now);
        let model = self.check_model_at(conn, model, now);
        match (connection, model) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(wait), None) | (None, Some(wait)) => Some(wait),
            (None, None) => None,
        }
    }

    pub fn claim_candidate(&self, conn: Uuid, model: &str) -> Result<ProbeTicket, Duration> {
        self.claim_candidate_at(conn, model, Instant::now())
    }

    pub fn claim_candidate_at(
        &self,
        conn: Uuid,
        model: &str,
        now: Instant,
    ) -> Result<ProbeTicket, Duration> {
        if let Some(wait) = self.check_model_at(conn, model, now) {
            return Err(wait);
        }
        self.claim_at(conn, now)
    }

    pub fn check(&self, conn: Uuid) -> Option<Duration> {
        self.check_at(conn, Instant::now())
    }

    pub fn check_at(&self, conn: Uuid, now: Instant) -> Option<Duration> {
        let map = self.lock();
        match map.get(&conn).map(|e| e.state) {
            None | Some(BreakerState::Closed) => None,
            Some(BreakerState::Open { until }) if now >= until => None,
            Some(BreakerState::Open { until }) => Some(until.duration_since(now)),
            Some(BreakerState::HalfOpen { probes }) if probes < self.policy.probes => None,
            Some(BreakerState::HalfOpen { .. }) => Some(PROBE_TAKEN),
        }
    }

    pub fn claim(&self, conn: Uuid) -> Result<ProbeTicket, Duration> {
        self.claim_at(conn, Instant::now())
    }

    pub fn claim_at(&self, conn: Uuid, now: Instant) -> Result<ProbeTicket, Duration> {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);
        if let BreakerState::Open { until } = entry.state {
            if now >= until {
                entry.state = BreakerState::HalfOpen { probes: 0 };
                entry.epoch = entry.epoch.wrapping_add(1);
            }
        }
        match entry.state {
            BreakerState::Closed => Ok(ProbeTicket::None),
            BreakerState::HalfOpen { probes } if probes < self.policy.probes => {
                entry.state = BreakerState::HalfOpen { probes: probes + 1 };
                Ok(ProbeTicket::Probe { epoch: entry.epoch })
            }
            BreakerState::HalfOpen { .. } => Err(PROBE_TAKEN),
            BreakerState::Open { until } => Err(until.duration_since(now)),
        }
    }

    pub fn record_success(&self, conn: Uuid) {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);
        entry.state = BreakerState::Closed;
        entry.consecutive_failures = 0;
        entry.rate_limit_strikes = 0;
    }

    pub fn record_success_for(&self, conn: Uuid, model: &str) {
        self.model_lock().remove(&(conn, model.to_string()));
        self.record_success(conn);
    }

    pub fn record_success_ticket(&self, conn: Uuid, ticket: ProbeTicket) {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);
        let current = match (entry.state, ticket) {
            (BreakerState::Closed, _) => true,
            (BreakerState::HalfOpen { .. }, ProbeTicket::Probe { epoch }) => epoch == entry.epoch,
            _ => false,
        };
        if current {
            entry.state = BreakerState::Closed;
            entry.consecutive_failures = 0;
            entry.rate_limit_strikes = 0;
        }
    }

    pub fn record_success_for_ticket(&self, conn: Uuid, model: &str, ticket: ProbeTicket) {
        self.model_lock().remove(&(conn, model.to_string()));
        self.record_success_ticket(conn, ticket);
    }

    fn record_rate_limit_answered(&self, conn: Uuid) {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);
        if matches!(entry.state, BreakerState::HalfOpen { .. }) {
            entry.state = BreakerState::Closed;
        }
    }

    pub fn record_failure_for(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
    ) {
        self.record_failure_for_at(conn, model, status, retry_after, Instant::now());
    }

    pub fn record_failure_for_at(
        &self,
        conn: Uuid,
        model: &str,
        status: u16,
        retry_after: Option<Duration>,
        now: Instant,
    ) {
        if status == 429 {
            let mut map = self.model_lock();
            let entry = map.entry((conn, model.to_string())).or_insert(ModelEntry {
                until: now,
                strikes: 0,
            });
            entry.strikes = entry.strikes.saturating_add(1);
            let exponential = BACKOFF_BASE
                .checked_mul(1u32 << (entry.strikes - 1).min(16))
                .unwrap_or(BACKOFF_CAP)
                .min(BACKOFF_CAP);
            let wait = retry_after.unwrap_or(exponential).min(BACKOFF_CAP);
            entry.until = now + wait;
            drop(map);
            self.record_rate_limit_answered(conn);
            return;
        }
        self.record_failure_at(conn, status, retry_after, now);
    }

    pub fn release_probe(&self, conn: Uuid, ticket: ProbeTicket) {
        let ProbeTicket::Probe { epoch } = ticket else {
            return;
        };
        let mut map = self.lock();
        if let Some(entry) = map.get_mut(&conn) {
            if entry.epoch == epoch {
                if let BreakerState::HalfOpen { probes } = entry.state {
                    entry.state = BreakerState::HalfOpen {
                        probes: probes.saturating_sub(1),
                    };
                }
            }
        }
    }

    pub fn record_failure(&self, conn: Uuid, status: u16, retry_after: Option<Duration>) {
        self.record_failure_at(conn, status, retry_after, Instant::now());
    }

    pub fn record_failure_at(
        &self,
        conn: Uuid,
        status: u16,
        retry_after: Option<Duration>,
        now: Instant,
    ) {
        let mut map = self.lock();
        let entry = map.entry(conn).or_insert_with(Entry::new);

        let was_half_open = matches!(entry.state, BreakerState::HalfOpen { .. });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);

        let open_for = match status {
            429 => {
                entry.rate_limit_strikes = entry.rate_limit_strikes.saturating_add(1);
                let exp = BACKOFF_BASE
                    .checked_mul(1u32 << (entry.rate_limit_strikes - 1).min(16))
                    .unwrap_or(BACKOFF_CAP)
                    .min(BACKOFF_CAP);
                retry_after.unwrap_or(exp).min(BACKOFF_CAP)
            }
            401 | 403 => OPEN_AUTH_ERROR,
            _ => self.policy.open_for,
        };

        let tripped = status == 429
            || status == 401
            || status == 403
            || entry.consecutive_failures >= self.policy.failures;
        if tripped || was_half_open {
            entry.state = BreakerState::Open {
                until: now + open_for,
            };
        }
    }

    pub fn is_available(&self, conn: Uuid) -> bool {
        self.check(conn).is_none()
    }

    pub fn state(&self, conn: Uuid) -> BreakerState {
        self.state_at(conn, Instant::now())
    }

    pub fn state_at(&self, conn: Uuid, now: Instant) -> BreakerState {
        let map = self.lock();
        match map.get(&conn) {
            None => BreakerState::Closed,
            Some(e) => match e.state {
                BreakerState::Open { until } if now >= until => {
                    BreakerState::HalfOpen { probes: 0 }
                }
                other => other,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_success_from_a_stale_probe_epoch_does_not_close_the_breaker() {
        let breaker = Breaker::with_policy(1, Duration::from_secs(1), 1);
        let conn = Uuid::new_v4();
        let start = Instant::now();
        breaker.record_failure_at(conn, 500, None, start);
        let stale = breaker
            .claim_at(conn, start + Duration::from_secs(2))
            .expect("half-open probe");
        breaker.record_failure_at(conn, 500, None, start + Duration::from_secs(3));
        breaker.record_success_ticket(conn, stale);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(3))
            .is_some());
        let current = breaker
            .claim_at(conn, start + Duration::from_secs(5))
            .expect("second half-open probe");
        breaker.record_success_ticket(conn, stale);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(5))
            .is_some());
        breaker.record_success_ticket(conn, current);
        assert!(breaker
            .check_at(conn, start + Duration::from_secs(5))
            .is_none());
    }

    #[test]
    fn a_success_while_closed_stays_closed() {
        let breaker = Breaker::new();
        let conn = Uuid::new_v4();
        breaker.record_success_ticket(conn, ProbeTicket::None);
        assert!(breaker.check(conn).is_none());
    }
}
