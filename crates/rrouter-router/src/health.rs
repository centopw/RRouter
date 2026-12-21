use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_SAMPLES: usize = 64;
pub const MAX_CANDIDATES: usize = 1024;

const DEFAULT_ALLOWED_FAILS: u32 = 3;
const DEFAULT_COOLDOWN_SECS: u64 = 30;
const DEFAULT_WINDOW_SECS: u64 = 60;
const DEFAULT_MIN_SAMPLES: u32 = 5;
const DEFAULT_ERROR_RATE: f64 = 0.5;

type ByModel = HashMap<String, Window>;
type Windows = HashMap<Uuid, ByModel>;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct HealthConfig {
    pub allowed_fails: u32,
    #[serde(alias = "cooldown_time")]
    pub cooldown_time_secs: u64,
    pub window_secs: u64,
    pub min_samples: u32,
    pub error_rate: f64,
    pub latency_threshold_ms: u64,
    pub probes: u8,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            allowed_fails: DEFAULT_ALLOWED_FAILS,
            cooldown_time_secs: DEFAULT_COOLDOWN_SECS,
            window_secs: DEFAULT_WINDOW_SECS,
            min_samples: DEFAULT_MIN_SAMPLES,
            error_rate: DEFAULT_ERROR_RATE,
            latency_threshold_ms: 0,
            probes: 1,
        }
    }
}

impl HealthConfig {
    pub fn sanitized(self) -> Self {
        Self {
            allowed_fails: self.allowed_fails.max(1),
            cooldown_time_secs: self.cooldown_time_secs.max(1),
            window_secs: self.window_secs.max(1),
            min_samples: self.min_samples.max(1),
            error_rate: if self.error_rate.is_finite() {
                self.error_rate.clamp(0.0, 1.0)
            } else {
                DEFAULT_ERROR_RATE
            },
            latency_threshold_ms: self.latency_threshold_ms,
            probes: self.probes.max(1),
        }
    }

    pub fn cooldown(&self) -> Duration {
        Duration::from_secs(self.cooldown_time_secs.max(1))
    }

    pub fn window(&self) -> Duration {
        Duration::from_secs(self.window_secs.max(1))
    }

    pub fn latency_threshold(&self) -> Option<Duration> {
        (self.latency_threshold_ms > 0).then(|| Duration::from_millis(self.latency_threshold_ms))
    }

    pub fn is_degraded(&self, signal: &HealthSignal) -> bool {
        self.error_rate > 0.0
            && signal.samples >= self.min_samples
            && signal.error_rate >= self.error_rate
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HealthSignal {
    pub samples: u32,
    pub failures: u32,
    pub error_rate: f64,
    pub mean_latency: Option<Duration>,
    pub benched_for: Option<Duration>,
}

impl HealthSignal {
    pub fn is_empty(&self) -> bool {
        self.samples == 0 && self.benched_for.is_none()
    }

    pub fn is_benched(&self) -> bool {
        self.benched_for.is_some()
    }

    pub fn score(&self, config: &HealthConfig) -> f64 {
        let latency = match (self.mean_latency, config.latency_threshold()) {
            (Some(mean), Some(threshold)) if !threshold.is_zero() => {
                (mean.as_secs_f64() / threshold.as_secs_f64()).min(4.0)
            }
            _ => 0.0,
        };
        self.error_rate + latency
    }
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Instant,
    ok: bool,
    latency: Option<Duration>,
}

#[derive(Debug)]
struct Window {
    samples: VecDeque<Sample>,
    consecutive_failures: u32,
    last_seen: Instant,
    benched_until: Option<Instant>,
}

impl Window {
    fn new(now: Instant) -> Self {
        Self {
            samples: VecDeque::new(),
            consecutive_failures: 0,
            last_seen: now,
            benched_until: None,
        }
    }

    fn prune(&mut self, span: Duration, now: Instant) {
        self.samples
            .retain(|sample| now.saturating_duration_since(sample.at) <= span);
    }

    fn benched_for(&self, now: Instant) -> Option<Duration> {
        self.benched_until
            .and_then(|until| (until > now).then(|| until.duration_since(now)))
    }

    fn is_live(&self, now: Instant) -> bool {
        !self.samples.is_empty() || self.benched_for(now).is_some()
    }

    fn signal(&self, now: Instant) -> HealthSignal {
        let samples = self.samples.len() as u32;
        let failures = self.samples.iter().filter(|sample| !sample.ok).count() as u32;
        let mut total = Duration::ZERO;
        let mut timed = 0u32;
        for sample in &self.samples {
            if let Some(latency) = sample.latency {
                total += latency;
                timed += 1;
            }
        }
        HealthSignal {
            samples,
            failures,
            error_rate: if samples == 0 {
                0.0
            } else {
                f64::from(failures) / f64::from(samples)
            },
            mean_latency: (timed > 0).then(|| total / timed),
            benched_for: self.benched_for(now),
        }
    }

    fn push(&mut self, config: &HealthConfig, ok: bool, latency: Option<Duration>, now: Instant) {
        self.last_seen = now;
        self.prune(config.window(), now);
        self.samples.push_back(Sample {
            at: now,
            ok,
            latency,
        });
        while self.samples.len() > MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.consecutive_failures = if ok {
            0
        } else {
            self.consecutive_failures.saturating_add(1)
        };
        if ok {
            self.benched_until = None;
        } else if self.consecutive_failures >= config.allowed_fails
            || config.is_degraded(&self.signal(now))
        {
            self.benched_until = Some(now + config.cooldown());
        }
    }
}

pub struct Health {
    config: HealthConfig,
    windows: Mutex<Windows>,
}

impl Default for Health {
    fn default() -> Self {
        Self::new(HealthConfig::default())
    }
}

impl Health {
    pub fn new(config: HealthConfig) -> Self {
        Self {
            config: config.sanitized(),
            windows: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> HealthConfig {
        self.config
    }

    pub fn window(&self) -> Duration {
        self.config.window()
    }

    pub fn record(
        &self,
        conn: Uuid,
        model: &str,
        ok: bool,
        latency: Option<Duration>,
    ) -> HealthSignal {
        self.record_at(
            conn,
            model,
            ok,
            latency,
            tokio::time::Instant::now().into_std(),
        )
    }

    pub fn record_at(
        &self,
        conn: Uuid,
        model: &str,
        ok: bool,
        latency: Option<Duration>,
        now: Instant,
    ) -> HealthSignal {
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(window) = map
            .get_mut(&conn)
            .and_then(|by_model| by_model.get_mut(model))
        {
            window.push(&self.config, ok, latency, now);
            return window.signal(now);
        }
        if tracked(&map) >= MAX_CANDIDATES {
            evict_oldest(&mut map);
        }
        let window = map
            .entry(conn)
            .or_default()
            .entry(model.to_string())
            .or_insert_with(|| Window::new(now));
        window.push(&self.config, ok, latency, now);
        window.signal(now)
    }

    pub fn signal(&self, conn: Uuid, model: &str) -> HealthSignal {
        self.signal_at(conn, model, tokio::time::Instant::now().into_std())
    }

    pub fn signal_at(&self, conn: Uuid, model: &str, now: Instant) -> HealthSignal {
        let span = self.window();
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let Some(by_model) = map.get_mut(&conn) else {
            return HealthSignal::default();
        };
        let Some(window) = by_model.get_mut(model) else {
            return HealthSignal::default();
        };
        window.prune(span, now);
        let signal = window.signal(now);
        if !window.is_live(now) {
            by_model.remove(model);
        }
        let empty = by_model.is_empty();
        if empty {
            map.remove(&conn);
        }
        signal
    }

    pub fn degraded_at(&self, conn: Uuid, model: &str, now: Instant) -> Option<HealthSignal> {
        let signal = self.signal_at(conn, model, now);
        self.config.is_degraded(&signal).then_some(signal)
    }

    pub fn benched_for(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.signal(conn, model).benched_for
    }

    pub fn reset(&self, conn: Uuid, model: &str) {
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let Some(by_model) = map.get_mut(&conn) else {
            return;
        };
        by_model.remove(model);
        if by_model.is_empty() {
            map.remove(&conn);
        }
    }

    pub fn clear(&self) {
        self.windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn tracked(&self) -> usize {
        tracked(&self.windows.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn snapshot_at(&self, now: Instant) -> Vec<(Uuid, String, HealthSignal)> {
        let span = self.window();
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = Vec::with_capacity(tracked(&map));
        for (conn, by_model) in map.iter_mut() {
            by_model.retain(|_, window| {
                window.prune(span, now);
                window.is_live(now)
            });
            for (model, window) in by_model.iter() {
                rows.push((*conn, model.clone(), window.signal(now)));
            }
        }
        map.retain(|_, by_model| !by_model.is_empty());
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        rows
    }

    pub fn view(&self) -> HealthView {
        self.view_at(tokio::time::Instant::now().into_std())
    }

    pub fn view_at(&self, now: Instant) -> HealthView {
        self.snapshot_at(now).into_iter().fold(
            HealthView::new(self.config),
            |mut view, (conn, model, signal)| {
                view.insert(conn, model, signal);
                view
            },
        )
    }
}

fn tracked(map: &Windows) -> usize {
    map.values().map(HashMap::len).sum()
}

fn evict_oldest(map: &mut Windows) {
    let oldest = map
        .iter()
        .flat_map(|(conn, by_model)| {
            by_model
                .iter()
                .map(move |(model, window)| (window.last_seen, *conn, model.clone()))
        })
        .min_by(|a, b| a.0.cmp(&b.0));
    let Some((_, conn, model)) = oldest else {
        return;
    };
    if let Some(by_model) = map.get_mut(&conn) {
        by_model.remove(&model);
        if by_model.is_empty() {
            map.remove(&conn);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HealthView {
    config: HealthConfig,
    signals: HashMap<(Uuid, String), HealthSignal>,
}

impl HealthView {
    pub fn new(config: HealthConfig) -> Self {
        Self {
            config,
            signals: HashMap::new(),
        }
    }

    pub fn insert(&mut self, conn: Uuid, model: String, signal: HealthSignal) {
        self.signals.insert((conn, model), signal);
    }

    pub fn get(&self, conn: Uuid, model: &str) -> Option<&HealthSignal> {
        self.signals.get(&(conn, model.to_string()))
    }

    pub fn score(&self, conn: Uuid, model: &str) -> f64 {
        self.get(conn, model)
            .map(|signal| signal.score(&self.config))
            .unwrap_or(0.0)
    }

    pub fn is_unhealthy(&self, conn: Uuid, model: &str) -> bool {
        self.wait(conn, model).is_some()
    }

    pub fn is_degraded(&self, conn: Uuid, model: &str) -> bool {
        self.get(conn, model)
            .is_some_and(|signal| self.config.is_degraded(signal))
    }

    pub fn wait(&self, conn: Uuid, model: &str) -> Option<Duration> {
        self.get(conn, model).and_then(|signal| signal.benched_for)
    }

    pub fn config(&self) -> HealthConfig {
        self.config
    }

    pub fn iter(&self) -> impl Iterator<Item = (Uuid, &str, &HealthSignal)> {
        self.signals
            .iter()
            .map(|((conn, model), signal)| (*conn, model.as_str(), signal))
    }

    pub fn is_empty(&self) -> bool {
        self.signals.is_empty()
    }

    pub fn len(&self) -> usize {
        self.signals.len()
    }
}
