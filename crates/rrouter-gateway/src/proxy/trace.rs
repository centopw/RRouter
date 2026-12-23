use super::policy::reasoning_effort_of;
use super::wire::CLIENT_CLOSED;
use crate::error::error_response;
use crate::state::{AppState, Caller, RateLimits, WindowUsage};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use rrouter_core::{Dialect, Error, Refusal, Result, Usage};
use rrouter_router::{Candidate, Plan};
use rrouter_store::{ApiKey, AttemptRecord, UsageRecord};
use serde_json::Value;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tracing::Instrument;
use uuid::Uuid;

pub(super) struct AttemptAbort<'a> {
    pub(super) trace: &'a RequestTrace,
    pub(super) state: &'a Arc<AppState>,
    pub(super) candidate: Candidate,
    pub(super) child: crate::telemetry::TraceContext,
    pub(super) number: u32,
    pub(super) started: Instant,
    pub(super) settled: bool,
}

impl Drop for AttemptAbort<'_> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        self.trace.attempted(
            self.state,
            &self.candidate,
            &self.child,
            self.number,
            self.started,
            499,
            Some(
                "attempt aborted before a verdict (hedged loser or client disconnect)".to_string(),
            ),
        );
    }
}

#[derive(Clone)]
pub(super) struct AttemptTrace {
    pub(super) context: crate::telemetry::TraceContext,
    pub(super) tracestate: Option<String>,
}

pub(super) fn inject_trace_headers(headers: &mut axum::http::HeaderMap, trace: &AttemptTrace) {
    headers.remove("traceparent");
    headers.remove("tracestate");
    if let Ok(value) = HeaderValue::from_str(&trace.context.outbound_traceparent()) {
        headers.insert("traceparent", value);
    }
    if let Some(tracestate) = trace.tracestate.as_deref() {
        if !tracestate.is_empty() {
            if let Ok(value) = HeaderValue::from_str(tracestate) {
                headers.insert("tracestate", value);
            }
        }
    }
}

pub(super) struct RequestTrace {
    pub(super) request_id: Uuid,
    inbound: Dialect,
    pub(super) trace: crate::telemetry::TraceContext,
    pub(super) tracestate: Option<String>,
    span: tracing::Span,
    attempts: AtomicU32,
    authenticated: AtomicBool,
    track_tpm: AtomicBool,
    recorded: Arc<AtomicBool>,
    input_tokens_est: AtomicU32,
    upstream_ms: AtomicU32,
    budget_hold: Mutex<Option<Arc<crate::state::BudgetHold>>>,
    inner: Mutex<TraceLabels>,
    state: Mutex<Option<Arc<AppState>>>,
    started: Instant,
}

#[derive(Default)]
pub(super) struct TraceLabels {
    model: String,
    requested_model: Option<String>,
    reasoning_effort: Option<String>,
    service_tier: Option<String>,
    session_id: Option<String>,
    end_user: Option<String>,
    tag: Option<String>,
    fallback_reason: Option<String>,
    resolved_ref: Option<String>,
    route_trail: Vec<String>,
    pub(super) provider: String,
    pub(super) connection: Option<Uuid>,
    key: Option<Uuid>,
    limits: Option<RateLimits>,
}

impl RequestTrace {
    pub(super) fn new(request_id: Uuid, inbound: Dialect, headers: Option<&HeaderMap>) -> Self {
        let traceparent = headers
            .and_then(|headers| headers.get("traceparent"))
            .and_then(|value| value.to_str().ok());
        let tracestate = headers
            .and_then(|headers| headers.get("tracestate"))
            .and_then(|value| value.to_str().ok());
        let started = crate::telemetry::start(traceparent, tracestate);
        let (end_user, tag) = crate::headers::attribution(headers);
        let labels = TraceLabels {
            session_id: crate::headers::session_id_of(headers),
            end_user,
            tag,
            ..TraceLabels::default()
        };
        Self {
            request_id,
            inbound,
            span: crate::telemetry::request_span(request_id, inbound, &started.context),
            trace: started.context,
            tracestate: started.tracestate,
            attempts: AtomicU32::new(0),
            authenticated: AtomicBool::new(false),
            track_tpm: AtomicBool::new(false),
            recorded: Arc::new(AtomicBool::new(false)),
            input_tokens_est: AtomicU32::new(0),
            upstream_ms: AtomicU32::new(0),
            budget_hold: Mutex::new(None),
            inner: Mutex::new(labels),
            state: Mutex::new(None),
            started: Instant::now(),
        }
    }

    pub(super) fn attach(&self, state: &Arc<AppState>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(state));
    }

    pub(super) fn mark_recorded(&self) {
        self.recorded.store(true, Ordering::Release);
    }

    pub(super) fn recorded_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.recorded)
    }

    pub(super) fn canary_seed(&self, affinity: Option<u64>) -> u64 {
        affinity.unwrap_or_else(|| rrouter_router::canary_seed(self.request_id.as_bytes()))
    }

    pub(super) fn note_inbound_body(&self, body: &[u8]) {
        let estimate = (body.len() / 4).min(u32::MAX as usize) as u32;
        self.input_tokens_est.store(estimate, Ordering::Relaxed);
    }

    pub(super) fn attempt_context(&self) -> crate::telemetry::TraceContext {
        self.trace.child(&mut crate::telemetry::RandomIds)
    }

    pub(super) fn track_tpm_for(&self, key: &ApiKey) {
        self.set_track_tpm(key.tpm > 0);
    }

    pub(super) fn meta(&self) -> RequestMeta {
        let labels = self.labels();
        RequestMeta {
            requested_model: labels.requested_model.clone(),
            reasoning_effort: labels.reasoning_effort.clone(),
            service_tier: labels.service_tier.clone(),
            session_id: labels.session_id.clone(),
            end_user: labels.end_user.clone(),
            tag: labels.tag.clone(),
            fallback_reason: labels.fallback_reason.clone(),
        }
    }

    pub(super) fn set_fallback_reason(&self, reason: Option<&str>) {
        self.labels().fallback_reason = reason.map(str::to_string);
    }

    pub(super) fn label_plan(&self, plan: &Plan) {
        let mut labels = self.labels();
        labels.resolved_ref = Some(plan.model.clone());
        labels.route_trail = plan.route.iter().map(|step| step.summary()).collect();
    }

    pub(super) fn resolved_ref(&self) -> Option<String> {
        self.labels().resolved_ref.clone()
    }

    pub(super) fn route_trail(&self) -> Option<String> {
        let trail = self.labels().route_trail.join("\n");
        (!trail.is_empty()).then_some(trail)
    }

    pub(super) fn set_budget_hold(&self, hold: Option<Arc<crate::state::BudgetHold>>) {
        *self.budget_hold.lock().unwrap_or_else(|e| e.into_inner()) = hold;
    }

    pub(super) fn take_budget_hold(&self) -> Option<Arc<crate::state::BudgetHold>> {
        self.budget_hold
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub(super) fn trace_id(&self) -> &str {
        &self.trace.trace_id
    }

    pub(super) fn labels(&self) -> MutexGuard<'_, TraceLabels> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn set_key(&self, key: Option<Uuid>) {
        self.labels().key = key;
    }

    fn set_track_tpm(&self, track: bool) {
        self.track_tpm.store(track, Ordering::Relaxed);
    }

    pub(super) fn tracks_tpm(&self) -> bool {
        self.track_tpm.load(Ordering::Relaxed)
    }

    pub(super) async fn authenticate(
        &self,
        state: &AppState,
        headers: &HeaderMap,
    ) -> Result<Caller> {
        let caller = state.authenticate(headers).await?;
        self.set_key(caller.key_id());
        self.set_track_tpm(caller.tracks_tpm());
        self.authenticated.store(true, Ordering::Relaxed);
        Ok(caller)
    }

    pub(super) fn authenticate_internal(&self) -> Caller {
        self.set_key(None);
        self.set_track_tpm(false);
        self.authenticated.store(true, Ordering::Relaxed);
        Caller::Anonymous
    }

    pub(super) fn set_rate_limits(&self, limits: RateLimits) {
        self.labels().limits = Some(limits);
    }

    fn apply_rate_headers(&self, headers: &mut HeaderMap) {
        let limits = self.labels().limits;
        let Some(limits) = limits else {
            return;
        };
        let mut set = |name: &'static str, value: String| {
            if let (Ok(name), Ok(value)) = (
                header::HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                headers.insert(name, value);
            }
        };
        let reset = |window: WindowUsage| format!("{}s", window.reset_in.as_secs().max(1));
        if let Some(window) = limits.requests {
            set("x-ratelimit-limit-requests", window.limit.to_string());
            set(
                "x-ratelimit-remaining-requests",
                window.remaining.to_string(),
            );
            set("x-ratelimit-reset-requests", reset(window));
            if self.inbound == Dialect::AnthropicMessages {
                set(
                    "anthropic-ratelimit-requests-limit",
                    window.limit.to_string(),
                );
                set(
                    "anthropic-ratelimit-requests-remaining",
                    window.remaining.to_string(),
                );
                set("anthropic-ratelimit-requests-reset", reset(window));
            }
        }
        if let Some(window) = limits.tokens {
            set("x-ratelimit-limit-tokens", window.limit.to_string());
            set("x-ratelimit-remaining-tokens", window.remaining.to_string());
            set("x-ratelimit-reset-tokens", reset(window));
            if self.inbound == Dialect::AnthropicMessages {
                set("anthropic-ratelimit-tokens-limit", window.limit.to_string());
                set(
                    "anthropic-ratelimit-tokens-remaining",
                    window.remaining.to_string(),
                );
                set("anthropic-ratelimit-tokens-reset", reset(window));
            }
        }
        if let Some(remaining) = limits.budget_tokens_remaining {
            set("x-rrouter-budget-remaining-tokens", remaining.to_string());
        }
        if let Some(remaining) = limits.budget_micros_remaining {
            set("x-rrouter-budget-remaining-micros", remaining.to_string());
        }
    }

    pub(super) fn set_upstream_ms(&self, elapsed: std::time::Duration) {
        self.upstream_ms.store(
            (elapsed.as_millis().min(u32::MAX as u128) as u32).max(1),
            Ordering::Relaxed,
        );
    }

    pub(super) fn upstream_ms(&self) -> u32 {
        self.upstream_ms.load(Ordering::Relaxed)
    }

    pub(super) fn set_model(&self, model: &str) {
        self.labels().model = model.to_string();
    }

    pub(super) fn set_requested_model(&self, model: &str) {
        self.labels().requested_model = Some(model.to_string());
    }

    pub(super) fn set_reasoning_effort(&self, body: &Value) {
        let mut labels = self.labels();
        labels.reasoning_effort = reasoning_effort_of(body);
        labels.service_tier = body
            .get("service_tier")
            .and_then(Value::as_str)
            .map(|tier| tier.trim().to_lowercase())
            .filter(|tier| !tier.is_empty());
    }

    pub(super) fn fill_reasoning_effort(&self, outbound: &Value) {
        let mut labels = self.labels();
        if labels.reasoning_effort.is_none() {
            labels.reasoning_effort = reasoning_effort_of(outbound);
        }
    }

    pub(super) fn set_provider(&self, provider: &str) {
        self.labels().provider = provider.to_string();
    }

    pub(super) fn next_attempt(&self) -> (u32, Instant) {
        (
            self.attempts.fetch_add(1, Ordering::Relaxed) + 1,
            Instant::now(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn attempted(
        &self,
        state: &Arc<AppState>,
        candidate: &Candidate,
        child: &crate::telemetry::TraceContext,
        number: u32,
        started: Instant,
        status: u16,
        error: Option<String>,
    ) {
        let logged_conn = rrouter_router::free_mode::logged_connection_id(candidate.connection);
        let auth_mode = if logged_conn.is_some() {
            "account"
        } else {
            "anonymous"
        };
        let key = {
            let mut labels = self.labels();
            labels.provider.clone_from(&candidate.provider);
            labels.connection = logged_conn;
            labels.key
        };
        crate::metrics::attempt_finished(&candidate.provider, status);
        let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        macro_rules! attempt_line {
            ($level:path) => {
                $level!(
                    trace_id = %self.trace.trace_id,
                    span_id = %child.span_id,
                    parent_span_id = %child.parent_span_id.as_deref().unwrap_or(""),
                    provider = %candidate.provider,
                    model = %candidate.model,
                    auth_mode,
                    status,
                    latency_ms,
                    "attempt"
                )
            };
        }
        if state.config.load().access_log {
            attempt_line!(tracing::info);
        } else {
            attempt_line!(tracing::debug);
        }
        if status == 200 {
            if let Some(conn_id) = logged_conn {
                spawn_latency(
                    state,
                    conn_id,
                    started.elapsed().as_millis().min(u32::MAX as u128) as u32,
                );
            }
        }
        spawn_attempt(
            state,
            AttemptRecord {
                id: None,
                request_id: self.request_id,
                ts: crate::now_unix(),
                attempt: number,
                provider: candidate.provider.clone(),
                model: candidate.model.clone(),
                connection_id: logged_conn,
                status,
                error,
                latency_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
                key_id: key,
            },
        );
    }

    pub(super) async fn time<T, F, Fut>(
        &self,
        state: &Arc<AppState>,
        candidate: Candidate,
        send: F,
    ) -> Result<T>
    where
        F: FnOnce(Candidate, std::sync::Arc<AttemptTrace>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let (number, started) = self.next_attempt();
        let target = candidate.clone();
        let child = self.trace.child(&mut crate::telemetry::RandomIds);
        let attempt_trace = std::sync::Arc::new(AttemptTrace {
            context: child.clone(),
            tracestate: self.tracestate.clone(),
        });
        let logged_child = child;
        let mut abort = AttemptAbort {
            trace: self,
            state,
            candidate: target.clone(),
            child: logged_child.clone(),
            number,
            started,
            settled: false,
        };
        let span =
            crate::telemetry::attempt_span(&self.span, &target.provider, &target.model, number);
        let result = send(candidate, std::sync::Arc::clone(&attempt_trace))
            .instrument(span.clone())
            .await;
        abort.settled = true;
        drop(abort);
        let status = match &result {
            Ok(_) => 200,
            Err(e) => attempt_status(e),
        };
        span.record("status", status);
        if let Err(e) = &result {
            span.record("error", tracing::field::display(e));
        }
        span.in_scope(|| match &result {
            Ok(_) => self.attempted(state, &target, &logged_child, number, started, status, None),
            Err(e) => self.attempted(
                state,
                &target,
                &logged_child,
                number,
                started,
                status,
                Some(e.to_string()),
            ),
        });
        if let Err(e) = &result {
            if let Some(refusal) = e.refusal() {
                if let Some(conn_id) =
                    rrouter_router::free_mode::logged_connection_id(target.connection)
                {
                    record_account_refusal(state, conn_id, refusal, &e.to_string());
                }
            }
        }
        result
    }

    pub(super) fn respond(&self, elapsed: Duration, mut resp: Response) -> Response {
        self.finish(elapsed, resp.status().as_u16());
        if let Ok(value) = HeaderValue::from_str(&self.request_id.to_string()) {
            resp.headers_mut().insert("x-request-id", value);
        }
        if let Ok(value) = HeaderValue::from_str(self.trace_id()) {
            resp.headers_mut().insert("x-trace-id", value);
        }
        self.apply_rate_headers(resp.headers_mut());
        resp
    }

    pub(super) fn fail(
        &self,
        state: &Arc<AppState>,
        started: Instant,
        inbound: Dialect,
        err: &Error,
    ) -> Response {
        self.fail_at(state, started, inbound, endpoint_of(inbound), err)
    }

    pub(super) fn fail_at(
        &self,
        state: &Arc<AppState>,
        started: Instant,
        inbound: Dialect,
        endpoint: &'static str,
        err: &Error,
    ) -> Response {
        let (provider, model, key, connection) = {
            let labels = self.labels();
            (
                labels.provider.clone(),
                labels.model.clone(),
                labels.key,
                labels.connection,
            )
        };
        tracing::warn!(
            request_id = %self.request_id,
            provider = %provider,
            model = %model,
            status = err.status(),
            error = %err,
            "request failed"
        );
        if !self.authenticated.load(Ordering::Relaxed) {
            return self.respond(started.elapsed(), error_response(inbound, err));
        }
        let meta = self.meta();
        let unrouted_reason = provider
            .is_empty()
            .then(|| classify_unrouted(err).to_string());
        let rec = UsageRecord {
            id: None,
            ts: crate::now_unix(),
            request_id: Some(self.request_id),
            trace_id: Some(self.trace_id().to_string()),
            provider,
            model,
            connection_id: connection,
            endpoint: Some(endpoint.to_string()),
            key_id: key,
            cost_micros: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            ttft_ms: 0,
            upstream_ms: self.upstream_ms(),
            status: err.status(),
            streamed: false,
            error: Some(err.to_string()),
            requested_model: meta.requested_model,
            finish_reason: None,
            reasoning_effort: meta.reasoning_effort,
            reasoning_tokens: 0,
            session_id: meta.session_id,
            end_user: meta.end_user,
            tag: meta.tag,
            fallback_reason: meta.fallback_reason,
            unrouted_reason,
            resolved_ref: self.resolved_ref(),
            route_trail: self.route_trail(),
        };
        let store = Arc::clone(&state.store);
        let access_log = state.config.load().access_log;
        let budget_hold = self.take_budget_hold();
        tokio::spawn(async move {
            let _budget_hold = budget_hold;
            match store.record_usage(&rec).await {
                Err(e) => tracing::warn!(error = %e, "failure record failed"),
                Ok(()) if access_log => access_line(&rec),
                Ok(()) => {}
            }
        });
        self.respond(started.elapsed(), error_response(inbound, err))
    }

    fn finish(&self, elapsed: Duration, status: u16) {
        self.mark_recorded();
        let (provider, model) = {
            let labels = self.labels();
            (labels.provider.clone(), labels.model.clone())
        };
        crate::metrics::request_finished(&provider, &model, status, elapsed);
    }
}

impl Drop for RequestTrace {
    fn drop(&mut self) {
        if !self.recorded.load(Ordering::Acquire) && self.authenticated.load(Ordering::Relaxed) {
            self.record_client_closed();
        }
    }
}

impl RequestTrace {
    fn record_client_closed(&self) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(state) = state else {
            return;
        };
        let labels = self.labels();
        let input = self.input_tokens_est.load(Ordering::Relaxed);
        let rec = UsageRecord {
            id: None,
            ts: crate::now_unix(),
            request_id: Some(self.request_id),
            trace_id: Some(self.trace_id().to_string()),
            provider: labels.provider.clone(),
            model: labels.model.clone(),
            connection_id: labels.connection,
            endpoint: Some(endpoint_of(self.inbound).to_string()),
            key_id: labels.key,
            cost_micros: 0,
            input_tokens: input,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: self.started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            ttft_ms: 0,
            upstream_ms: self.upstream_ms(),
            status: CLIENT_CLOSED,
            streamed: false,
            error: Some("client closed the connection before the response was sent".to_string()),
            requested_model: labels.requested_model.clone(),
            finish_reason: None,
            reasoning_effort: labels.reasoning_effort.clone(),
            reasoning_tokens: 0,
            session_id: labels.session_id.clone(),
            end_user: labels.end_user.clone(),
            tag: labels.tag.clone(),
            fallback_reason: labels.fallback_reason.clone(),
            unrouted_reason: None,
            resolved_ref: labels.resolved_ref.clone(),
            route_trail: {
                let trail = labels.route_trail.join("\n");
                (!trail.is_empty()).then_some(trail)
            },
        };
        drop(labels);
        self.mark_recorded();
        let hold = self
            .budget_hold
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if self.tracks_tpm() {
            state.record_tokens(
                rec.key_id,
                u64::from(rec.input_tokens) + u64::from(rec.output_tokens),
            );
        }
        if !state.store.try_queue_usage(&rec) {
            tracing::warn!(
                request_id = %rec.request_id.map(|id| id.to_string()).unwrap_or_default(),
                "client-closed usage row rejected: the writer queue is full"
            );
        }
        if let Some(hold) = hold {
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => {
                    runtime.spawn(async move {
                        let _held = hold;
                        let _ = tokio::task::yield_now().await;
                    });
                }
                Err(_) => drop(hold),
            }
        }
    }
}

pub(super) fn attempt_status(e: &Error) -> u16 {
    match e {
        Error::Upstream { status, .. } => *status,
        Error::AccountRefused { .. } => e.upstream_status(),
        _ => 0,
    }
}

fn classify_unrouted(err: &Error) -> &'static str {
    match err {
        Error::Unauthorized(_) => "auth",
        Error::Forbidden { code, .. } => match *code {
            "api_key_inactive" | "api_key_expired" => "auth",
            _ => "governance",
        },
        Error::Limited { code, .. } => match *code {
            "all_candidates_cooling_down" => "no_healthy_candidate",
            "budget_exhausted" | "team_budget_exhausted" | "quota_exhausted" => "budget",
            "rate_limited" => "rate_limited",
            _ => "governance",
        },
        Error::Unavailable { code, .. } => match *code {
            "all_candidates_unavailable" => "no_healthy_candidate",
            _ => "upstream",
        },
        Error::NoRoute { detail, .. } => {
            if detail.contains("no connected provider offers a model")
                || detail.contains("no connection declares this model")
                || detail.contains("no provider/model target matched")
            {
                "unknown_model"
            } else if detail.contains("owns no provider accounts")
                || detail.contains("no eligible connection for")
            {
                "group_empty"
            } else if detail.contains("none has an active connection")
                || detail.contains("no candidates")
            {
                "no_healthy_candidate"
            } else if detail.contains("excluded by request policy")
                || detail.contains("request policy excluded")
            {
                "governance"
            } else {
                "unknown_model"
            }
        }
        Error::BadRequest(_) => "bad_request",
        Error::NotFound(_) => "unknown_model",
        Error::Upstream { .. } | Error::AccountRefused { .. } => "upstream",
        Error::Translation(_) => "translation",
        Error::Timeout(_) => "timeout",
        Error::Store(_) => "store",
        Error::Transport(_) => "transport",
        Error::Json(_) | Error::Io(_) => "other",
    }
}

fn spawn_latency(state: &AppState, connection: Uuid, latency_ms: u32) {
    if !state
        .store
        .try_queue_connection_latency(connection, latency_ms)
    {
        tracing::warn!(
            connection_id = %connection,
            "latency sample rejected: the writer queue is full"
        );
    }
}

pub(super) fn record_account_refusal(
    state: &AppState,
    connection: Uuid,
    refusal: Refusal,
    detail: &str,
) {
    let store = Arc::clone(&state.store);
    let detail = detail.to_owned();
    let code = refusal.upstream_status();
    tokio::spawn(async move {
        const ATTEMPTS: u32 = 3;
        for attempt in 1..=ATTEMPTS {
            let outcome = if refusal.is_permanent() {
                store
                    .terminate_connection(connection, refusal.code(), Some(&detail), Some(code))
                    .await
            } else if matches!(refusal, Refusal::Verification) {
                store
                    .record_connection_refusal_reason(
                        connection,
                        refusal.code(),
                        Some(&detail),
                        Some(code),
                    )
                    .await
            } else {
                return;
            };
            match outcome {
                Ok(()) => return,
                Err(e) if attempt == ATTEMPTS => tracing::error!(
                    connection = %connection,
                    refusal = refusal.code(),
                    attempts = ATTEMPTS,
                    error = %e,
                    "could not record an account refusal: a permanently refused row stays \
                     active and the account will be selected again"
                ),
                Err(e) => {
                    tracing::warn!(
                        connection = %connection,
                        refusal = refusal.code(),
                        attempt,
                        error = %e,
                        "refusal write failed; retrying"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(25 * u64::from(attempt)))
                        .await;
                }
            }
        }
    });
}

fn spawn_attempt(state: &AppState, rec: AttemptRecord) {
    if !crate::settings::record_attempts() {
        return;
    }
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store.record_attempt(&rec).await {
            tracing::warn!(error = %e, "attempt record failed");
        }
    });
}

pub(super) fn endpoint_of(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::AnthropicMessages => "/v1/messages",
        Dialect::OpenAiResponses => "/v1/responses",
        Dialect::OpenAiChat => "/v1/chat/completions",
        Dialect::OpenAiEmbeddings => "/v1/embeddings",
        Dialect::GoogleCodeAssist => "/v1internal:generateContent",
        Dialect::QoderAgent => "/algo/api/v2/service/pro/sse/agent_chat_generation",
    }
}

#[derive(Clone, Default)]
pub(super) struct RequestMeta {
    pub(super) requested_model: Option<String>,
    pub(super) reasoning_effort: Option<String>,
    service_tier: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) end_user: Option<String>,
    pub(super) tag: Option<String>,
    pub(super) fallback_reason: Option<String>,
}

#[derive(Clone)]
pub(super) struct Recorded<'a> {
    pub(super) candidate: &'a Candidate,
    pub(super) model: &'a str,
    pub(super) resolved_ref: Option<String>,
    pub(super) route_trail: Option<String>,
    pub(super) endpoint: &'static str,
    pub(super) usage: Usage,
    pub(super) key: Option<Uuid>,
    pub(super) track_tpm: bool,
    pub(super) request_id: Uuid,
    pub(super) trace_id: &'a str,
    pub(super) meta: RequestMeta,
    pub(super) finish_reason: Option<&'static str>,
    pub(super) started: Instant,
    pub(super) upstream_ms: u32,
    pub(super) ttft: Option<std::time::Duration>,
    pub(super) streamed: bool,
    pub(super) status: u16,
    pub(super) error: Option<&'a str>,
    pub(super) budget_hold: Option<Arc<crate::state::BudgetHold>>,
}

pub(super) fn record_once(state: &AppState, r: Recorded<'_>) {
    let candidate = r.candidate;
    let usage = r.usage;
    let spent = u64::from(usage.input_tokens)
        + u64::from(usage.output_tokens)
        + u64::from(usage.cache_read_tokens)
        + u64::from(usage.cache_write_tokens);
    if r.track_tpm {
        state.record_tokens(r.key, spent);
    }
    if spent > 0 {
        let norm_model =
            rrouter_router::free_mode::normalize_model_key(&candidate.provider, &candidate.model);
        state.planner.free_rotation().note_model_tokens_if_tracked(
            candidate.connection,
            norm_model,
            spent,
        );
    }
    let rec = UsageRecord {
        id: None,
        ts: crate::now_unix(),
        request_id: Some(r.request_id),
        trace_id: Some(r.trace_id.to_string()),
        provider: candidate.provider.clone(),
        model: r.model.to_string(),
        connection_id: rrouter_router::free_mode::logged_connection_id(candidate.connection),
        endpoint: Some(r.endpoint.to_string()),
        key_id: r.key,
        cost_micros: 0,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        latency_ms: r.started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        ttft_ms: r
            .ttft
            .map(|d| d.as_millis().min(u32::MAX as u128) as u32)
            .unwrap_or(0),
        upstream_ms: r.upstream_ms,
        status: r.status,
        streamed: r.streamed,
        error: r.error.map(str::to_owned),
        requested_model: r.meta.requested_model,
        finish_reason: r.finish_reason.map(str::to_owned),
        reasoning_effort: r.meta.reasoning_effort,
        reasoning_tokens: usage.reasoning_tokens,
        session_id: r.meta.session_id,
        end_user: r.meta.end_user,
        tag: r.meta.tag,
        fallback_reason: r.meta.fallback_reason,
        unrouted_reason: None,
        resolved_ref: r.resolved_ref,
        route_trail: r.route_trail,
    };
    let service_tier = r.meta.service_tier;
    spawn_record(state, rec, r.budget_hold, service_tier);
}

pub(super) fn spawn_record(
    state: &AppState,
    mut rec: UsageRecord,
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
    service_tier: Option<String>,
) {
    let store = Arc::clone(&state.store);
    let planner = Arc::clone(&state.planner);
    let access_log = state.config.load().access_log;
    tokio::spawn(async move {
        let _budget_hold = budget_hold;
        let usage = rrouter_core::Usage {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cache_read_tokens: rec.cache_read_tokens,
            cache_write_tokens: rec.cache_write_tokens,
            reasoning_tokens: rec.reasoning_tokens,
        };
        rec.cost_micros = crate::models_registry::cost_micros_cached(
            &planner,
            &store,
            &rec.provider,
            &rec.model,
            usage,
            service_tier.as_deref(),
        )
        .await;
        match store.record_usage(&rec).await {
            Err(e) => tracing::warn!(error = %e, "usage record failed"),
            Ok(()) if access_log => access_line(&rec),
            Ok(()) => {}
        }
    });
}

fn access_line(rec: &UsageRecord) {
    let request_id = rec.request_id.map(|id| id.to_string()).unwrap_or_default();
    let auth_mode = if rec.connection_id.is_some() {
        "account"
    } else {
        "anonymous"
    };
    tracing::info!(
        request_id = %request_id,
        trace_id = rec.trace_id.as_deref().unwrap_or(""),
        provider = %rec.provider,
        model = %rec.model,
        auth_mode,
        fallback_reason = rec.fallback_reason.as_deref(),
        status = rec.status,
        latency_ms = rec.latency_ms,
        ttft_ms = rec.ttft_ms,
        key_id = rec.key_id.map(|k| k.to_string()),
        endpoint = rec.endpoint.as_deref().unwrap_or(""),
        "request"
    );
}

#[cfg(test)]
mod tests {
    use super::super::capture::Capture;
    use super::*;

    use axum::body::Body;
    use axum::http::HeaderValue;
    use axum::response::Response;
    use rrouter_core::Dialect;
    use rrouter_store::UsageRecord;
    use serde_json::Value;
    use std::time::Duration;
    use uuid::Uuid;

    fn sample_row(request_id: Option<Uuid>, key_id: Option<Uuid>) -> UsageRecord {
        UsageRecord {
            id: None,
            ts: 0,
            request_id,
            trace_id: Some("0123456789abcdef0123456789abcdef".into()),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id,
            cost_micros: 0,
            input_tokens: 1,
            output_tokens: 2,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 42,
            ttft_ms: 7,
            upstream_ms: 0,
            status: 200,
            streamed: true,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
            end_user: None,
            tag: None,
        }
    }

    #[test]
    fn access_line_has_the_contract_fields_and_survives_no_key() {
        let captured = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer({
                let captured = captured.clone();
                move || captured.clone()
            })
            .finish();
        let request_id = Uuid::new_v4();
        tracing::subscriber::with_default(subscriber, || {
            access_line(&sample_row(Some(request_id), None));
        });
        let text = String::from_utf8(captured.0.lock().unwrap().clone()).expect("utf8");
        let line: Value =
            serde_json::from_str(text.lines().next().expect("one line")).expect("json line");
        let fields = &line["fields"];
        assert_eq!(line["level"], "INFO");
        assert_eq!(fields["message"], "request");
        assert_eq!(fields["request_id"], request_id.to_string());
        assert_eq!(
            fields["trace_id"], "0123456789abcdef0123456789abcdef",
            "the access line joins the trace"
        );
        assert_eq!(fields["provider"], "openai");
        assert_eq!(fields["model"], "gpt-4o");
        assert_eq!(fields["status"], 200);
        assert_eq!(fields["latency_ms"], 42);
        assert_eq!(fields["ttft_ms"], 7);
        assert_eq!(fields["endpoint"], "/v1/chat/completions");
        assert!(
            fields.get("key_id").is_none(),
            "no key, no key_id: {fields}"
        );
        assert!(!text.contains("input_tokens"), "no token material: {text}");
    }

    #[test]
    fn a_missing_traceparent_starts_a_fresh_trace() {
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let id = trace.trace_id();
        assert_eq!(id.len(), 32);
        assert!(id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert!(trace.trace.parent_span_id.is_none());
        assert_eq!(trace.trace.span_id.len(), 16);
    }

    #[test]
    fn an_inbound_traceparent_is_continued_and_echoed() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "traceparent",
            HeaderValue::from_static("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
        );
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, Some(&headers));

        assert_eq!(trace.trace_id(), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(
            trace.trace.parent_span_id.as_deref(),
            Some("00f067aa0ba902b7")
        );
        assert_ne!(trace.trace.span_id, "00f067aa0ba902b7", "a new server span");
        assert!(trace.trace.sampled);

        let response = trace.respond(Duration::ZERO, Response::new(Body::empty()));
        assert_eq!(
            response
                .headers()
                .get("x-trace-id")
                .and_then(|value| value.to_str().ok()),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        assert!(response.headers().get("x-request-id").is_some());
    }

    #[test]
    fn an_invalid_traceparent_is_not_continued() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("traceparent", HeaderValue::from_static("00-nope"));
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, Some(&headers));
        assert!(trace.trace.parent_span_id.is_none());
        assert_eq!(trace.trace_id().len(), 32);
    }
}
