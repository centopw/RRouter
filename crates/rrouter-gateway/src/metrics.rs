use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

const BUCKETS: [f64; 10] = [0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0];

const UNKNOWN: &str = "-";

pub const MAX_MODEL_SERIES: usize = 500;

pub const MAX_REQUEST_SERIES: usize = 2_000;

pub const MAX_LABEL_CHARS: usize = 120;

const OVERFLOW: &str = "__other__";

#[derive(Debug, Default, Clone, Copy)]
pub struct ResourceGauges {
    pub cpu_cores: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_limit_bytes: Option<u64>,
    pub network_received_bytes_total: Option<u64>,
    pub network_sent_bytes_total: Option<u64>,
    pub database_bytes: Option<u64>,
}

#[derive(Debug, Default)]
struct CacheEvents {
    hits: u64,
    misses: u64,
}

impl CacheEvents {
    fn hit(&mut self) {
        self.hits += 1;
    }

    fn miss(&mut self) {
        self.misses += 1;
    }

    fn render(&self, out: &mut String) {
        out.push_str("# HELP rrouter_cache_hits_total Non-streaming requests served from the exact-match cache.\n");
        out.push_str("# TYPE rrouter_cache_hits_total counter\n");
        out.push_str(&format!("rrouter_cache_hits_total {}\n", self.hits));

        out.push_str(
            "# HELP rrouter_cache_misses_total Cache lookups that found no servable entry.\n",
        );
        out.push_str("# TYPE rrouter_cache_misses_total counter\n");
        out.push_str(&format!("rrouter_cache_misses_total {}\n", self.misses));
    }
}

#[derive(Debug, Default)]
struct GuardrailEvents {
    input_blocks: u64,
    output_blocks: u64,
    external: [[u64; 5]; 2],
    pii: [u64; 12],
}

impl GuardrailEvents {
    fn blocked(&mut self, stage: Stage) {
        match stage {
            Stage::Input => self.input_blocks += 1,
            Stage::Output => self.output_blocks += 1,
        }
    }

    fn decide(&mut self, stage: Stage, outcome: ExternalOutcome) {
        self.external[stage.index()][outcome.index()] += 1;
    }

    fn redacted(&mut self, stage: RedactStage, report: &crate::redaction::RedactionReport) {
        if report.is_empty() {
            return;
        }
        for class in crate::redaction::PiiClass::ALL {
            self.pii[stage.index() * 4 + class.index()] += report.count(class);
        }
    }

    fn render_blocks(&self, out: &mut String) {
        out.push_str("# HELP rrouter_guardrail_blocks_total Requests refused by an API key's guardrails, by stage.\n");
        out.push_str("# TYPE rrouter_guardrail_blocks_total counter\n");
        for (stage, count) in [
            (Stage::Input, self.input_blocks),
            (Stage::Output, self.output_blocks),
        ] {
            out.push_str(&format!(
                "rrouter_guardrail_blocks_total{{stage=\"{}\"}} {count}\n",
                stage.as_str()
            ));
        }
    }

    fn render_external(&self, out: &mut String) {
        out.push_str(
            "# HELP rrouter_guardrail_external_total External guardrail callout decisions, by stage and result. errors follow the fail-open setting.\n",
        );
        out.push_str("# TYPE rrouter_guardrail_external_total counter\n");
        for stage in [Stage::Input, Stage::Output] {
            for outcome in ExternalOutcome::ALL {
                out.push_str(&format!(
                    "rrouter_guardrail_external_total{{stage=\"{}\",result=\"{}\"}} {}\n",
                    stage.as_str(),
                    outcome.as_str(),
                    self.external[stage.index()][outcome.index()]
                ));
            }
        }
    }

    fn render_pii(&self, out: &mut String) {
        out.push_str(
            "# HELP rrouter_pii_redactions_total PII values replaced, by stage and class. No label carries the text.\n",
        );
        out.push_str("# TYPE rrouter_pii_redactions_total counter\n");
        for stage in RedactStage::ALL {
            for class in crate::redaction::PiiClass::ALL {
                out.push_str(&format!(
                    "rrouter_pii_redactions_total{{stage=\"{}\",class=\"{}\"}} {}\n",
                    stage.as_str(),
                    class.as_str(),
                    self.pii[stage.index() * 4 + class.index()]
                ));
            }
        }
    }
}

#[derive(Debug, Default)]
struct Registry {
    requests: BTreeMap<(String, String, u16), u64>,
    attempts: BTreeMap<(String, u16), u64>,
    buckets: [u64; BUCKETS.len() + 1],
    duration_sum: f64,
    count: u64,
    models: BTreeSet<String>,
    series_dropped: u64,
}

static CACHE: LazyLock<Mutex<CacheEvents>> = LazyLock::new(|| Mutex::new(CacheEvents::default()));

static GUARDRAILS: LazyLock<Mutex<GuardrailEvents>> =
    LazyLock::new(|| Mutex::new(GuardrailEvents::default()));

fn cache() -> MutexGuard<'static, CacheEvents> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

fn guardrails() -> MutexGuard<'static, GuardrailEvents> {
    GUARDRAILS.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Input,
    Output,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Input => 0,
            Self::Output => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalOutcome {
    Allow,
    Block,
    Redact,
    ErrorOpen,
    ErrorClosed,
}

impl ExternalOutcome {
    pub const ALL: [ExternalOutcome; 5] = [
        ExternalOutcome::Allow,
        ExternalOutcome::Block,
        ExternalOutcome::Redact,
        ExternalOutcome::ErrorOpen,
        ExternalOutcome::ErrorClosed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Block => "block",
            Self::Redact => "redact",
            Self::ErrorOpen => "error_open",
            Self::ErrorClosed => "error_closed",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Allow => 0,
            Self::Block => 1,
            Self::Redact => 2,
            Self::ErrorOpen => 3,
            Self::ErrorClosed => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactStage {
    Input,
    Output,
    Stream,
}

impl RedactStage {
    pub const ALL: [RedactStage; 3] =
        [RedactStage::Input, RedactStage::Output, RedactStage::Stream];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Stream => "stream",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Input => 0,
            Self::Output => 1,
            Self::Stream => 2,
        }
    }
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));

fn lock() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn request_finished(provider: &str, model: &str, status: u16, elapsed: Duration) {
    lock().record_request(provider, model, status, elapsed);
}

pub fn attempt_finished(provider: &str, status: u16) {
    lock().record_attempt(provider, status);
}

impl Registry {
    fn record_request(&mut self, provider: &str, model: &str, status: u16, elapsed: Duration) {
        self.observe(elapsed);
        let provider = label(provider);
        let model = self.model_label(model);
        let mut slot = (provider, model, status);
        if !self.requests.contains_key(&slot) && self.requests.len() >= MAX_REQUEST_SERIES {
            self.series_dropped += 1;
            slot = (OVERFLOW.to_string(), OVERFLOW.to_string(), 0);
        }
        *self.requests.entry(slot).or_insert(0) += 1;
    }

    fn model_label(&mut self, model: &str) -> String {
        if model.is_empty() {
            return UNKNOWN.to_string();
        }
        let bounded = truncate(model, MAX_LABEL_CHARS).to_string();
        if self.models.contains(&bounded) {
            return bounded;
        }
        if self.models.len() >= MAX_MODEL_SERIES {
            self.series_dropped += 1;
            return OVERFLOW.to_string();
        }
        self.models.insert(bounded.clone());
        bounded
    }

    fn observe(&mut self, elapsed: Duration) {
        let elapsed = elapsed.as_secs_f64();
        let idx = BUCKETS
            .iter()
            .position(|bound| elapsed <= *bound)
            .unwrap_or(BUCKETS.len());
        self.buckets[idx] += 1;
        self.duration_sum += elapsed;
        self.count += 1;
    }

    fn record_attempt(&mut self, provider: &str, status: u16) {
        *self.attempts.entry((label(provider), status)).or_insert(0) += 1;
    }
}

pub fn cache_hit() {
    cache().hit();
}

pub fn cache_miss() {
    cache().miss();
}

pub fn guardrail_blocked(stage: Stage) {
    guardrails().blocked(stage);
}

pub fn external_decision(stage: Stage, outcome: ExternalOutcome) {
    guardrails().decide(stage, outcome);
}

pub fn pii_redacted(stage: RedactStage, report: &crate::redaction::RedactionReport) {
    guardrails().redacted(stage, report);
}

fn label(value: &str) -> String {
    if value.is_empty() {
        UNKNOWN.to_string()
    } else {
        truncate(value, MAX_LABEL_CHARS).to_string()
    }
}

fn truncate(value: &str, max_chars: usize) -> &str {
    match value.char_indices().nth(max_chars) {
        Some((idx, _)) => &value[..idx],
        None => value,
    }
}

static RTK_REQUESTS: AtomicU64 = AtomicU64::new(0);
static RTK_SAVED_BYTES: AtomicU64 = AtomicU64::new(0);
static CONTEXT_MODE_REQUESTS: AtomicU64 = AtomicU64::new(0);
static CONTEXT_MODE_SAVED_BYTES: AtomicU64 = AtomicU64::new(0);
static CAVEMAN_INJECTED: AtomicU64 = AtomicU64::new(0);

pub fn rtk(stats: &rrouter_rtk::Stats) {
    if stats.hits > 0 {
        RTK_REQUESTS.fetch_add(1, Ordering::Relaxed);
        RTK_SAVED_BYTES.fetch_add(stats.saved() as u64, Ordering::Relaxed);
    }
    if stats.context_hits > 0 {
        CONTEXT_MODE_REQUESTS.fetch_add(1, Ordering::Relaxed);
        CONTEXT_MODE_SAVED_BYTES.fetch_add(
            stats.context_before.saturating_sub(stats.context_after) as u64,
            Ordering::Relaxed,
        );
    }
}

pub fn caveman() {
    CAVEMAN_INJECTED.fetch_add(1, Ordering::Relaxed);
}

static MODEL_SYNC_LAST_SUCCESS: AtomicI64 = AtomicI64::new(0);
static MODEL_SYNC_FAILURES: AtomicU64 = AtomicU64::new(0);
static MODEL_SYNC_MODELS: AtomicU64 = AtomicU64::new(0);
static MODEL_SYNC_PROVIDERS: AtomicU64 = AtomicU64::new(0);

pub fn model_sync_ok(models: usize, providers: usize) {
    MODEL_SYNC_MODELS.store(models as u64, Ordering::Relaxed);
    MODEL_SYNC_PROVIDERS.store(providers as u64, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    MODEL_SYNC_LAST_SUCCESS.store(now, Ordering::Relaxed);
}

pub fn model_sync_error() {
    MODEL_SYNC_FAILURES.fetch_add(1, Ordering::Relaxed);
}

pub fn render(
    version: &str,
    open_connections: &[(String, bool)],
    resources: &ResourceGauges,
) -> String {
    lock().render(version, open_connections, resources)
}

fn push_gauge<T: std::fmt::Display>(out: &mut String, name: &str, help: &str, value: Option<T>) {
    let Some(value) = value else {
        return;
    };
    out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} gauge\n"));
    out.push_str(&format!("{name} {value}\n"));
}

impl Registry {
    fn render(
        &self,
        version: &str,
        open_connections: &[(String, bool)],
        resources: &ResourceGauges,
    ) -> String {
        let reg = self;
        let mut out = String::with_capacity(1024 + reg.requests.len() * 96);

        out.push_str("# HELP rrouter_build_info Build of the running gateway.\n");
        out.push_str("# TYPE rrouter_build_info gauge\n");
        out.push_str(&format!(
            "rrouter_build_info{{version=\"{}\"}} 1\n",
            escape(version)
        ));

        out.push_str(
            "# HELP rrouter_requests_total Finished requests, by provider, model and status (\"-\" = no provider).\n",
        );
        out.push_str("# TYPE rrouter_requests_total counter\n");
        for ((provider, model, status), count) in &reg.requests {
            let labels = format!(
                "provider=\"{}\",model=\"{}\",status=\"{status}\"",
                escape(provider),
                escape(model)
            );
            out.push_str(&format!("rrouter_requests_total{{{labels}}} {count}\n"));
        }

        out.push_str(
            "# HELP rrouter_metric_series_dropped_total Request observations folded into the __other__ series after a cardinality cap.\n",
        );
        out.push_str("# TYPE rrouter_metric_series_dropped_total counter\n");
        out.push_str(&format!(
            "rrouter_metric_series_dropped_total {}\n",
            reg.series_dropped
        ));

        out.push_str("# HELP rrouter_attempts_total Upstream attempts, by provider and status (0 = no answer).\n");
        out.push_str("# TYPE rrouter_attempts_total counter\n");
        for ((provider, status), count) in &reg.attempts {
            let labels = format!("provider=\"{}\",status=\"{status}\"", escape(provider));
            out.push_str(&format!("rrouter_attempts_total{{{labels}}} {count}\n"));
        }

        guardrails().render_blocks(&mut out);
        guardrails().render_external(&mut out);

        out.push_str(
            "# HELP rrouter_trace_context_rejected_total Inbound W3C trace contexts rejected, by reason. The request is served with a fresh trace.\n",
        );
        out.push_str("# TYPE rrouter_trace_context_rejected_total counter\n");
        for reason in crate::telemetry::RejectReason::ALL {
            out.push_str(&format!(
                "rrouter_trace_context_rejected_total{{reason=\"{}\"}} {}\n",
                reason.as_str(),
                crate::telemetry::rejected_count(reason)
            ));
        }

        guardrails().render_pii(&mut out);

        out.push_str("# HELP rrouter_rtk_requests_total Requests compressed by the Token Saver.\n");
        out.push_str("# TYPE rrouter_rtk_requests_total counter\n");
        out.push_str(&format!(
            "rrouter_rtk_requests_total {}\n",
            RTK_REQUESTS.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_rtk_saved_bytes_total Context bytes removed by the Token Saver.\n",
        );
        out.push_str("# TYPE rrouter_rtk_saved_bytes_total counter\n");
        out.push_str(&format!(
            "rrouter_rtk_saved_bytes_total {}\n",
            RTK_SAVED_BYTES.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_context_mode_requests_total Requests compressed by Context Mode.\n",
        );
        out.push_str("# TYPE rrouter_context_mode_requests_total counter\n");
        out.push_str(&format!(
            "rrouter_context_mode_requests_total {}\n",
            CONTEXT_MODE_REQUESTS.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_context_mode_saved_bytes_total Tool-result bytes removed by Context Mode.\n",
        );
        out.push_str("# TYPE rrouter_context_mode_saved_bytes_total counter\n");
        out.push_str(&format!(
            "rrouter_context_mode_saved_bytes_total {}\n",
            CONTEXT_MODE_SAVED_BYTES.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_caveman_injected_total Requests augmented with the terse-output instruction.\n",
        );
        out.push_str("# TYPE rrouter_caveman_injected_total counter\n");
        out.push_str(&format!(
            "rrouter_caveman_injected_total {}\n",
            CAVEMAN_INJECTED.load(Ordering::Relaxed)
        ));

        out.push_str(
            "# HELP rrouter_model_sync_last_success_timestamp_seconds Unix seconds of the last successful models.dev sync (0 = none yet).\n",
        );
        out.push_str("# TYPE rrouter_model_sync_last_success_timestamp_seconds gauge\n");
        out.push_str(&format!(
            "rrouter_model_sync_last_success_timestamp_seconds {}\n",
            MODEL_SYNC_LAST_SUCCESS.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_model_sync_failures_total models.dev syncs that failed, from the daily loop or the manual route.\n",
        );
        out.push_str("# TYPE rrouter_model_sync_failures_total counter\n");
        out.push_str(&format!(
            "rrouter_model_sync_failures_total {}\n",
            MODEL_SYNC_FAILURES.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_model_sync_models synced rows stored by the last successful models.dev sync.\n",
        );
        out.push_str("# TYPE rrouter_model_sync_models gauge\n");
        out.push_str(&format!(
            "rrouter_model_sync_models {}\n",
            MODEL_SYNC_MODELS.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP rrouter_model_sync_providers distinct providers represented after the last successful models.dev sync.\n",
        );
        out.push_str("# TYPE rrouter_model_sync_providers gauge\n");
        out.push_str(&format!(
            "rrouter_model_sync_providers {}\n",
            MODEL_SYNC_PROVIDERS.load(Ordering::Relaxed)
        ));

        push_gauge(
            &mut out,
            "rrouter_process_cpu_cores",
            "CPU cores used over the last sample window, from the cgroup or the process counters.",
            resources.cpu_cores,
        );
        push_gauge(
            &mut out,
            "rrouter_memory_used_bytes",
            "Memory in use by the gateway container or process, inactive file cache excluded.",
            resources.memory_used_bytes,
        );
        push_gauge(
            &mut out,
            "rrouter_memory_limit_bytes",
            "Memory limit of the gateway container; absent when unbounded.",
            resources.memory_limit_bytes,
        );
        push_gauge(
            &mut out,
            "rrouter_network_received_bytes_total",
            "Bytes received on non-loopback interfaces in the gateway's network namespace.",
            resources.network_received_bytes_total,
        );
        push_gauge(
            &mut out,
            "rrouter_network_sent_bytes_total",
            "Bytes sent on non-loopback interfaces in the gateway's network namespace.",
            resources.network_sent_bytes_total,
        );
        push_gauge(
            &mut out,
            "rrouter_database_bytes",
            "Bytes the gateway database occupies, including the SQLite WAL.",
            resources.database_bytes,
        );

        cache().render(&mut out);

        out.push_str("# HELP rrouter_request_duration_seconds End-to-end request latency.\n");
        out.push_str("# TYPE rrouter_request_duration_seconds histogram\n");
        let mut cumulative = 0u64;
        for (index, bound) in BUCKETS.iter().enumerate() {
            cumulative += reg.buckets[index];
            out.push_str(&format!(
                "rrouter_request_duration_seconds_bucket{{le=\"{bound}\"}} {cumulative}\n"
            ));
        }
        cumulative += reg.buckets[BUCKETS.len()];
        out.push_str(&format!(
            "rrouter_request_duration_seconds_bucket{{le=\"+Inf\"}} {cumulative}\n"
        ));
        out.push_str(&format!(
            "rrouter_request_duration_seconds_sum {}\n",
            reg.duration_sum
        ));
        out.push_str(&format!(
            "rrouter_request_duration_seconds_count {}\n",
            reg.count
        ));

        out.push_str(
            "# HELP rrouter_breaker_open Whether a connection's circuit breaker is open.\n",
        );
        out.push_str("# TYPE rrouter_breaker_open gauge\n");
        for (connection, is_open) in open_connections {
            out.push_str(&format!(
                "rrouter_breaker_open{{connection=\"{}\"}} {}\n",
                escape(connection),
                u8::from(*is_open)
            ));
        }
        out
    }
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_label_values_cannot_break_the_exposition() {
        request_finished(
            "acme",
            "evil\"model\\with\nnewline",
            200,
            Duration::from_millis(120),
        );
        let text = render("0.0.1", &[], &ResourceGauges::default());
        let line = text
            .lines()
            .find(|l| l.starts_with("rrouter_requests_total{provider=\"acme\""))
            .expect("series rendered");

        assert!(
            line.contains(r#"model="evil\"model\\with\nnewline""#),
            "label not escaped: {line}"
        );
        assert_eq!(unescaped_quotes(line) % 2, 0, "unbalanced quotes: {line}");
        assert_eq!(
            unescaped_quotes(line),
            6,
            "provider/model/status pairs: {line}"
        );
        assert_eq!(
            line.matches('\n').count(),
            0,
            "label leaked a newline: {line}"
        );
        assert!(line.trim_end().ends_with(" 1"), "count lost: {line}");
    }

    fn unescaped_quotes(line: &str) -> usize {
        let mut count = 0;
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => count += 1,
                _ => {}
            }
        }
        count
    }

    #[test]
    fn histogram_buckets_are_cumulative_and_end_at_inf() {
        request_finished("hist", "metrics-unit-model", 200, Duration::from_millis(10));
        request_finished("hist", "metrics-unit-model", 200, Duration::from_secs(3));
        let text = render("0.0.1", &[], &ResourceGauges::default());

        let series = |needle: &str| {
            text.lines()
                .find_map(|l| {
                    l.strip_prefix(needle)
                        .and_then(|rest| rest.trim().parse::<u64>().ok())
                })
                .unwrap_or_else(|| panic!("missing series {needle}"))
        };
        assert_eq!(
            series(
                r#"rrouter_requests_total{provider="hist",model="metrics-unit-model",status="200"}"#
            ),
            2,
            "both observations are counted"
        );

        let bucket = |le: &str| {
            series(&format!(
                "rrouter_request_duration_seconds_bucket{{le=\"{le}\"}} "
            ))
        };
        let bounds = [
            "0.05", "0.1", "0.25", "0.5", "1", "2", "5", "10", "30", "60", "+Inf",
        ];
        for pair in bounds.windows(2) {
            assert!(
                bucket(pair[0]) <= bucket(pair[1]),
                "buckets must be cumulative: {} > {}",
                pair[0],
                pair[1]
            );
        }
        let count = series("rrouter_request_duration_seconds_count ");
        assert_eq!(bucket("+Inf"), count, "+Inf covers every observation");
        assert!(
            bucket("0.05") >= 1,
            "a 10 ms observation fits the first bucket"
        );
    }

    #[test]
    fn breaker_gauge_is_zero_or_one_per_connection() {
        let text = render(
            "9.9.9",
            &[("c-1".to_string(), false), ("c-2".to_string(), true)],
            &ResourceGauges::default(),
        );
        assert!(
            text.contains(r#"rrouter_breaker_open{connection="c-1"} 0"#),
            "{text}"
        );
        assert!(
            text.contains(r#"rrouter_breaker_open{connection="c-2"} 1"#),
            "{text}"
        );
        assert!(
            text.contains(r#"rrouter_build_info{version="9.9.9"} 1"#),
            "{text}"
        );
    }

    fn request_series(text: &str) -> Vec<&str> {
        text.lines()
            .filter(|line| line.starts_with("rrouter_requests_total{"))
            .collect()
    }

    fn series_total(lines: &[&str]) -> u64 {
        lines
            .iter()
            .filter_map(|line| line.rsplit(' ').next()?.parse::<u64>().ok())
            .sum()
    }

    #[test]
    fn a_flood_of_client_models_stays_within_the_series_caps() {
        let mut reg = Registry::default();
        for index in 0..5_000 {
            reg.record_request(
                "acme",
                &format!("attacker-model-{index}"),
                200,
                Duration::from_millis(1),
            );
        }

        assert_eq!(
            reg.requests.len(),
            MAX_MODEL_SERIES + 1,
            "one series per distinct model, plus the overflow series"
        );
        assert_eq!(reg.series_dropped, (5_000 - MAX_MODEL_SERIES) as u64);

        let text = reg.render("0.0.1", &[], &ResourceGauges::default());
        let lines = request_series(&text);
        assert_eq!(lines.len(), MAX_MODEL_SERIES + 1);
        assert!(
            lines.iter().all(|line| line.len() < 256),
            "a single series line must stay short"
        );
        assert!(
            text.len() < 256 * 1024,
            "5000 hostile ids must not inflate the scrape: {} bytes",
            text.len()
        );

        let overflow = lines
            .iter()
            .find(|line| line.contains(r#"model="__other__""#))
            .expect("overflow series rendered");
        assert!(
            overflow.ends_with(&format!(" {}", 5_000 - MAX_MODEL_SERIES)),
            "{overflow}"
        );
        assert_eq!(series_total(&lines), 5_000);
        assert!(
            text.contains("rrouter_metric_series_dropped_total 4500"),
            "dropped observations are exported: {text}"
        );
        assert_eq!(
            text.lines()
                .find_map(|l| l.strip_prefix("rrouter_request_duration_seconds_count "))
                .and_then(|v| v.parse::<u64>().ok()),
            Some(5_000),
            "the histogram still counts every request"
        );
    }

    #[test]
    fn a_known_model_keeps_its_own_series_after_the_cap() {
        let mut reg = Registry::default();
        reg.record_request("acme", "real-model", 200, Duration::from_millis(1));
        for index in 0..MAX_MODEL_SERIES + 10 {
            reg.record_request(
                "acme",
                &format!("noise-{index}"),
                200,
                Duration::from_millis(1),
            );
        }
        reg.record_request("acme", "real-model", 200, Duration::from_millis(1));

        let text = reg.render("0.0.1", &[], &ResourceGauges::default());
        assert!(
            text.contains(
                r#"rrouter_requests_total{provider="acme",model="real-model",status="200"} 2"#
            ),
            "{text}"
        );
    }

    #[test]
    fn oversized_labels_are_truncated_on_a_character_boundary() {
        let mut reg = Registry::default();
        let long = "é".repeat(5_000);
        reg.record_request("acme", &long, 200, Duration::from_millis(1));

        let text = reg.render("0.0.1", &[], &ResourceGauges::default());
        let line = request_series(&text)
            .into_iter()
            .next()
            .expect("series rendered");
        let model = line
            .split("model=\"")
            .nth(1)
            .expect("model label")
            .split('"')
            .next()
            .expect("closed label");
        assert_eq!(model.chars().count(), MAX_LABEL_CHARS);
        assert_eq!(model, "é".repeat(MAX_LABEL_CHARS));
        assert!(
            reg.models.contains(&"é".repeat(MAX_LABEL_CHARS)),
            "the truncated id owns the series"
        );
    }

    #[test]
    fn the_series_cap_also_bounds_provider_and_status_combinations() {
        let mut reg = Registry::default();
        let observations = MAX_REQUEST_SERIES + 100;
        for index in 0..observations {
            reg.record_request(
                &format!("provider-{index}"),
                "one-model",
                200,
                Duration::from_millis(1),
            );
        }

        assert_eq!(reg.requests.len(), MAX_REQUEST_SERIES + 1);
        assert_eq!(reg.series_dropped, 100);
        let text = reg.render("0.0.1", &[], &ResourceGauges::default());
        assert_eq!(series_total(&request_series(&text)), observations as u64);
    }

    #[test]
    fn rtk_and_context_mode_counters_stay_separate() {
        let read = |name: &str| {
            let text = render("0.0.1", &[], &ResourceGauges::default());
            text.lines()
                .find_map(|l| {
                    l.strip_prefix(&format!("{name} "))?
                        .trim()
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or_else(|| panic!("missing metric {name}"))
        };
        let rtk_req0 = read("rrouter_rtk_requests_total");
        let rtk_saved0 = read("rrouter_rtk_saved_bytes_total");
        let ctx_req0 = read("rrouter_context_mode_requests_total");
        let ctx_saved0 = read("rrouter_context_mode_saved_bytes_total");

        rtk(&rrouter_rtk::Stats {
            before: 2_000,
            after: 500,
            hits: 1,
            context_before: 500,
            context_after: 500,
            context_hits: 0,
            ..Default::default()
        });
        assert_eq!(read("rrouter_rtk_requests_total"), rtk_req0 + 1);
        assert_eq!(read("rrouter_rtk_saved_bytes_total"), rtk_saved0 + 1_500);
        assert_eq!(read("rrouter_context_mode_requests_total"), ctx_req0);
        assert_eq!(read("rrouter_context_mode_saved_bytes_total"), ctx_saved0);

        rtk(&rrouter_rtk::Stats {
            before: 10_000,
            after: 10_000,
            hits: 0,
            context_before: 10_000,
            context_after: 3_500,
            context_hits: 1,
            ..Default::default()
        });
        assert_eq!(read("rrouter_rtk_requests_total"), rtk_req0 + 1);
        assert_eq!(read("rrouter_rtk_saved_bytes_total"), rtk_saved0 + 1_500);
        assert_eq!(read("rrouter_context_mode_requests_total"), ctx_req0 + 1);
        assert_eq!(
            read("rrouter_context_mode_saved_bytes_total"),
            ctx_saved0 + 6_500
        );

        rtk(&rrouter_rtk::Stats {
            before: 20_000,
            after: 12_000,
            hits: 1,
            context_before: 12_000,
            context_after: 4_000,
            context_hits: 1,
            ..Default::default()
        });
        assert_eq!(read("rrouter_rtk_requests_total"), rtk_req0 + 2);
        assert_eq!(read("rrouter_rtk_saved_bytes_total"), rtk_saved0 + 9_500);
        assert_eq!(read("rrouter_context_mode_requests_total"), ctx_req0 + 2);
        assert_eq!(
            read("rrouter_context_mode_saved_bytes_total"),
            ctx_saved0 + 14_500
        );
    }
}
