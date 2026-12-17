use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use rrouter_auth::{Credentials, ProviderSpec};
use rrouter_core::{
    ChatRequest, ChatResponse, Dialect, Error, Part, Refusal, Result, StreamEvent, Usage,
};
use rrouter_router::{Candidate, Plan, PlanRequest, ProviderPolicy};
use rrouter_store::{AttemptRecord, Guardrails, UsageRecord};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tracing::Instrument;
use uuid::Uuid;

use crate::config::CacheMode;
use crate::error::{error_frame, error_response, not_implemented};
use crate::guardrail::Verdict;
use crate::metrics::Stage;
use crate::overloaded_response;
use crate::state::{
    check_prompt, dialect_of, prompt_text, AppState, Caller, RateLimits, Slot, WindowUsage,
};

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn max_body_bytes() -> usize {
    MAX_BODY_BYTES
}
const MAX_UPLOAD_BODY_BYTES: usize = 64 * 1024 * 1024;
const MAX_ERROR_BODY: usize = 4096;

const SEMANTIC_SCAN_LIMIT: usize = 512;
const SMART_DECISION_TIMEOUT: Duration = Duration::from_secs(8);
const SMART_DECISION_MAX_TOKENS: u32 = 128;
const SMART_PROMPT_CHARS: usize = 4_000;
const CACHE_HEADER: &str = "x-rrouter-cache";
const CACHE_ENVELOPE_VERSION: u8 = 1;
const DEFAULT_STREAM_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

const GOOGLE_ANTIGRAVITY: &str = "google-antigravity";
const GEMINI_CLI: &str = "gemini-cli";

fn is_google_cca(provider: &str) -> bool {
    provider == GOOGLE_ANTIGRAVITY || provider == GEMINI_CLI
}

const CLAUDE_SUBSCRIPTION: &str = "claude";

fn is_claude_subscription(provider: &str) -> bool {
    provider == CLAUDE_SUBSCRIPTION
}

fn carries_rate_limit_headers(headers: &HeaderMap) -> bool {
    headers
        .keys()
        .any(|name| name.as_str().starts_with("anthropic-ratelimit-"))
}

const CAPTURE_CAP: usize = 64 * 1024;

const CAPTURE_REDACTED: &[&str] = &[
    "authorization",
    "x-api-key",
    "api-key",
    "cookie",
    "x-edge-key",
];

fn capture_text(raw: &[u8], total: usize) -> (String, bool) {
    if total <= CAPTURE_CAP {
        return match std::str::from_utf8(raw) {
            Ok(text) => (text.to_string(), false),
            Err(_) => (format!("[binary body: {total} bytes not stored]"), false),
        };
    }
    let mut end = CAPTURE_CAP.min(raw.len());
    if let Err(e) = std::str::from_utf8(&raw[..end]) {
        end = e.valid_up_to();
    }
    let mut text = String::from_utf8_lossy(&raw[..end]).into_owned();
    text.push_str(&format!(
        "\n\n[captured body truncated: kept {end} of {total} bytes]"
    ));
    (text, true)
}

fn capture_headers(headers: &HeaderMap) -> String {
    let mut map = serde_json::Map::new();
    for (name, value) in headers {
        let key = name.as_str();
        if CAPTURE_REDACTED.contains(&key) {
            continue;
        }
        let text = value.to_str().unwrap_or("[non-utf8]");
        map.insert(key.to_string(), Value::String(text.to_string()));
    }
    for key in CAPTURE_REDACTED {
        if headers.contains_key(*key) {
            map.insert((*key).to_string(), Value::String("[redacted]".into()));
        }
    }
    Value::Object(map).to_string()
}

fn request_anatomy_text(dialect: Dialect, raw: &[u8]) -> Option<String> {
    if !matches!(
        dialect,
        Dialect::OpenAiChat | Dialect::OpenAiResponses | Dialect::AnthropicMessages
    ) {
        return None;
    }
    let body: Value = serde_json::from_slice(raw).ok()?;
    serde_json::to_string(&rrouter_translate::request_anatomy(dialect, &body)).ok()
}

fn capture_request(
    state: &Arc<AppState>,
    request_id: Uuid,
    dialect: Dialect,
    headers: &HeaderMap,
    raw: &[u8],
    precomputed_anatomy: Option<&str>,
) {
    if !crate::settings::capture_bodies() {
        return;
    }
    let (body, truncated) = capture_text(raw, raw.len());
    let anatomy = match precomputed_anatomy {
        Some(anatomy) => Some(anatomy.to_string()),
        None => request_anatomy_text(dialect, raw),
    };
    let headers = capture_headers(headers);
    let bytes = raw.len() as u64;
    let ts = crate::now_unix();
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store
            .record_capture_request(
                request_id,
                ts,
                Some(&headers),
                &body,
                bytes,
                truncated,
                anatomy.as_deref(),
            )
            .await
        {
            tracing::warn!(error = %e, "request capture failed");
        }
    });
}

fn capture_response(state: &Arc<AppState>, request_id: Uuid, resp: Response) -> Response {
    if !crate::settings::capture_bodies() {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let stream = CaptureBody {
        inner: body.into_data_stream(),
        store: Arc::clone(&state.store),
        request_id,
        buffer: Vec::new(),
        total: 0,
        written: false,
    };
    Response::from_parts(parts, Body::from_stream(stream))
}

struct CaptureBody {
    inner: axum::body::BodyDataStream,
    store: Arc<rrouter_store::Store>,
    request_id: Uuid,
    buffer: Vec<u8>,
    total: usize,
    written: bool,
}

impl CaptureBody {
    fn flush(&mut self) {
        if self.written {
            return;
        }
        self.written = true;
        let (body, truncated) = capture_text(&self.buffer, self.total);
        let bytes = self.total as u64;
        let store = Arc::clone(&self.store);
        let request_id = self.request_id;
        tokio::spawn(async move {
            if let Err(e) = store
                .record_capture_response(request_id, &body, bytes, truncated)
                .await
            {
                tracing::warn!(error = %e, "response capture failed");
            }
        });
    }
}

impl Stream for CaptureBody {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.total += chunk.len();
                let room = CAPTURE_CAP.saturating_sub(this.buffer.len());
                if room > 0 {
                    this.buffer
                        .extend_from_slice(&chunk[..chunk.len().min(room)]);
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.flush();
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.flush();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for CaptureBody {
    fn drop(&mut self) {
        self.flush();
    }
}

const QODER: &str = "qoder";

fn is_qoder(provider: &str) -> bool {
    provider == QODER
}

fn cache_exempt(provider: &str) -> bool {
    is_google_cca(provider) || is_qoder(provider)
}

const QODER_PEEK_LIMIT: usize = 64 * 1024;

fn cca_project(creds: &Credentials) -> Result<String> {
    creds
        .extra
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|project| !project.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            Error::BadRequest(
                "google-antigravity connection is missing credentials.extra.project_id".into(),
            )
        })
}

struct Prepared {
    urls: Vec<String>,
    dialect: Dialect,
    headers: HeaderMap,
    project: Option<String>,
    qoder: Option<QoderPrepared>,
    http: reqwest::Client,
    egress: Option<String>,
    direct: Option<DirectLeg>,
}

struct DirectLeg {
    urls: Vec<String>,
    headers: HeaderMap,
    http: reqwest::Client,
}

struct QoderPrepared {
    signer: rrouter_auth::qoder::QoderCredentials,
    model_config: Value,
    model: String,
    session_id: String,
}

fn sent_bearer(prepared: &Prepared) -> Option<&str> {
    prepared
        .headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn google_cca_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
    client: Option<&HeaderMap>,
) -> Result<HeaderMap> {
    let mut headers = outbound_headers(spec, creds, client)?;
    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static(rrouter_translate::google_cca::user_agent()),
    );
    headers.insert(
        "x-goog-api-client",
        HeaderValue::from_static(rrouter_translate::google_cca::CLIENT_HEADER),
    );
    Ok(headers)
}

fn signed_qoder_body(
    prepared: &Prepared,
    qoder: &QoderPrepared,
    url: &str,
    wire: &Value,
) -> Result<(HeaderMap, Vec<u8>)> {
    let body = rrouter_auth::qoder::encoding::encode_body(&serde_json::to_vec(wire)?);
    let mut headers = prepared.headers.clone();
    for (name, value) in rrouter_auth::qoder::cosy::sign_headers(&body, url, &qoder.signer)? {
        let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) else {
            return Err(Error::Translation(format!(
                "qoder: header `{name}` is not a valid HTTP header"
            )));
        };
        headers.insert(name, value);
    }
    Ok((headers, body))
}

pub(crate) async fn qoder_stream(resp: reqwest::Response) -> Result<ByteStream> {
    use bytes::Buf as _;

    let mut upstream = resp.bytes_stream();
    let mut buffered = bytes::BytesMut::new();
    loop {
        if let Some((frame, consumed)) = rrouter_translate::qoder::first_line(&buffered) {
            match frame {
                rrouter_translate::qoder::Frame::Empty => {
                    buffered.advance(consumed);
                    continue;
                }
                rrouter_translate::qoder::Frame::Failed(error) => return Err(error),
                rrouter_translate::qoder::Frame::Payload(_)
                | rrouter_translate::qoder::Frame::Done => break,
            }
        }
        if buffered.len() >= QODER_PEEK_LIMIT {
            break;
        }
        match upstream.next().await {
            Some(Ok(chunk)) => buffered.extend_from_slice(&chunk),
            Some(Err(e)) => return Err(transport_error(e)),
            None => break,
        }
    }
    let rest = upstream.map(|chunk| chunk.map_err(transport_error));
    match buffered.is_empty() {
        true => Ok(Box::pin(rest)),
        false => {
            let head = buffered.freeze();
            Ok(Box::pin(
                futures_util::stream::once(async move { Ok(head) }).chain(rest),
            ))
        }
    }
}

async fn resolve_combo(
    state: &AppState,
    model: &str,
) -> Result<Option<(String, std::sync::Arc<rrouter_store::Combo>)>> {
    let config = state.planner.config(&state.store).await?;
    let direct = model.strip_prefix("combo:").unwrap_or(model);
    if let Some(combo) = config.combo(&state.store, direct).await? {
        return Ok(Some((direct.to_string(), combo)));
    }
    if model == direct {
        if let Some(target) = config.alias_target(model).map(str::to_string) {
            let name = target
                .strip_prefix("combo:")
                .map(str::to_string)
                .unwrap_or(target);
            if let Some(combo) = config.combo(&state.store, &name).await? {
                return Ok(Some((name, combo)));
            }
        }
    }
    Ok(None)
}

async fn combo_rotation(
    state: &Arc<AppState>,
    model: &str,
    canonical: &ChatRequest,
    affinity: u64,
    key: Option<Uuid>,
    trace: &RequestTrace,
) -> Result<Option<usize>> {
    let Some((name, combo)) = resolve_combo(state, model).await? else {
        return Ok(None);
    };
    match combo.strategy {
        rrouter_store::ComboStrategy::Fallback => Ok(None),
        rrouter_store::ComboStrategy::RoundRobin => Ok(match combo.models.len() {
            0 => Some(0),
            count => Some((affinity % count as u64) as usize),
        }),
        rrouter_store::ComboStrategy::Smart => {
            if let Some(index) = state.planner.lookup_combo_lease(affinity, &name) {
                if index < combo.models.len() {
                    return Ok(Some(index));
                }
            }
            let start = smart_start(state, &name, &combo, canonical, key, trace).await?;
            if let Some(index) = start {
                state.planner.record_combo_lease(affinity, &name, index);
                Ok(Some(index))
            } else {
                Ok(Some(0))
            }
        }
    }
}

async fn smart_start(
    state: &Arc<AppState>,
    name: &str,
    combo: &rrouter_store::Combo,
    canonical: &ChatRequest,
    key: Option<Uuid>,
    trace: &RequestTrace,
) -> Result<Option<usize>> {
    let Some(router) = combo
        .router_model
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    else {
        tracing::warn!(request_id = %trace.request_id, combo = %name, "smart combo has no router_model; using the first candidate");
        return Ok(None);
    };
    if router == name || resolve_combo(state, router).await?.is_some() {
        tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo router_model resolves to a combo; using the first candidate");
        return Ok(None);
    }
    let prompt = smart_prompt(canonical, &combo.models);
    let body = serde_json::json!({
        "model": router,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": SMART_DECISION_MAX_TOKENS,
        "temperature": 0.0,
        "stream": false,
    });
    let call = Box::pin(complete_for(state, Dialect::OpenAiChat, &body, key));
    let decision = tokio::time::timeout(SMART_DECISION_TIMEOUT, call).await;
    let start = match decision {
        Ok(Ok(response)) => match smart_choice(&response, &combo.models) {
            Some(index) => Some(index),
            None => {
                tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo returned no listed choice; using the first candidate");
                None
            }
        },
        Ok(Err(error)) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, error = %error, "smart combo decision failed; using the first candidate");
            None
        }
        Err(_) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo decision timed out; using the first candidate");
            None
        }
    };
    Ok(start)
}

fn smart_prompt(canonical: &ChatRequest, models: &[String]) -> String {
    let request = canonical
        .messages
        .iter()
        .rev()
        .find(|message| message.role == rrouter_core::Role::User)
        .map(|message| message.joined_text())
        .unwrap_or_default();
    let request: String = request.chars().take(SMART_PROMPT_CHARS).collect();
    let mut prompt = String::from(
        "You are a routing policy for a language-model gateway. Choose exactly one \
         candidate for the user request. Reply with JSON only, in the form \
         {\"choice\":\"<exact candidate>\"}.\n\nCandidates:\n",
    );
    for (index, model) in models.iter().enumerate() {
        prompt.push_str(&format!("{}. {model}\n", index + 1));
    }
    prompt.push_str("\nUser request:\n");
    prompt.push_str(&request);
    prompt
}

fn smart_choice(response: &ChatResponse, models: &[String]) -> Option<usize> {
    let text: String = response
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.trim();
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let value: Value = serde_json::from_str(&text[start..=end]).ok()?;
    let choice = value.get("choice")?.as_str()?.trim();
    models.iter().position(|model| model == choice)
}

pub(crate) fn provider_policy(body: &Value, headers: &HeaderMap) -> Result<Option<ProviderPolicy>> {
    ProviderPolicy::from_request(body, |name| {
        headers.get(name).and_then(|value| value.to_str().ok())
    })
}

async fn admit_model_or_explain(
    state: &crate::state::AppState,
    caller: &Caller,
    model: &str,
    trace: &RequestTrace,
) -> Result<()> {
    let _ = trace;
    state.admit_model(caller, model).await
}

async fn admit_or_explain(
    state: &crate::state::AppState,
    caller: &Caller,
    model: &str,
    trace: &RequestTrace,
) -> Result<()> {
    let hold = state.budget_hold(caller).await?;
    match state.admit(caller, model).await {
        Ok(limits) => {
            trace.set_budget_hold(hold);
            if let Some(limits) = limits {
                trace.set_rate_limits(limits);
            }
            Ok(())
        }
        Err(err) => {
            if let Some(limits) = state.refused_limits(caller) {
                trace.set_rate_limits(limits);
            }
            Err(err)
        }
    }
}

const CLIENT_CLOSED: u16 = 499;

async fn authenticate_headers(
    state: &Arc<AppState>,
    trace: &RequestTrace,
    headers: &HeaderMap,
) -> Result<Caller> {
    let caller = trace.authenticate(state, headers).await?;
    let hold = match state.budget_hold(&caller).await {
        Ok(hold) => hold,
        Err(err) => return Err(err),
    };
    match state.admit_key(&caller).await {
        Ok(limits) => {
            trace.set_budget_hold(hold);
            if let Some(limits) = limits {
                trace.set_rate_limits(limits);
            }
            Ok(caller)
        }
        Err(err) => {
            if let Some(limits) = state.refused_limits(&caller) {
                trace.set_rate_limits(limits);
            }
            Err(err)
        }
    }
}

async fn read_body(state: &Arc<AppState>, body: axum::body::Body, limit: usize) -> Result<Bytes> {
    let timeout = state.body_read_timeout();
    let read = axum::body::to_bytes(body, limit);
    let read = match timeout {
        Some(budget) => match tokio::time::timeout(budget, read).await {
            Ok(result) => result,
            Err(_) => {
                return Err(Error::Timeout(format!(
                    "request body not fully received within {}s; send it faster or check the connection",
                    budget.as_secs()
                )))
            }
        },
        None => read.await,
    };
    read.map_err(|e| Error::BadRequest(format!("request body could not be read: {e}")))
}

async fn take_slot(
    state: &Arc<AppState>,
) -> std::result::Result<Option<crate::state::SlotGuard>, Slot> {
    match state.acquire_slot().await {
        Ok(Some(guard)) => Ok(Some(guard)),
        Ok(None) | Err(_) => Err(Slot::Full),
    }
}

pub async fn proxy(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    trace.attach(&state);
    let started = Instant::now();
    let caller = if parts
        .extensions
        .get::<crate::state::InternalCall>()
        .is_some()
    {
        trace.authenticate_internal()
    } else {
        match authenticate_headers(&state, &trace, &parts.headers).await {
            Ok(caller) => caller,
            Err(err) => return trace.fail(&state, started, inbound, &err),
        }
    };
    let raw = match read_body(&state, body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail(&state, started, inbound, &err),
    };
    let permit = match take_slot(&state).await {
        Ok(permit) => permit,
        Err(_) => return trace.respond(started, overloaded_response(inbound)),
    };
    trace.set_input_estimate((raw.len() / 4).min(u32::MAX as usize) as u32);
    let supported = matches!(
        inbound,
        Dialect::OpenAiChat | Dialect::OpenAiResponses | Dialect::AnthropicMessages
    );
    let (parsed_body, anatomy, anatomy_text) = if supported && crate::settings::capture_bodies() {
        let parsed_body = serde_json::from_slice::<Value>(&raw).ok();
        let anatomy = parsed_body
            .as_ref()
            .map(|body| rrouter_translate::request_anatomy(inbound, body));
        let anatomy_text = anatomy
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok());
        (parsed_body, anatomy, anatomy_text)
    } else {
        (None, None, None)
    };
    capture_request(
        &state,
        trace.request_id,
        inbound,
        &parts.headers,
        &raw,
        anatomy_text.as_deref(),
    );
    match handle(
        &state,
        inbound,
        &parts.headers,
        InboundRequest {
            raw: raw.clone(),
            parsed: parsed_body,
            anatomy,
        },
        &trace,
        permit,
        caller,
    )
    .await
    {
        Ok(resp) => capture_response(&state, trace.request_id, trace.respond(started, resp)),
        Err(e) => trace.fail(&state, started, inbound, &e),
    }
}

pub async fn embeddings(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    trace.attach(&state);
    let started = Instant::now();
    let caller = match authenticate_headers(&state, &trace, &parts.headers).await {
        Ok(caller) => caller,
        Err(err) => return trace.fail(&state, started, Dialect::OpenAiEmbeddings, &err),
    };
    let raw = match read_body(&state, body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail(&state, started, Dialect::OpenAiEmbeddings, &err),
    };
    let _permit = match take_slot(&state).await {
        Ok(permit) => permit,
        Err(_) => return trace.respond(started, overloaded_response(Dialect::OpenAiEmbeddings)),
    };
    trace.set_input_estimate((raw.len() / 4).min(u32::MAX as usize) as u32);
    capture_request(
        &state,
        trace.request_id,
        Dialect::OpenAiEmbeddings,
        &parts.headers,
        &raw,
        None,
    );
    match embeddings_inner(&state, &parts.headers, &raw, &trace, caller).await {
        Ok(resp) => capture_response(&state, trace.request_id, trace.respond(started, resp)),
        Err(e) => trace.fail(&state, started, Dialect::OpenAiEmbeddings, &e),
    }
}

#[derive(Clone, Copy)]
enum Special {
    CountTokens,
    Compact,
}

impl Special {
    fn dialect(self) -> Dialect {
        match self {
            Self::CountTokens => Dialect::AnthropicMessages,
            Self::Compact => Dialect::OpenAiResponses,
        }
    }

    fn base(self, spec: &ProviderSpec) -> Option<&'static str> {
        match self {
            Self::CountTokens => spec.messages_url,
            Self::Compact => spec.responses_url,
        }
    }

    fn url(self, base: &str) -> String {
        let base = base.trim_end_matches('/');
        match self {
            Self::CountTokens => format!("{base}/count_tokens"),
            Self::Compact => format!("{base}/compact"),
        }
    }

    fn unsupported(self) -> &'static str {
        match self {
            Self::CountTokens => "count_tokens for this provider",
            Self::Compact => "compaction for this provider",
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::CountTokens => "/v1/messages/count_tokens",
            Self::Compact => "/v1/responses/compact",
        }
    }
}

pub async fn count_tokens(State(state): State<Arc<AppState>>, req: Request) -> Response {
    special(&state, req, Special::CountTokens).await
}

pub async fn compact(State(state): State<Arc<AppState>>, req: Request) -> Response {
    special(&state, req, Special::Compact).await
}

async fn special(state: &Arc<AppState>, req: Request, kind: Special) -> Response {
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), kind.dialect(), Some(&parts.headers));
    trace.attach(state);
    let started = Instant::now();
    let caller = match authenticate_headers(state, &trace, &parts.headers).await {
        Ok(caller) => caller,
        Err(err) => return trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &err),
    };
    let raw = match read_body(state, body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &err),
    };
    let _permit = match take_slot(state).await {
        Ok(permit) => permit,
        Err(_) => return trace.respond(started, overloaded_response(kind.dialect())),
    };
    trace.set_input_estimate((raw.len() / 4).min(u32::MAX as usize) as u32);
    capture_request(
        state,
        trace.request_id,
        kind.dialect(),
        &parts.headers,
        &raw,
        None,
    );
    match special_inner(state, &parts.headers, &raw, kind, &trace, caller).await {
        Ok(resp) => capture_response(state, trace.request_id, trace.respond(started, resp)),
        Err(e) => trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &e),
    }
}

async fn special_inner(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    kind: Special,
    trace: &RequestTrace,
    caller: Caller,
) -> Result<Response> {
    let body: Value = serde_json::from_slice(raw)?;
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing model".into()))?
        .to_string();
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    if caller.guardrails().is_some() {
        let canonical = rrouter_translate::parse_request(kind.dialect(), &body)?;
        check_prompt(&caller, &prompt_text(&canonical))?;
    }
    admit_or_explain(state, &caller, &model, trace).await?;
    let policy = provider_policy(&body, headers)?;
    let config = state.config.load();
    let canary_seed = canary_seed_for(trace, None);
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start: None,
                default_group: caller.default_group(),
            },
        )
        .await?;
    let candidates: Vec<Candidate> = plan
        .candidates
        .iter()
        .filter(|c| {
            state
                .provider_spec(&c.provider)
                .is_some_and(|spec| kind.base(spec).is_some())
        })
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Ok(not_implemented(kind.dialect(), kind.unsupported()));
    }
    let plan = Plan { candidates, ..plan };

    let started = Instant::now();
    let outcome = state
        .dispatcher
        .run(&plan, |c| {
            trace.time(state, c, |c, trace| {
                send_special(state, headers, &body, kind, c, trace)
            })
        })
        .await?;
    let value = outcome.result?;
    if let Some(usage) = reported_usage(&value) {
        record_once(
            state,
            Recorded {
                candidate: &outcome.candidate,
                model: &plan.model,
                resolved_ref: trace.resolved_ref(),
                route_trail: trace.route_trail(),
                endpoint: kind.endpoint(),
                usage,
                key: caller.key_id(),
                track_tpm: caller.tracks_tpm(),
                request_id: trace.request_id,
                trace_id: trace.trace_id(),
                meta: trace.meta(),
                finish_reason: None,
                started,
                upstream_ms: 0,
                ttft: None,
                streamed: false,
                status: 200,
                error: None,
                budget_hold: trace.take_budget_hold(),
            },
        );
    }
    Ok(json_response(StatusCode::OK, value))
}

fn reported_usage(value: &Value) -> Option<Usage> {
    let usage = value.get("usage")?;
    let count = |name: &str| {
        usage
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let input = count("input_tokens")
        .or_else(|| count("prompt_tokens"))
        .unwrap_or(0);
    let output = count("output_tokens")
        .or_else(|| count("completion_tokens"))
        .unwrap_or(0);
    let cache_read = usage
        .pointer("/input_tokens_details/cached_tokens")
        .or_else(|| usage.pointer("/prompt_tokens_details/cached_tokens"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let reasoning = usage
        .pointer("/completion_tokens_details/reasoning_tokens")
        .or_else(|| usage.pointer("/output_tokens_details/reasoning_tokens"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    Some(Usage {
        input_tokens: input.saturating_sub(cache_read),
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: 0,
        reasoning_tokens: reasoning,
    })
}

async fn send_special(
    state: &Arc<AppState>,
    client: &HeaderMap,
    body: &Value,
    kind: Special,
    candidate: Candidate,
    trace: std::sync::Arc<AttemptTrace>,
) -> Result<Value> {
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    let native = kind.base(spec).ok_or_else(|| Error::NoRoute {
        model: candidate.model.clone(),
        detail: format!("{} has no {}", candidate.provider, kind.unsupported()),
    })?;
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, candidate.connection, |creds| {
            state.http_for(creds)
        })
        .await?;
    if !custom_base_present(state, &candidate.provider, &creds) {
        return Err(Error::Unauthorized(format!(
            "provider {} needs an account base URL",
            candidate.provider
        )));
    }
    let url = match creds.base_url_override.as_deref() {
        Some(base) => rewrite_base(&kind.url(native), base),
        None => kind.url(native),
    };
    let url = rrouter_auth::with_query(&url, spec);
    let mut wire = body.clone();
    wire["model"] = Value::String(candidate.model.clone());
    if kind.dialect() == Dialect::AnthropicMessages {
        drop_unsupported_sampling(&candidate.provider, &candidate.model, &mut wire);
    }
    let resp = state
        .http_for(&creds)?
        .post(&url)
        .headers({
            let mut headers = outbound_headers(spec, &creds, Some(client))?;
            inject_trace_headers(&mut headers, &trace);
            headers
        })
        .json(&wire)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
        let bytes = read_truncated(resp, body_caps(state).1).await?;
        return Err(upstream_error(
            &candidate,
            status.as_u16(),
            &bytes,
            retry_after,
        ));
    }
    let bytes = read_capped(resp, body_caps(state).0).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Images,
    Speech,
    Transcriptions,
    Voices,
}

impl Pass {
    fn dialect(self) -> Dialect {
        Dialect::OpenAiChat
    }

    fn native(self, spec: &ProviderSpec) -> Option<&'static str> {
        match self {
            Self::Images => spec.images_url,
            Self::Speech => spec.audio_speech_url,
            Self::Transcriptions => spec.audio_transcriptions_url,
            Self::Voices => spec.audio_voices_url,
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Images => "/v1/images/generations",
            Self::Speech => "/v1/audio/speech",
            Self::Transcriptions => "/v1/audio/transcriptions",
            Self::Voices => "/v1/audio/voices",
        }
    }

    fn unsupported(self) -> &'static str {
        match self {
            Self::Images => "POST /v1/images/generations for this provider",
            Self::Speech => "POST /v1/audio/speech for this provider",
            Self::Transcriptions => "POST /v1/audio/transcriptions for this provider",
            Self::Voices => "GET /v1/audio/voices for this provider",
        }
    }
}

pub async fn images(State(state): State<Arc<AppState>>, req: Request) -> Response {
    passthrough(&state, req, Pass::Images).await
}

pub async fn speech(State(state): State<Arc<AppState>>, req: Request) -> Response {
    passthrough(&state, req, Pass::Speech).await
}

pub async fn transcriptions(State(state): State<Arc<AppState>>, req: Request) -> Response {
    passthrough(&state, req, Pass::Transcriptions).await
}

pub async fn voices(State(state): State<Arc<AppState>>, req: Request) -> Response {
    passthrough(&state, req, Pass::Voices).await
}

async fn passthrough(state: &Arc<AppState>, req: Request, kind: Pass) -> Response {
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), kind.dialect(), Some(&parts.headers));
    trace.attach(state);
    let started = Instant::now();
    let caller = match authenticate_headers(state, &trace, &parts.headers).await {
        Ok(caller) => caller,
        Err(err) => return trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &err),
    };
    let limit = match kind {
        Pass::Transcriptions => MAX_UPLOAD_BODY_BYTES,
        _ => MAX_BODY_BYTES,
    };
    let raw = match read_body(state, body, limit).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &err),
    };
    let permit = match take_slot(state).await {
        Ok(permit) => permit,
        Err(_) => return trace.respond(started, overloaded_response(kind.dialect())),
    };
    trace.set_input_estimate((raw.len() / 4).min(u32::MAX as usize) as u32);
    capture_request(
        state,
        trace.request_id,
        kind.dialect(),
        &parts.headers,
        &raw,
        None,
    );
    match passthrough_inner(state, &parts.headers, &raw, kind, &trace, caller).await {
        Ok(resp) => capture_response(
            state,
            trace.request_id,
            trace.respond(started, hold_slot(resp, permit)),
        ),
        Err(e) => trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &e),
    }
}

fn hold_slot(resp: Response, permit: Option<crate::state::SlotGuard>) -> Response {
    let Some(permit) = permit else {
        return resp;
    };
    let (parts, body) = resp.into_parts();
    let held = Held {
        inner: body.into_data_stream(),
        _permit: permit,
    };
    Response::from_parts(parts, Body::from_stream(held))
}

struct Held {
    inner: axum::body::BodyDataStream,
    _permit: crate::state::SlotGuard,
}

impl Stream for Held {
    type Item = std::result::Result<Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

async fn passthrough_inner(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    kind: Pass,
    trace: &RequestTrace,
    caller: Caller,
) -> Result<Response> {
    match kind {
        Pass::Voices => voices_inner(state, headers, trace, &caller).await,
        Pass::Transcriptions => transcriptions_inner(state, headers, raw, trace, &caller).await,
        Pass::Images | Pass::Speech => {
            let body: Value = serde_json::from_slice(raw)?;
            let Some(plan) = json_plan(state, headers, &body, kind, trace, &caller).await? else {
                return Ok(not_implemented(kind.dialect(), kind.unsupported()));
            };
            let started = Instant::now();
            if kind == Pass::Speech {
                let outcome = state
                    .dispatcher
                    .run(&plan, |c| {
                        trace.time(state, c, |c, trace| {
                            send_speech(state, headers, &body, c, trace)
                        })
                    })
                    .await?;
                let audio = outcome.result?;
                record_passthrough(
                    state,
                    &outcome.candidate,
                    &plan.model,
                    kind,
                    Usage::default(),
                    caller.key_id(),
                    trace,
                    started,
                );
                return Ok(audio_response(audio));
            }
            let outcome = state
                .dispatcher
                .run(&plan, |c| {
                    trace.time(state, c, |c, trace| {
                        send_json(state, headers, &body, kind, c, trace)
                    })
                })
                .await?;
            let (status, value) = outcome.result?;
            record_passthrough(
                state,
                &outcome.candidate,
                &plan.model,
                kind,
                reported_usage(&value).unwrap_or_default(),
                caller.key_id(),
                trace,
                started,
            );
            Ok(json_response(status, value))
        }
    }
}

fn header_switch(headers: &axum::http::HeaderMap, name: &str, default: fn() -> bool) -> bool {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|value| !matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
        .unwrap_or_else(default)
}

fn rtk_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(headers, "x-rrouter-rtk", crate::settings::rtk)
}

fn context_mode_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(
        headers,
        "x-rrouter-context-mode",
        crate::settings::context_mode,
    )
}

fn record_compression(
    state: &Arc<AppState>,
    request_id: Uuid,
    key_id: Option<Uuid>,
    rtk: Option<&rrouter_rtk::Stats>,
    caveman: bool,
) {
    let (rtk_before, rtk_after) = rtk
        .filter(|s| s.hits > 0)
        .map_or((0, 0), |s| (s.before as u64, s.after as u64));
    let (context_before, context_after) = rtk.filter(|s| s.context_hits > 0).map_or((0, 0), |s| {
        (s.context_before as u64, s.context_after as u64)
    });
    let event = rrouter_store::CompressionEvent {
        ts: crate::now_unix(),
        request_id: Some(request_id),
        key_id,
        rtk_before,
        rtk_after,
        caveman,
        context_before,
        context_after,
    };
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store.record_compression(&event).await {
            tracing::warn!(error = %e, "compression event not recorded");
        }
    });
}

fn record_rtk(stats: &rrouter_rtk::Stats) {
    crate::metrics::rtk(stats);
    if stats.hits > 0 {
        tracing::info!(
            saved = stats.saved(),
            before = stats.before,
            percent = stats.percent(),
            dedup_hits = stats.dedup_hits,
            filters = ?stats.filters,
            "token saver compressed tool output"
        );
    }
    if stats.context_hits > 0 {
        let saved = stats.context_before.saturating_sub(stats.context_after);
        let percent = if stats.context_before == 0 {
            0.0
        } else {
            saved as f64 * 100.0 / stats.context_before as f64
        };
        tracing::info!(
            saved,
            before = stats.context_before,
            percent,
            hits = stats.context_hits,
            "context mode cut tool output"
        );
    }
}

fn caveman_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(headers, "x-rrouter-caveman", crate::settings::caveman)
}

async fn json_plan(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    body: &Value,
    kind: Pass,
    trace: &RequestTrace,
    caller: &Caller,
) -> Result<Option<Plan>> {
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing model".into()))?
        .to_string();
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    admit_or_explain(state, caller, &model, trace).await?;
    let policy = provider_policy(body, headers)?;
    let config = state.config.load();
    let canary_seed = canary_seed_for(trace, None);
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start: None,
                default_group: caller.default_group(),
            },
        )
        .await?;
    trace.label_plan(&plan);
    Ok(supported(state, plan, kind))
}

fn supported(state: &AppState, plan: Plan, kind: Pass) -> Option<Plan> {
    let candidates: Vec<Candidate> = plan
        .candidates
        .iter()
        .filter(|c| {
            state
                .provider_spec(&c.provider)
                .is_some_and(|spec| kind.native(spec).is_some())
        })
        .cloned()
        .collect();
    if candidates.is_empty() {
        return None;
    }
    Some(Plan { candidates, ..plan })
}

struct Audio {
    content_type: Option<HeaderValue>,
    bytes: ByteStream,
}

fn audio_response(audio: Audio) -> Response {
    let mut resp = Response::new(Body::from_stream(audio.bytes));
    if let Some(ct) = audio.content_type {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    resp
}

async fn prepare_pass(
    state: &Arc<AppState>,
    client: &HeaderMap,
    kind: Pass,
    candidate: &Candidate,
    trace: &AttemptTrace,
) -> Result<(String, axum::http::HeaderMap, reqwest::Client)> {
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    let native = kind.native(spec).ok_or_else(|| Error::NoRoute {
        model: candidate.model.clone(),
        detail: format!("{} has no {}", candidate.provider, kind.unsupported()),
    })?;
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, candidate.connection, |creds| {
            state.http_for(creds)
        })
        .await?;
    if !custom_base_present(state, &candidate.provider, &creds) {
        return Err(Error::Unauthorized(format!(
            "provider {} needs an account base URL",
            candidate.provider
        )));
    }
    let http = state.http_for(&creds)?;
    let url = match creds.base_url_override.as_deref() {
        Some(base) => rewrite_base(native, base),
        None => native.to_string(),
    };
    let mut headers = outbound_headers(spec, &creds, Some(client))?;
    inject_trace_headers(&mut headers, trace);
    Ok((rrouter_auth::with_query(&url, spec), headers, http))
}

async fn send_json(
    state: &Arc<AppState>,
    client: &HeaderMap,
    body: &Value,
    kind: Pass,
    candidate: Candidate,
    trace: std::sync::Arc<AttemptTrace>,
) -> Result<(StatusCode, Value)> {
    let (url, headers, http) = prepare_pass(state, client, kind, &candidate, &trace).await?;
    let mut wire = body.clone();
    wire["model"] = Value::String(candidate.model.clone());
    let resp = http
        .post(&url)
        .headers(headers)
        .json(&wire)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    read_json(&candidate, resp, body_caps(state)).await
}

async fn send_speech(
    state: &Arc<AppState>,
    client: &HeaderMap,
    body: &Value,
    candidate: Candidate,
    trace: std::sync::Arc<AttemptTrace>,
) -> Result<Audio> {
    let (url, headers, http) =
        prepare_pass(state, client, Pass::Speech, &candidate, &trace).await?;
    let mut wire = body.clone();
    wire["model"] = Value::String(candidate.model.clone());
    let resp = http
        .post(&url)
        .headers(headers)
        .json(&wire)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
        let bytes = read_truncated(resp, body_caps(state).1).await?;
        return Err(upstream_error(
            &candidate,
            status.as_u16(),
            &bytes,
            retry_after,
        ));
    }
    let content_type = resp.headers().get(header::CONTENT_TYPE).cloned();
    Ok(Audio {
        content_type,
        bytes: Box::pin(resp.bytes_stream().map(|c| c.map_err(transport_error))),
    })
}

async fn send_multipart(
    state: &Arc<AppState>,
    client: &HeaderMap,
    raw: &[u8],
    content_type: &HeaderValue,
    candidate: Candidate,
    trace: std::sync::Arc<AttemptTrace>,
) -> Result<(StatusCode, Value)> {
    let (url, mut headers, http) =
        prepare_pass(state, client, Pass::Transcriptions, &candidate, &trace).await?;
    headers.insert(header::CONTENT_TYPE, content_type.clone());
    let resp = http
        .post(&url)
        .headers(headers)
        .body(raw.to_vec())
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    read_json(&candidate, resp, body_caps(state)).await
}

async fn send_voices(
    state: &Arc<AppState>,
    client: &HeaderMap,
    candidate: Candidate,
    trace: std::sync::Arc<AttemptTrace>,
) -> Result<(StatusCode, Value)> {
    let (url, headers, http) =
        prepare_pass(state, client, Pass::Voices, &candidate, &trace).await?;
    let resp = http
        .get(&url)
        .headers(headers)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    read_json(&candidate, resp, body_caps(state)).await
}

async fn read_json(
    candidate: &Candidate,
    resp: reqwest::Response,
    caps: (usize, usize),
) -> Result<(StatusCode, Value)> {
    let status = resp.status();
    if !status.is_success() {
        let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
        let bytes = read_truncated(resp, caps.1).await?;
        return Err(upstream_error(
            candidate,
            status.as_u16(),
            &bytes,
            retry_after,
        ));
    }
    let bytes = read_capped(resp, caps.0).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn transcriptions_inner(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    trace: &RequestTrace,
    caller: &Caller,
) -> Result<Response> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .ok_or_else(|| Error::BadRequest("missing content-type".into()))?;
    let is_multipart = content_type
        .to_str()
        .map(|v| v.to_ascii_lowercase().starts_with("multipart/form-data"))
        .unwrap_or(false);
    if !is_multipart {
        return Err(Error::BadRequest(
            "expected multipart/form-data with a boundary".into(),
        ));
    }
    let plan = match multipart_field(raw, "model") {
        Some(requested) => {
            let model = state.mapped_model(caller.key_id(), &requested).await?;
            trace.set_model(&model);
            trace.set_requested_model(&requested);
            admit_or_explain(state, caller, &model, trace).await?;
            let policy = provider_policy(&Value::Null, headers)?;
            let config = state.config.load();
            let canary_seed = canary_seed_for(trace, None);
            state
                .planner
                .plan(
                    state.catalog.as_ref(),
                    state.store.as_ref(),
                    PlanRequest {
                        model: &model,
                        stream: false,
                        affinity: None,
                        strategy: config.strategy,
                        policy: policy.as_ref(),
                        allowed_models: caller.allowed_models(),
                        team_id: caller.team_id(),
                        canary: config.canary.as_ref(),
                        canary_seed,
                        combo_start: None,
                        default_group: caller.default_group(),
                    },
                )
                .await?
        }
        None => {
            let Some(candidate) =
                hint_candidate(state, Pass::Transcriptions, caller.team_id()).await?
            else {
                return Err(Error::BadRequest(
                    "missing model and no connected provider serves /v1/audio/transcriptions"
                        .into(),
                ));
            };
            admit_or_explain(state, caller, "", trace).await?;
            Plan {
                model: candidate.model.clone(),
                candidates: vec![candidate],
                stream: false,
                route: Vec::new(),
            }
        }
    };
    let Some(plan) = supported(state, plan, Pass::Transcriptions) else {
        return Ok(not_implemented(
            Pass::Transcriptions.dialect(),
            Pass::Transcriptions.unsupported(),
        ));
    };

    let started = Instant::now();
    let outcome = state
        .dispatcher
        .run(&plan, |c| {
            trace.time(state, c, |c, trace| {
                send_multipart(state, headers, raw, content_type, c, trace)
            })
        })
        .await?;
    let (status, value) = outcome.result?;
    record_passthrough(
        state,
        &outcome.candidate,
        &plan.model,
        Pass::Transcriptions,
        reported_usage(&value).unwrap_or_default(),
        caller.key_id(),
        trace,
        started,
    );
    Ok(json_response(status, value))
}

async fn voices_inner(
    state: &Arc<AppState>,
    client: &HeaderMap,
    trace: &RequestTrace,
    caller: &Caller,
) -> Result<Response> {
    let Some(candidate) = hint_candidate(state, Pass::Voices, caller.team_id()).await? else {
        return Ok(not_implemented(
            Pass::Voices.dialect(),
            Pass::Voices.unsupported(),
        ));
    };
    admit_or_explain(state, caller, "", trace).await?;
    let plan = Plan {
        model: candidate.model.clone(),
        candidates: vec![candidate],
        stream: false,
        route: Vec::new(),
    };
    let started = Instant::now();
    let outcome = state
        .dispatcher
        .run(&plan, |c| {
            trace.time(state, c, |c, trace| send_voices(state, client, c, trace))
        })
        .await?;
    let (status, value) = outcome.result?;
    record_passthrough(
        state,
        &outcome.candidate,
        &plan.model,
        Pass::Voices,
        reported_usage(&value).unwrap_or_default(),
        caller.key_id(),
        trace,
        started,
    );
    Ok(json_response(status, value))
}

async fn hint_candidate(
    state: &Arc<AppState>,
    kind: Pass,
    team_id: Option<Uuid>,
) -> Result<Option<Candidate>> {
    let connections = state
        .planner
        .config(&state.store)
        .await?
        .connections(&state.store, team_id)
        .await?;
    Ok(connections.iter().filter(|c| c.is_active).find_map(|c| {
        let spec = state.provider_spec(&c.provider)?;
        kind.native(spec)?;
        Some(Candidate {
            provider: c.provider.clone(),
            model: String::new(),
            connection: c.id,
            priority: c.priority,
            dialect: spec.default_dialect,
        })
    }))
}

fn multipart_field(raw: &[u8], name: &str) -> Option<String> {
    let needle = format!("name=\"{name}\"");
    let needle = needle.as_bytes();
    let mut at = 0usize;
    while let Some(rel) = find_bytes(&raw[at..], needle) {
        let pos = at + rel;
        let value_start = pos + needle.len();
        at = value_start;
        if pos > 0 && (raw[pos - 1].is_ascii_alphanumeric() || raw[pos - 1] == b'-') {
            continue;
        }
        let header_end = value_start + find_bytes(&raw[value_start..], b"\r\n\r\n")? + 4;
        let value_end = header_end + find_bytes(&raw[header_end..], b"\r\n--")?;
        let value = String::from_utf8_lossy(&raw[header_end..value_end])
            .trim()
            .to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[allow(clippy::too_many_arguments)]
fn record_passthrough(
    state: &AppState,
    candidate: &Candidate,
    model: &str,
    kind: Pass,
    usage: Usage,
    key: Option<Uuid>,
    trace: &RequestTrace,
    started: Instant,
) {
    record_once(
        state,
        Recorded {
            candidate,
            model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: kind.endpoint(),
            usage,
            key,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: None,
            started,
            upstream_ms: trace.upstream_ms(),
            ttft: None,
            streamed: false,
            status: 200,
            error: None,
            budget_hold: trace.take_budget_hold(),
        },
    );
}

fn free_fallback_reason(err: &Error) -> Option<&'static str> {
    match err {
        Error::Limited { code, .. } => match *code {
            "budget_exhausted" | "team_budget_exhausted" | "quota_exhausted" => Some("quota"),
            "all_candidates_cooling_down" => Some("rate_limit"),
            _ => None,
        },
        Error::Upstream { status: 429, .. } => Some("rate_limit"),
        Error::Upstream { status: 402, .. } => Some("payment_required"),
        _ => None,
    }
}

fn attach_fallback_headers(resp: &mut Response, reason: &str, candidate: &Candidate) {
    let headers = resp.headers_mut();
    headers.insert("x-rrouter-fallback", HeaderValue::from_static("free"));
    if let Ok(val) = HeaderValue::from_str(reason) {
        headers.insert("x-rrouter-fallback-reason", val);
    }
    let model = format!("{}/{}", candidate.provider, candidate.model);
    if let Ok(val) = HeaderValue::from_str(&model) {
        headers.insert("x-rrouter-fallback-model", val);
    }
}

fn restore_paid_labels(trace: &RequestTrace, paid: &(String, Option<Uuid>)) {
    let mut labels = trace.labels();
    labels.provider.clone_from(&paid.0);
    labels.connection = paid.1;
}

#[allow(clippy::too_many_arguments)]
async fn try_free_fallback(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &HeaderMap,
    caller: &Caller,
    body: &Value,
    canonical: &ChatRequest,
    affinity: u64,
    original_model: &str,
    policy: Option<&ProviderPolicy>,
    trace: &RequestTrace,
    started: Instant,
    permit: Option<crate::state::SlotGuard>,
    redact_pii: bool,
    paid_err: Error,
) -> Result<Response> {
    if rrouter_router::free_mode::is_free_ref(original_model)
        || policy.is_some_and(|p| p.allow_fallbacks == Some(false))
    {
        return Err(paid_err);
    }
    if let Some(allowed) = caller.allowed_models() {
        if !rrouter_router::model_allowed(allowed, "free") {
            return Err(paid_err);
        }
    }
    let Some(reason) = free_fallback_reason(&paid_err) else {
        return Err(paid_err);
    };
    if !crate::free_mode::fallback_enabled(state.store.as_ref()).await {
        return Err(paid_err);
    }

    let paid_labels = {
        let labels = trace.labels();
        (labels.provider.clone(), labels.connection)
    };

    let config = state.config.load();
    let routing = state.config.routing();
    state.sync_lease_config(&routing);
    let capacity = crate::provider_usage::cached_hints();
    let policy_owned = policy.cloned();
    let Ok(plan) = state
        .planner
        .plan_with_capacity(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: "free",
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy_owned.as_ref(),
                allowed_models: None,
                team_id: caller.team_id(),
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await
    else {
        return Err(paid_err);
    };
    if plan.candidates.is_empty() {
        return Err(paid_err);
    }

    tracing::info!(
        request_id = %trace.request_id,
        requested_model = %original_model,
        fallback_reason = reason,
        candidates = plan.candidates.len(),
        "falling back to free model pool"
    );
    trace.set_fallback_reason(Some(reason));
    trace.label_plan(&plan);
    let _ = trace.take_budget_hold();

    let client_stream = plan.stream || canonical.stream;
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));
    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        affinity,
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };
    let key_id = caller.key_id();

    if !client_stream {
        let outcome: Result<(Candidate, rrouter_core::ChatResponse)> = if upstream_stream {
            match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
                .await
            {
                Ok((candidate, mut bytes, verdict)) => {
                    let open = StreamRoute {
                        upstream: attempt.route_dialect(&candidate),
                        client_model: candidate.model.clone(),
                    };
                    reassemble(&open, &mut bytes, &verdict)
                        .await
                        .map(|assembled| (candidate, assembled))
                }
                Err(e) => Err(e),
            }
        } else {
            match state.dispatcher.run(&plan, |c| attempt.send_once(c)).await {
                Ok(out) => out.result.map(|resp| (out.candidate, resp)),
                Err(e) => Err(e),
            }
        };
        let (candidate, mut resp) = match outcome {
            Ok(pair) => pair,
            Err(_) => {
                trace.set_fallback_reason(None);
                restore_paid_labels(trace, &paid_labels);
                return Err(paid_err);
            }
        };
        state.planner.record_lease(
            affinity,
            &plan.model,
            caller.team_id(),
            candidate.connection,
        );
        let served_model = format!("{}/{}", candidate.provider, candidate.model);
        let recorded = Recorded {
            candidate: &candidate,
            model: &served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: Some(resp.finish_reason.openai()),
            started,
            upstream_ms: trace.upstream_ms(),
            ttft: None,
            streamed: false,
            status: 200,
            error: None,
            budget_hold: None,
        };
        if let Some(guardrails) = caller.output_guardrails() {
            guard_output(state, guardrails, &response_text(&resp), &recorded)?;
        }
        if redact_pii {
            let report = crate::redaction::redact_chat_response(&mut resp);
            if report.redacted {
                crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
            }
        }
        record_once(state, recorded);
        let out = rrouter_translate::build_response(inbound, &resp)?;
        let mut http_resp = json_text_response(out.to_string());
        attach_fallback_headers(&mut http_resp, reason, &candidate);
        return Ok(http_resp);
    }

    let (candidate, bytes, verdict) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await
    {
        Ok(triple) => triple,
        Err(_) => {
            trace.set_fallback_reason(None);
            restore_paid_labels(trace, &paid_labels);
            return Err(paid_err);
        }
    };
    state.planner.record_lease(
        affinity,
        &plan.model,
        caller.team_id(),
        candidate.connection,
    );
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let served_model = format!("{}/{}", candidate.provider, candidate.model);
    let mut http_resp = stream_response(
        inbound,
        PendingRecord {
            recorded: trace.recorded_flag(),
            state: Arc::clone(state),
            candidate: candidate.clone(),
            model: served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            started,
            upstream_ms: trace.upstream_ms(),
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id().to_string(),
            meta: trace.meta(),
            _permit: permit,
            budget_hold: None,
            cache_write: None,
        },
        open,
        bytes,
        verdict,
        caller.output_guardrails().cloned(),
        redact_pii,
        None,
    );
    attach_fallback_headers(&mut http_resp, reason, &candidate);
    trace.mark_recorded();
    Ok(http_resp)
}

struct InboundRequest {
    raw: Bytes,
    parsed: Option<Value>,
    anatomy: Option<Value>,
}

async fn handle(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &axum::http::HeaderMap,
    request_body: InboundRequest,
    trace: &RequestTrace,
    permit: Option<crate::state::SlotGuard>,
    caller: Caller,
) -> Result<Response> {
    let started = Instant::now();
    let config = state.config.load();

    let InboundRequest {
        raw,
        parsed,
        anatomy,
    } = request_body;
    let mut body: Value = match parsed {
        Some(body) => body,
        None => serde_json::from_slice(&raw)?,
    };
    let mut canonical = rrouter_translate::parse_request(inbound, &body)?;
    let model = state
        .mapped_model(caller.key_id(), &canonical.model)
        .await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(&body);
    check_prompt(&caller, &prompt_text(&canonical))?;
    let external_guardrail = crate::settings::external_guardrail();
    if let Some(cfg) = external_guardrail
        .as_ref()
        .filter(|cfg| cfg.mode.runs_pre())
    {
        let call = crate::guardrail::Call {
            model: &model,
            key_id: caller.key_id(),
            team_id: caller.team_id(),
            request_id: trace.request_id,
        };
        match crate::guardrail::pre(&state.http, cfg, call, &body).await {
            Verdict::Allow => {}
            Verdict::Redact { payload } => {
                replace_messages(&mut body, payload);
                canonical = rrouter_translate::parse_request(inbound, &body)?;
                check_prompt(&caller, &prompt_text(&canonical))?;
            }
            Verdict::Block { reason } => {
                return Ok(guardrail_blocked_response(inbound, &reason));
            }
            Verdict::Unavailable { detail } => {
                return Ok(guardrail_unavailable_response(inbound, &detail));
            }
        }
    }
    let post_guard = external_guardrail
        .as_ref()
        .filter(|cfg| cfg.mode.runs_post())
        .cloned();
    let redact_pii = caller.guardrails().is_some_and(|policy| policy.redact_pii);
    if redact_pii {
        let report = crate::redaction::redact_json_body(&mut body);
        if report.redacted {
            crate::metrics::pii_redacted(crate::metrics::RedactStage::Input, &report);
            tracing::debug!(stage = "input", %report, "pii redacted");
            canonical = rrouter_translate::parse_request(inbound, &body)?;
        }
    }
    let mut policy = provider_policy(&body, headers)?;
    let routing = state.config.routing();
    let mut model = model;
    apply_rules(
        &routing.rules,
        &mut model,
        &mut policy,
        caller.key_id(),
        caller.team_id(),
        Some(headers),
        &body,
    )?;
    divert_on_budget(state, &routing, caller.key_id(), &mut model).await?;
    trace.set_model(&model);
    let key_id = caller.key_id();
    if let Err(err) = admit_model_or_explain(state, &caller, &model, trace).await {
        let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
            .unwrap_or_else(|| affinity_of(&canonical));
        return try_free_fallback(
            state,
            inbound,
            headers,
            &caller,
            &body,
            &canonical,
            affinity,
            &model,
            policy.as_ref(),
            trace,
            started,
            permit,
            redact_pii,
            err,
        )
        .await;
    }
    let key_id = caller.key_id();
    if crate::settings::context_analytics() {
        if let Some(anatomy) = anatomy.as_ref() {
            let (snapshot, groups) = crate::context_analytics::build_records(
                trace.request_id,
                crate::now_unix(),
                key_id,
                headers,
                &model,
                &canonical,
                anatomy,
            );
            crate::context_analytics::spawn_record(state, snapshot, groups);
        } else if matches!(
            inbound,
            Dialect::OpenAiChat | Dialect::OpenAiResponses | Dialect::AnthropicMessages
        ) {
            crate::context_analytics::spawn_raw_record(
                state,
                raw.clone(),
                crate::context_analytics::RawRecord {
                    request_id: trace.request_id,
                    ts: crate::now_unix(),
                    key_id,
                    model: model.clone(),
                    dialect: inbound,
                    client: crate::context_analytics::client_label(Some(headers)).to_string(),
                    explicit_session: session_id_of(Some(headers)),
                },
            );
        }
    }
    let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
        .unwrap_or_else(|| affinity_of(&canonical));
    let mut rtk_stats: Option<rrouter_rtk::Stats> = None;
    let rtk_on = rtk_enabled(headers);
    let context_on = context_mode_enabled(headers);
    let current_policy = rrouter_rtk::Policy {
        rtk: rtk_on,
        context: context_on.then(crate::settings::context_mode_level),
    };
    let (prefix_segments, tail_policy) =
        state
            .rtk_watermarks
            .resolve_and_update(affinity, &body, current_policy);
    let rtk_active =
        tail_policy.is_active() || prefix_segments.iter().any(|seg| seg.policy.is_active());
    if rtk_active {
        if let Some(stats) = rrouter_rtk::compress_source_with_policy(
            &mut body,
            inbound,
            &prefix_segments,
            tail_policy,
        ) {
            record_rtk(&stats);
            canonical = rrouter_translate::parse_request(inbound, &body)?;
            rtk_stats = Some(stats);
        }
    }
    let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
        .unwrap_or_else(|| affinity_of(&canonical));
    let mut caveman_injected = false;
    if caveman_enabled(headers) {
        let level = crate::settings::caveman_level();
        if rrouter_caveman::inject(&mut body, inbound, level) {
            crate::metrics::caveman();
            tracing::info!(level = level.as_str(), "caveman instruction injected");
            canonical = rrouter_translate::parse_request(inbound, &body)?;
            caveman_injected = true;
        }
    }
    if rtk_stats.is_some() || caveman_injected {
        record_compression(
            state,
            trace.request_id,
            key_id,
            rtk_stats.as_ref(),
            caveman_injected,
        );
    }
    state.sync_lease_config(&routing);
    let canary_seed = canary_seed_for(trace, Some(affinity));
    let combo_start = combo_rotation(state, &model, &canonical, affinity, key_id, trace).await?;
    let capacity = crate::provider_usage::cached_hints();
    let fit_models = rrouter_router::request_models(&body)?;
    let fit = rrouter_router::ContextFit {
        prompt_tokens: rrouter_router::estimate_prompt_tokens(&body),
        max_tokens: rrouter_router::requested_max_tokens(&body),
        models: &fit_models,
    };
    let plan = match state
        .planner
        .plan_fitted(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start,
                default_group: caller.default_group(),
            },
            fit,
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await
    {
        Ok(plan) => plan,
        Err(err) => {
            return try_free_fallback(
                state,
                inbound,
                headers,
                &caller,
                &body,
                &canonical,
                affinity,
                &model,
                policy.as_ref(),
                trace,
                started,
                permit,
                redact_pii,
                err,
            )
            .await;
        }
    };
    trace.label_plan(&plan);
    let client_stream = plan.stream || canonical.stream;
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));

    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        affinity,
        raw: &body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };

    let bypassed = cache_bypassed(headers);
    let primary_cacheable = !bypassed
        && plan
            .candidates
            .first()
            .is_some_and(|candidate| !cache_exempt(&candidate.provider));
    let scope_key = cache_scope(&caller);
    let cache_key = if primary_cacheable
        && (config.cache != CacheMode::Off || config.semantic_cache != CacheMode::Off)
    {
        match attempt.cache_key(&plan.candidates[0], &scope_key) {
            Ok(key) => Some(key),
            Err(e) => {
                tracing::warn!(error = %e, "response cache: canonical request unavailable");
                None
            }
        }
    } else {
        None
    };
    let constraint_hash = if primary_cacheable && config.semantic_cache != CacheMode::Off {
        Some(crate::semantic::constraint_hash(&attempt.canonical))
    } else {
        None
    };
    let cache = if config.cache != CacheMode::Off {
        cache_key.clone()
    } else {
        None
    };

    if let Some(key) = &cache {
        let hit = match config.cache {
            CacheMode::Sqlite => state.store.cache_get(&key.hash, crate::now_unix()).await,
            CacheMode::Redis => match state.redis() {
                Some(redis) => redis.cache_get(&key.hash).await,
                None => Ok(None),
            },
            CacheMode::Off => Ok(None),
        };
        match hit {
            Ok(Some(body)) => {
                if let Some(cached) = decode_cached_response(&body) {
                    return serve_cache_hit(
                        state,
                        &caller,
                        &plan.candidates[0],
                        &plan.model,
                        inbound,
                        client_stream,
                        key_id,
                        trace,
                        started,
                        cached,
                        "hit",
                        redact_pii,
                    )
                    .await;
                }
                tracing::debug!("response cache: ignoring legacy or undecodable entry");
                crate::metrics::cache_miss();
            }
            Ok(None) => crate::metrics::cache_miss(),
            Err(e) => {
                if config.cache == CacheMode::Redis
                    && state.redis().is_some_and(|r| {
                        r.failure_policy() == crate::config::RedisFailurePolicy::FailClosed
                    })
                {
                    return Err(e);
                }
                tracing::warn!(error = %e, "response cache read failed");
                crate::metrics::cache_miss();
            }
        }
    }

    let mut semantic_lookup = SemanticLookup::Skipped;
    if let (Some(key), Some(embedding_model), Some(constraint_hash)) = (
        &cache_key,
        config.semantic_embedding_model.as_deref(),
        constraint_hash.as_deref(),
    ) {
        if config.semantic_cache != CacheMode::Off {
            let scope = rrouter_store::SemanticCacheScope {
                embedding_model,
                provider: &key.provider,
                model: &key.model,
                scope_key: &scope_key,
                constraint_hash,
            };
            let now = crate::now_unix();
            let has_live = match config.semantic_cache {
                CacheMode::Sqlite => state.store.semantic_cache_has_live(&scope, now).await,
                CacheMode::Redis => match state.redis() {
                    Some(redis) => redis.semantic_cache_has_live(&scope).await,
                    None => Ok(false),
                },
                CacheMode::Off => Ok(false),
            };
            match has_live {
                Ok(false) => {}
                Err(e) => {
                    if config.semantic_cache == CacheMode::Redis
                        && state.redis().is_some_and(|r| {
                            r.failure_policy() == crate::config::RedisFailurePolicy::FailClosed
                        })
                    {
                        return Err(e);
                    }
                    tracing::warn!(error = %e, "semantic cache live check failed");
                    semantic_lookup = SemanticLookup::Failed;
                }
                Ok(true) => {
                    let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
                    match embed_text_with_timeout(
                        state,
                        caller.team_id(),
                        embedding_model,
                        &prompt,
                        config.semantic_embedding_timeout_ms,
                    )
                    .await
                    {
                        Ok(vector) => {
                            match config.semantic_cache {
                                CacheMode::Sqlite => {
                                    match state
                                        .store
                                        .semantic_cache_scan(&scope, now, SEMANTIC_SCAN_LIMIT)
                                        .await
                                    {
                                        Ok(candidates) => {
                                            let mut best: Option<(f32, i64)> = None;
                                            for candidate in candidates {
                                                let score = crate::semantic::cosine_le_bytes(
                                                    &vector,
                                                    &candidate.embedding,
                                                );
                                                if score >= config.semantic_cache_threshold as f32
                                                    && best.is_none_or(|(seen, _)| score > seen)
                                                {
                                                    best = Some((score, candidate.id));
                                                }
                                            }
                                            if let Some((_score, id)) = best {
                                                match state
                                                    .store
                                                    .semantic_cache_claim_hit(id, now)
                                                    .await
                                                {
                                                    Ok(Some(hit))
                                                        if hit.body_format
                                                            == rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL =>
                                                    {
                                                        match serde_json::from_str::<ChatResponse>(
                                                            &hit.body,
                                                        ) {
                                                            Ok(canonical_resp) => {
                                                                return serve_cache_hit(
                                                                    state,
                                                                    &caller,
                                                                    &plan.candidates[0],
                                                                    &plan.model,
                                                                    inbound,
                                                                    client_stream,
                                                                    key_id,
                                                                    trace,
                                                                    started,
                                                                    canonical_resp,
                                                                    "semantic-hit",
                                                                    redact_pii,
                                                                )
                                                                .await;
                                                            }
                                                            Err(e) => {
                                                                tracing::warn!(
                                                                    error = %e,
                                                                    "semantic cache entry failed canonical decode; serving upstream"
                                                                );
                                                            }
                                                        }
                                                    }
                                                    Ok(Some(_)) | Ok(None) => {}
                                                    Err(e) => {
                                                        tracing::warn!(
                                                            error = %e,
                                                            "semantic cache claim hit failed"
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            tracing::warn!(error = %e, "semantic cache read failed");
                                        }
                                    }
                                }
                                CacheMode::Redis => {
                                    if let Some(redis) = state.redis() {
                                        match redis
                                            .semantic_cache_scan(&scope, now, SEMANTIC_SCAN_LIMIT)
                                            .await
                                        {
                                            Ok(candidates) => {
                                                let mut best: Option<(f32, String)> = None;
                                                for (_hash, stored, body) in candidates {
                                                    let score =
                                                        crate::semantic::cosine(&vector, &stored);
                                                    if score
                                                        >= config.semantic_cache_threshold as f32
                                                        && best
                                                            .as_ref()
                                                            .is_none_or(|(seen, _)| score > *seen)
                                                    {
                                                        best = Some((score, body));
                                                    }
                                                }
                                                if let Some((_score, body)) = best {
                                                    match serde_json::from_str::<ChatResponse>(
                                                        &body,
                                                    ) {
                                                        Ok(canonical_resp) => {
                                                            return serve_cache_hit(
                                                                state,
                                                                &caller,
                                                                &plan.candidates[0],
                                                                &plan.model,
                                                                inbound,
                                                                client_stream,
                                                                key_id,
                                                                trace,
                                                                started,
                                                                canonical_resp,
                                                                "semantic-hit",
                                                                redact_pii,
                                                            )
                                                            .await;
                                                        }
                                                        Err(e) => {
                                                            tracing::warn!(
                                                                error = %e,
                                                                "redis semantic cache entry failed canonical decode; serving upstream"
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                if redis.failure_policy()
                                                    == crate::config::RedisFailurePolicy::FailClosed
                                                {
                                                    return Err(e);
                                                }
                                                tracing::warn!(
                                                    error = %e,
                                                    "redis semantic cache read failed"
                                                );
                                            }
                                        }
                                    }
                                }
                                CacheMode::Off => {}
                            }
                            semantic_lookup = SemanticLookup::Embedded {
                                vector,
                                prompt_hash: crate::semantic::prompt_hash(&prompt),
                            };
                        }
                        Err(e) => {
                            tracing::warn!(
                                status = e.status(),
                                error = %e,
                                "semantic cache embedding failed; serving without it"
                            );
                            semantic_lookup = SemanticLookup::Failed;
                        }
                    }
                }
            }
        }
    }

    if !client_stream {
        let (served, canonical_resp, out) = if upstream_stream {
            let (candidate, mut bytes, verdict) = match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
                .await
            {
                Ok(triple) => triple,
                Err(err) => {
                    return try_free_fallback(
                        state,
                        inbound,
                        headers,
                        &caller,
                        &body,
                        &canonical,
                        affinity,
                        &model,
                        policy.as_ref(),
                        trace,
                        started,
                        permit,
                        redact_pii,
                        err,
                    )
                    .await;
                }
            };
            let open = StreamRoute {
                upstream: attempt.route_dialect(&candidate),
                client_model: candidate.model.clone(),
            };
            let mut assembled = reassemble(&open, &mut bytes, &verdict).await?;
            state.planner.record_lease(
                affinity,
                &plan.model,
                caller.team_id(),
                candidate.connection,
            );
            let recorded = Recorded {
                candidate: &candidate,
                model: &plan.model,
                resolved_ref: trace.resolved_ref(),
                route_trail: trace.route_trail(),
                endpoint: endpoint_of(inbound),
                usage: assembled.usage,
                key: key_id,
                track_tpm: trace.tracks_tpm(),
                request_id: trace.request_id,
                trace_id: trace.trace_id(),
                meta: trace.meta(),
                finish_reason: Some(assembled.finish_reason.openai()),
                started,
                upstream_ms: trace.upstream_ms(),
                ttft: None,
                streamed: false,
                status: 200,
                error: None,
                budget_hold: trace.take_budget_hold(),
            };
            if let Some(policy) = caller.output_guardrails() {
                guard_output(state, policy, &response_text(&assembled), &recorded)?;
            }
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut assembled);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            if let Some(cfg) = post_guard.as_deref() {
                let call = crate::guardrail::Call {
                    model: &plan.model,
                    key_id,
                    team_id: caller.team_id(),
                    request_id: trace.request_id,
                };
                if let Some(stop) =
                    external_post_check(&state.http, cfg, &mut assembled, call).await
                {
                    record_once(
                        state,
                        Recorded {
                            status: stop.status(),
                            error: Some(stop.note()),
                            ..recorded.clone()
                        },
                    );
                    trace.mark_recorded();
                    return Ok(stop.response(inbound));
                }
            }
            record_once(state, recorded);
            trace.mark_recorded();
            let built = rrouter_translate::build_response(inbound, &assembled)?;
            (candidate, assembled, built)
        } else {
            let (candidate, mut resp, stop) = match complete_planned(
                &plan,
                &attempt,
                started,
                key_id,
                caller.output_guardrails(),
                post_guard.as_deref(),
                caller.team_id(),
            )
            .await
            {
                Ok(pair) => pair,
                Err(err) => {
                    return try_free_fallback(
                        state,
                        inbound,
                        headers,
                        &caller,
                        &body,
                        &canonical,
                        affinity,
                        &model,
                        policy.as_ref(),
                        trace,
                        started,
                        permit,
                        redact_pii,
                        err,
                    )
                    .await;
                }
            };
            if let Some(stop) = stop {
                return Ok(stop.response(inbound));
            }
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut resp);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            let built = rrouter_translate::build_response(inbound, &resp)?;
            (candidate, resp, built)
        };

        let text = out.to_string();
        if !bypassed && !cache_exempt(&served.provider) {
            if let Some(cache_write) = build_pending_cache_write(
                &config,
                &attempt,
                &served,
                attempt.route_dialect(&served),
                cache.as_ref(),
                cache_key.as_ref(),
                constraint_hash.as_deref(),
                &scope_key,
                caller.team_id(),
                semantic_lookup,
            ) {
                spawn_cache_write(Arc::clone(state), cache_write, canonical_resp);
            }
        }
        let mut resp = json_text_response(text);
        if cache.is_some() {
            insert_cache_header(&mut resp, "miss");
        }
        return Ok(resp);
    }

    let (candidate, bytes, verdict) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await
    {
        Ok(triple) => triple,
        Err(err) => {
            return try_free_fallback(
                state,
                inbound,
                headers,
                &caller,
                &body,
                &canonical,
                affinity,
                &model,
                policy.as_ref(),
                trace,
                started,
                permit,
                redact_pii,
                err,
            )
            .await;
        }
    };
    state.planner.record_lease(
        affinity,
        &plan.model,
        caller.team_id(),
        candidate.connection,
    );
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let cache_write = if !bypassed && !cache_exempt(&candidate.provider) {
        build_pending_cache_write(
            &config,
            &attempt,
            &candidate,
            open.upstream,
            cache.as_ref(),
            cache_key.as_ref(),
            constraint_hash.as_deref(),
            &scope_key,
            caller.team_id(),
            semantic_lookup,
        )
    } else {
        None
    };
    let cache_capture_limit = cache_write.as_ref().map(|_| {
        config
            .max_response_bytes
            .min(DEFAULT_STREAM_CACHE_MAX_BYTES)
    });
    let mut resp = stream_response(
        inbound,
        PendingRecord {
            recorded: trace.recorded_flag(),
            state: Arc::clone(state),
            candidate,
            model: plan.model.clone(),
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            started,
            upstream_ms: trace.upstream_ms(),
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id().to_string(),
            meta: trace.meta(),
            _permit: permit,
            budget_hold: trace.take_budget_hold(),
            cache_write,
        },
        open,
        bytes,
        verdict,
        caller.output_guardrails().cloned(),
        redact_pii,
        cache_capture_limit,
    );
    if cache.is_some() {
        insert_cache_header(&mut resp, "miss");
    }
    Ok(resp)
}

pub async fn complete(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
) -> Result<rrouter_core::ChatResponse> {
    complete_for(state, inbound, body, None).await
}

pub async fn complete_for(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
) -> Result<rrouter_core::ChatResponse> {
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, None);
    let policy = ProviderPolicy::from_body(body)?;
    let team_id = match key {
        Some(id) => {
            if let Some(api_key) = state.store.get_api_key(id).await? {
                trace.set_track_tpm(api_key.tpm > 0);
                api_key.team_id
            } else {
                None
            }
        }
        None => None,
    };
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    let affinity = affinity_of(&canonical);
    let combo_start = combo_rotation(state, &model, &canonical, affinity, key, &trace).await?;
    complete_traced(
        state,
        inbound,
        body,
        key,
        None,
        None,
        None,
        policy.as_ref(),
        None,
        team_id,
        combo_start,
        affinity,
        &trace,
        false,
    )
    .await
    .map(|(_, resp, _)| resp)
}

#[allow(clippy::too_many_arguments)]
async fn complete_traced(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
    guardrails: Option<&Guardrails>,
    post_guard: Option<&crate::guardrail::Config>,
    client: Option<&HeaderMap>,
    policy: Option<&ProviderPolicy>,
    allowed_models: Option<&[String]>,
    team_id: Option<Uuid>,
    combo_start: Option<usize>,
    affinity: u64,
    trace: &RequestTrace,
    redact_pii: bool,
) -> Result<(Candidate, rrouter_core::ChatResponse, Option<PostStop>)> {
    trace.set_key(key);
    let started = Instant::now();
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(body);
    let config = state.config.load();
    let routing = state.config.routing();
    state.sync_lease_config(&routing);
    let mut model = model;
    let mut policy_owned = policy.cloned();
    apply_rules(
        &routing.rules,
        &mut model,
        &mut policy_owned,
        key,
        team_id,
        client,
        body,
    )?;
    divert_on_budget(state, &routing, key, &mut model).await?;
    trace.set_model(&model);
    let canary_seed = canary_seed_for(trace, Some(affinity));
    let capacity = crate::provider_usage::cached_hints();
    let fit_models = rrouter_router::request_models(body)?;
    let fit = rrouter_router::ContextFit {
        prompt_tokens: rrouter_router::estimate_prompt_tokens(body),
        max_tokens: rrouter_router::requested_max_tokens(body),
        models: &fit_models,
    };
    let plan = state
        .planner
        .plan_fitted(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy_owned.as_ref(),
                allowed_models,
                team_id,
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start,
                default_group: None,
            },
            fit,
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await?;
    trace.label_plan(&plan);
    let upstream_stream =
        plan.stream || canonical.stream || plan.candidates.iter().any(|c| stream_only(state, c));
    let attempt = Attempt {
        state,
        inbound,
        canonical,
        affinity,
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: client,
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };

    complete_planned(
        &plan, &attempt, started, key, guardrails, post_guard, team_id,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn complete_planned(
    plan: &Plan,
    attempt: &Attempt<'_>,
    started: Instant,
    key: Option<Uuid>,
    guardrails: Option<&Guardrails>,
    post_guard: Option<&crate::guardrail::Config>,
    team_id: Option<Uuid>,
) -> Result<(Candidate, rrouter_core::ChatResponse, Option<PostStop>)> {
    let state = attempt.state;
    let inbound = attempt.inbound;
    let affinity = attempt.affinity;
    let trace = attempt.trace;
    let upstream_stream = attempt.upstream_stream;

    if !upstream_stream {
        let outcome = state.dispatcher.run(plan, |c| attempt.send_once(c)).await?;
        let candidate = outcome.candidate.clone();
        let mut resp = outcome.result?;
        state
            .planner
            .record_lease(affinity, &plan.model, team_id, candidate.connection);
        let recorded = Recorded {
            candidate: &candidate,
            model: &plan.model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: Some(resp.finish_reason.openai()),
            started,
            upstream_ms: trace.upstream_ms(),
            ttft: None,
            streamed: false,
            status: 200,
            error: None,
            budget_hold: trace.take_budget_hold(),
        };
        if let Some(policy) = guardrails {
            guard_output(state, policy, &response_text(&resp), &recorded)?;
        }
        if let Some(cfg) = post_guard {
            let call = crate::guardrail::Call {
                model: &plan.model,
                key_id: key,
                team_id,
                request_id: trace.request_id,
            };
            if let Some(stop) = external_post_check(&state.http, cfg, &mut resp, call).await {
                record_once(
                    state,
                    Recorded {
                        status: stop.status(),
                        error: Some(stop.note()),
                        ..recorded.clone()
                    },
                );
                trace.mark_recorded();
                return Ok((candidate, resp, Some(stop)));
            }
        }
        record_once(state, recorded);
        trace.mark_recorded();
        return Ok((candidate, resp, None));
    }

    let (candidate, mut bytes, verdict) = state
        .dispatcher
        .run_streaming(plan, |c| attempt.open_stream(c))
        .await?;
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let mut assembled = reassemble(&open, &mut bytes, &verdict).await?;
    state
        .planner
        .record_lease(affinity, &plan.model, team_id, candidate.connection);
    let recorded = Recorded {
        candidate: &candidate,
        model: &plan.model,
        resolved_ref: trace.resolved_ref(),
        route_trail: trace.route_trail(),
        endpoint: endpoint_of(inbound),
        usage: assembled.usage,
        key,
        track_tpm: trace.tracks_tpm(),
        request_id: trace.request_id,
        trace_id: trace.trace_id(),
        meta: trace.meta(),
        finish_reason: Some(assembled.finish_reason.openai()),
        started,
        upstream_ms: trace.upstream_ms(),
        ttft: None,
        streamed: false,
        status: 200,
        error: None,
        budget_hold: trace.take_budget_hold(),
    };
    if let Some(policy) = guardrails {
        guard_output(state, policy, &response_text(&assembled), &recorded)?;
    }
    if let Some(cfg) = post_guard {
        let call = crate::guardrail::Call {
            model: &plan.model,
            key_id: key,
            team_id,
            request_id: trace.request_id,
        };
        if let Some(stop) = external_post_check(&state.http, cfg, &mut assembled, call).await {
            record_once(
                state,
                Recorded {
                    status: stop.status(),
                    error: Some(stop.note()),
                    ..recorded.clone()
                },
            );
            trace.mark_recorded();
            return Ok((candidate, assembled, Some(stop)));
        }
    }
    record_once(state, recorded);
    trace.mark_recorded();
    Ok((candidate, assembled, None))
}

fn carried_block(upstream: Dialect, item: &Value) -> Option<Value> {
    match upstream {
        Dialect::AnthropicMessages => match item.get("op").and_then(Value::as_str) {
            Some("start") => item.get("block").cloned(),
            _ => None,
        },
        Dialect::OpenAiResponses => {
            if item.get("type").and_then(Value::as_str) == Some("anthropic_block") {
                None
            } else {
                Some(item.clone())
            }
        }
        _ => None,
    }
}

struct StreamAccumulator {
    upstream: Dialect,
    id: String,
    model: String,
    text: String,
    reasoning: String,
    signature: Option<String>,
    tools: Vec<(u32, String, String, String)>,
    opaque: Vec<Value>,
    usage: Usage,
    finish: rrouter_core::FinishReason,
    max_bytes: Option<usize>,
    captured_bytes: usize,
    overflowed: bool,
}

impl StreamAccumulator {
    fn new(upstream: Dialect, model: String, max_bytes: Option<usize>) -> Self {
        Self {
            upstream,
            id: String::new(),
            model,
            text: String::new(),
            reasoning: String::new(),
            signature: None,
            tools: Vec::new(),
            opaque: Vec::new(),
            usage: Usage::default(),
            finish: rrouter_core::FinishReason::Stop,
            max_bytes,
            captured_bytes: 0,
            overflowed: false,
        }
    }

    fn add_bytes(&mut self, len: usize) -> bool {
        if self.overflowed {
            return false;
        }
        if let Some(limit) = self.max_bytes {
            let next = self.captured_bytes.saturating_add(len);
            if next > limit {
                self.overflowed = true;
                self.text.clear();
                self.text.shrink_to_fit();
                self.reasoning.clear();
                self.reasoning.shrink_to_fit();
                self.signature = None;
                self.tools.clear();
                self.tools.shrink_to_fit();
                self.opaque.clear();
                self.opaque.shrink_to_fit();
                return false;
            }
            self.captured_bytes = next;
        }
        true
    }

    fn push(&mut self, ev: &StreamEvent) {
        if self.overflowed {
            return;
        }
        match ev {
            StreamEvent::Start { id, model } => {
                if !id.is_empty() {
                    self.id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
            }
            StreamEvent::TextDelta(t) => {
                if self.add_bytes(t.len()) {
                    self.text.push_str(t);
                }
            }
            StreamEvent::ReasoningDelta(t) => {
                if self.add_bytes(t.len()) {
                    self.reasoning.push_str(t);
                }
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                if self.add_bytes(id.len().saturating_add(name.len())) {
                    self.tools
                        .push((*index, id.clone(), name.clone(), String::new()));
                }
            }
            StreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                if self.add_bytes(partial_json.len()) {
                    if let Some(slot) = self.tools.iter_mut().find(|t| t.0 == *index) {
                        slot.3.push_str(partial_json);
                    }
                }
            }
            StreamEvent::OpaqueItem(item) => {
                if item.get("op").and_then(Value::as_str) == Some("signature") {
                    if let Some(sig) = item.get("signature").and_then(Value::as_str) {
                        if self.add_bytes(sig.len()) {
                            self.signature.get_or_insert_with(String::new).push_str(sig);
                        }
                    }
                } else if let Some(block) = carried_block(self.upstream, item) {
                    let size = if self.max_bytes.is_some() {
                        serde_json::to_string(&block).map(|s| s.len()).unwrap_or(0)
                    } else {
                        0
                    };
                    if self.add_bytes(size) {
                        self.opaque.push(block);
                    }
                }
            }
            StreamEvent::Done { reason, usage } => {
                self.finish = *reason;
                if let Some(u) = usage {
                    self.usage = *u;
                }
            }
        }
    }

    fn into_response(self) -> Result<ChatResponse> {
        let mut parts: Vec<Part> = Vec::with_capacity(self.tools.len() + self.opaque.len() + 2);
        if !self.reasoning.is_empty() || self.signature.is_some() {
            parts.push(Part::Reasoning {
                text: self.reasoning,
                signature: self.signature,
            });
        }
        if !self.text.is_empty() {
            parts.push(Part::Text(self.text));
        }
        for block in self.opaque {
            parts.push(Part::Opaque(block));
        }
        for (_, tid, name, args) in self.tools {
            let input = if args.trim().is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(&args).map_err(|e| {
                    Error::Translation(format!(
                        "tool call {name:?} ({tid}) returned invalid JSON arguments: {e}"
                    ))
                })?
            };
            parts.push(Part::ToolUse {
                id: tid,
                name,
                input,
            });
        }
        Ok(ChatResponse {
            id: self.id,
            model: self.model,
            parts,
            finish_reason: self.finish,
            usage: self.usage,
        })
    }

    fn into_cached_response(self) -> Result<Option<ChatResponse>> {
        if self.overflowed {
            return Ok(None);
        }
        self.into_response().map(Some)
    }
}

async fn reassemble(
    open: &StreamRoute,
    bytes: &mut ByteStream,
    verdict: &rrouter_router::StreamVerdict,
) -> Result<rrouter_core::ChatResponse> {
    let outcome = reassemble_stream(open, bytes).await;
    settle_verdict(verdict, &outcome);
    outcome
}

async fn reassemble_stream(
    open: &StreamRoute,
    bytes: &mut ByteStream,
) -> Result<rrouter_core::ChatResponse> {
    use futures_util::StreamExt as _;

    let mut decoder = rrouter_translate::StreamDecoder::new(open.upstream, &open.client_model);
    let mut accumulator = StreamAccumulator::new(open.upstream, open.client_model.clone(), None);
    let stream = bytes;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let events = decoder.push(&chunk)?;
        for ev in &events {
            accumulator.push(ev);
        }
    }
    let events = decoder.finish()?;
    for ev in &events {
        accumulator.push(ev);
    }

    accumulator.into_response()
}

#[allow(clippy::too_many_arguments)]
fn apply_rules(
    rules: &rrouter_router::RuleSet,
    model: &mut String,
    policy: &mut Option<ProviderPolicy>,
    key: Option<Uuid>,
    team: Option<Uuid>,
    headers: Option<&HeaderMap>,
    body: &Value,
) -> Result<()> {
    if rules.is_empty() {
        return Ok(());
    }
    let owned: Vec<(String, String)> = headers
        .map(|headers| {
            rules
                .header_names()
                .iter()
                .filter_map(|name| {
                    headers
                        .get(name.as_str())
                        .and_then(|value| value.to_str().ok())
                        .map(|value| (name.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let ctx = rrouter_router::RuleContext {
        model,
        key_id: key,
        team_id: team,
        headers: &refs,
        prompt_tokens: rrouter_router::estimate_prompt_tokens(body),
    };
    let Some((rule, decision)) = rules.evaluate(&ctx) else {
        return Ok(());
    };
    tracing::info!(rule = %rule.id, model = %ctx.model, "routing rule matched");
    match decision {
        rrouter_router::RuleDecision::Route(target) => *model = target,
        rrouter_router::RuleDecision::Reject(message) => {
            return Err(Error::Forbidden {
                code: "routing_rule",
                message,
            })
        }
        rrouter_router::RuleDecision::Providers(order) => {
            *policy = Some(ProviderPolicy {
                order,
                ..policy.clone().unwrap_or_default()
            });
        }
    }
    Ok(())
}

async fn divert_on_budget(
    state: &Arc<AppState>,
    routing: &crate::config::RoutingSettings,
    key: Option<Uuid>,
    model: &mut String,
) -> Result<()> {
    let Some(target) = routing.budget_diversion_model.as_deref() else {
        return Ok(());
    };
    if routing.budget_diversion_percent == 0 {
        return Ok(());
    }
    let Some(used) = state.budget_pressure(key).await? else {
        return Ok(());
    };
    if used >= routing.budget_diversion_percent {
        tracing::info!(model = %model, diversion = %target, used_percent = used, "budget threshold reached; diverting");
        *model = target.to_string();
    }
    Ok(())
}

fn session_affinity(headers: &HeaderMap, header: Option<&str>, key: Option<Uuid>) -> Option<u64> {
    let name = header?;
    let value = headers.get(name)?.to_str().ok()?;
    if value.is_empty() {
        return None;
    }
    let mut material = Vec::with_capacity(value.len() + 17);
    if let Some(key) = key {
        material.extend_from_slice(key.as_bytes());
    }
    material.push(0);
    material.extend_from_slice(value.as_bytes());
    Some(rrouter_router::canary_seed(&material))
}

fn affinity_of(req: &ChatRequest) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    req.model.hash(&mut hasher);
    let cache_key = req
        .extra
        .as_ref()
        .and_then(|(_, extra)| extra.get("prompt_cache_key"))
        .and_then(Value::as_str)
        .filter(|key| !key.trim().is_empty());
    if let Some(key) = cache_key {
        key.hash(&mut hasher);
    } else {
        req.system.hash(&mut hasher);
        if let Some(first) = req.messages.first() {
            first.joined_text().hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn drop_unsupported_sampling(provider: &str, model: &str, body: &mut Value) {
    let thinking = body
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "disabled");
    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .is_some_and(|effort| effort != "none")
        || body
            .get("output_config")
            .and_then(Value::as_object)
            .and_then(|config| config.get("effort"))
            .is_some();
    let claude_thinking = matches!(provider, "anthropic" | "claude") && (thinking || effort);
    let claude_sampling = rrouter_translate::anthropic::claude_sampling_removed(model);
    if provider != "codex" && !claude_thinking && !claude_sampling {
        return;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.remove("temperature");
        obj.remove("top_p");
        if claude_thinking || claude_sampling {
            obj.remove("top_k");
        }
    }
}

fn same_dialect_body(
    dialect: Dialect,
    raw: &Value,
    model: &str,
    stream: bool,
    strip_provider: bool,
) -> Value {
    let mut out = raw.clone();
    rrouter_translate::normalize_off_effort(&mut out);
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    if strip_provider {
        obj.remove("provider");
    }
    obj.insert("model".into(), Value::String(model.to_string()));
    match dialect {
        Dialect::OpenAiResponses => {
            obj.insert("store".into(), Value::Bool(false));
            if let Some(Value::String(text)) = obj.get("input").cloned() {
                obj.insert(
                    "input".into(),
                    serde_json::json!([{
                        "role": "user",
                        "content": [{"type": "input_text", "text": text}],
                    }]),
                );
            }
        }
        Dialect::OpenAiChat => {
            if stream {
                let mut opts = obj
                    .get("stream_options")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                opts.insert("include_usage".into(), Value::Bool(true));
                obj.insert("stream_options".into(), Value::Object(opts));
            }
        }
        Dialect::AnthropicMessages | Dialect::OpenAiEmbeddings => {}
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => {}
    }
    obj.insert("stream".into(), Value::Bool(stream));
    out
}

fn egress_target(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    for suffix in ["/chat/completions", "/completions"] {
        if let Some(base) = url.strip_suffix(suffix) {
            return (!base.is_empty()).then(|| base.to_string());
        }
    }
    None
}

pub fn endpoint_for(
    spec: &ProviderSpec,
    override_url: Option<&str>,
    inbound: Dialect,
) -> (String, Dialect) {
    endpoint(spec, override_url, inbound)
}

fn native_url(spec: &ProviderSpec, inbound: Dialect) -> Option<&'static str> {
    match inbound {
        Dialect::AnthropicMessages => spec.messages_url,
        Dialect::OpenAiResponses => spec.responses_url,
        Dialect::OpenAiChat if spec.default_dialect == Dialect::OpenAiChat => Some(spec.base_url),
        Dialect::OpenAiChat => None,
        Dialect::OpenAiEmbeddings => None,
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => None,
    }
}

fn endpoint(
    spec: &ProviderSpec,
    override_url: Option<&str>,
    inbound: Dialect,
) -> (String, Dialect) {
    let (native, dialect) = match native_url(spec, inbound) {
        Some(url) => (url, inbound),
        None => (spec.base_url, spec.default_dialect),
    };
    let url = match override_url {
        Some(base) => rewrite_base(native, base),
        None => native.to_string(),
    };
    (rrouter_auth::with_query(&url, spec), dialect)
}

fn rewrite_base(native: &str, override_base: &str) -> String {
    let (Ok(native_url), Ok(over)) = (
        reqwest::Url::parse(native),
        reqwest::Url::parse(override_base),
    ) else {
        return override_base.to_string();
    };
    let mut out = over;
    out.set_path(native_url.path());
    out.to_string()
}

fn outbound_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
    client: Option<&axum::http::HeaderMap>,
) -> Result<axum::http::HeaderMap> {
    let mut pairs = rrouter_auth::build_headers(spec, creds)?;
    if let Some(client) = client {
        rrouter_auth::merge_client_headers(spec, &mut pairs, client);
    }
    let mut headers = axum::http::HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.append(name, value);
        }
    }
    headers
        .entry(header::CONTENT_TYPE)
        .or_insert(HeaderValue::from_static("application/json"));
    Ok(headers)
}

fn merge_anthropic_beta(headers: &mut axum::http::HeaderMap, token: &str) {
    let mut merged: Vec<String> = Vec::new();
    for value in headers.get_all("anthropic-beta").iter() {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(',') {
            let part = part.trim();
            if !part.is_empty() && !merged.iter().any(|t| t.eq_ignore_ascii_case(part)) {
                merged.push(part.to_string());
            }
        }
    }
    if !merged.iter().any(|t| t.eq_ignore_ascii_case(token)) {
        merged.push(token.to_string());
    }
    if let Ok(value) = HeaderValue::from_str(&merged.join(",")) {
        headers.insert("anthropic-beta", value);
    }
}

pub(crate) fn opencode_session(client: Option<&HeaderMap>, affinity: u64) -> String {
    if let Some(value) = client
        .and_then(|headers| headers.get("x-opencode-session"))
        .and_then(|value| value.to_str().ok())
    {
        let value = value.trim();
        if !value.is_empty() && value.len() <= 256 {
            return value.to_string();
        }
    }
    let mut digest = Sha256::new();
    digest.update(b"opencode-go\0rrouter\0");
    digest.update(affinity.to_le_bytes());
    let digest = digest.finalize();
    let mut out = String::with_capacity(36);
    out.push_str("ses_");
    use std::fmt::Write;
    for byte in &digest[..16] {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn session_id_of(headers: Option<&HeaderMap>) -> Option<String> {
    const NAMES: [&str; 4] = [
        "x-opencode-session",
        "x-session-id",
        "x-claude-code-session-id",
        "session-id",
    ];
    let headers = headers?;
    for name in NAMES {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            let value = value.trim();
            if !value.is_empty() && value.len() <= 256 {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn apply_published_effort(
    dialect: Dialect,
    body: &mut Value,
    reasoning: &rrouter_core::Reasoning,
    efforts: &crate::models_registry::PublishedEfforts,
) {
    let slot = match dialect {
        Dialect::OpenAiChat => body.get_mut("reasoning_effort"),
        Dialect::OpenAiResponses => body.pointer_mut("/reasoning/effort"),
        _ => None,
    };
    let Some(slot) = slot else { return };
    if let Some(mapped) =
        rrouter_translate::published_effort(reasoning, &efforts.supported, efforts.mandatory)
    {
        *slot = Value::String(mapped);
    }
}

fn reasoning_effort_of(body: &Value) -> Option<String> {
    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/reasoning/effort").and_then(Value::as_str))
        .or_else(|| {
            body.pointer("/output_config/effort")
                .and_then(Value::as_str)
        })?;
    let effort = effort.trim();
    (!effort.is_empty()).then(|| effort.to_string())
}

fn request_headers(spec: &ProviderSpec, creds: &Credentials) -> Result<axum::http::HeaderMap> {
    outbound_headers(spec, creds, None)
}

fn body_caps(state: &AppState) -> (usize, usize) {
    let config = state.config.load();
    (config.max_response_bytes, config.max_error_body_bytes)
}

fn stream_timeouts(state: &AppState) -> (Duration, Duration) {
    let config = state.config.load();
    (
        Duration::from_secs(config.stream_first_byte_timeout_secs),
        Duration::from_secs(config.stream_idle_timeout_secs),
    )
}

fn first_frame_commits(
    decoder: &mut rrouter_translate::StreamDecoder,
    chunk: &[u8],
) -> Result<bool> {
    let events = decoder.push(chunk)?;
    if decoder.custom_call_started() {
        return Ok(true);
    }
    Ok(events.iter().any(|event| match event {
        StreamEvent::TextDelta(text) | StreamEvent::ReasoningDelta(text) => !text.is_empty(),
        StreamEvent::ToolCallStart { .. }
        | StreamEvent::ToolCallArgsDelta { .. }
        | StreamEvent::OpaqueItem(_)
        | StreamEvent::Done { .. } => true,
        StreamEvent::Start { .. } => false,
    }))
}

fn breaker_status(err: &Error) -> u16 {
    match err.refusal() {
        Some(refusal) => refusal.upstream_status(),
        None => err.status(),
    }
}

fn settle_verdict(
    verdict: &rrouter_router::StreamVerdict,
    result: &Result<rrouter_core::ChatResponse>,
) {
    match result {
        Ok(_) => verdict.ok(),
        Err(err) => verdict.fail(
            breaker_status(err),
            crate::error::retry_after_secs(err).map(Duration::from_secs),
        ),
    }
}

fn oversize(cap: usize) -> Error {
    Error::Transport(format!("upstream response exceeds {cap} bytes"))
}

async fn read_capped(resp: reqwest::Response, cap: usize) -> Result<Bytes> {
    if resp.content_length().is_some_and(|len| len > cap as u64) {
        return Err(oversize(cap));
    }
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(transport_error)?;
        if buf.len() + chunk.len() > cap {
            return Err(oversize(cap));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

async fn read_truncated(resp: reqwest::Response, cap: usize) -> Result<Bytes> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(transport_error)?;
        let room = cap.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if buf.len() >= cap {
            break;
        }
    }
    Ok(Bytes::from(buf))
}

fn transport_error(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(e.to_string())
    } else {
        Error::Transport(e.to_string())
    }
}

fn upstream_error(
    candidate: &Candidate,
    status: u16,
    bytes: &Bytes,
    retry_after: Option<u64>,
) -> Error {
    let text = String::from_utf8_lossy(bytes);
    let body = if text.len() > MAX_ERROR_BODY {
        let mut cut = MAX_ERROR_BODY;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text[..cut].to_string()
    } else {
        text.into_owned()
    };
    let mut payload: Option<Value> = serde_json::from_slice(bytes).ok();
    let retry_after = retry_after.or_else(|| {
        matches!(status, 429 | 503 | 413)
            .then(|| crate::free_mode::retry_hint_from_body(&body))
            .flatten()
    });
    if let Some(secs) = retry_after {
        match payload.as_mut() {
            Some(Value::Object(obj)) => {
                obj.entry("retry_after".to_string())
                    .or_insert_with(|| serde_json::json!(secs));
            }
            _ => {
                payload = Some(serde_json::json!({ "retry_after": secs }));
            }
        }
    }
    Error::Upstream {
        provider: candidate.provider.clone(),
        status,
        body,
        payload,
    }
}

fn answered(
    candidate: &Candidate,
    status: u16,
    bytes: &Bytes,
    rate_limited: bool,
    retry_after: Option<u64>,
) -> Error {
    if is_google_cca(&candidate.provider) {
        if let Some(refusal) = rrouter_translate::google_cca::refusal(Some(status), bytes) {
            let detail = rrouter_translate::google_cca::refusal_detail(bytes);
            return Error::account_refused(&candidate.provider, refusal, &detail);
        }
    }
    if is_claude_subscription(&candidate.provider) {
        if let Some(refusal) =
            rrouter_translate::anthropic::refusal(Some(status), bytes, rate_limited)
        {
            let detail = rrouter_translate::anthropic::refusal_detail(bytes);
            return Error::account_refused(&candidate.provider, refusal, &detail);
        }
    }
    upstream_error(candidate, status, bytes, retry_after)
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn custom_base_present(
    state: &AppState,
    provider: &str,
    creds: &rrouter_auth::Credentials,
) -> bool {
    !state.provider_is_custom(provider) || creds.base_url_override.is_some()
}

fn stream_only(state: &AppState, candidate: &Candidate) -> bool {
    state
        .provider_spec(&candidate.provider)
        .is_some_and(|spec| spec.stream_only)
}

async fn is_public_free_candidate(store: &rrouter_store::Store, candidate: &Candidate) -> bool {
    if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
        return true;
    }
    match crate::free_mode::vendored_free_rule(&candidate.provider) {
        Some("id-suffix:free") => {
            candidate.model.to_ascii_lowercase().ends_with(":free")
                || candidate.model.eq_ignore_ascii_case("openrouter/free")
        }
        _ if candidate.provider == "opencode" => {
            crate::free_mode::is_public_catalog_free_model(
                store,
                &candidate.provider,
                &candidate.model,
            )
            .await
        }
        _ => false,
    }
}

enum SemanticLookup {
    Skipped,
    Embedded {
        vector: Vec<f32>,
        prompt_hash: String,
    },
    Failed,
}

#[derive(Debug, Clone)]
struct CacheKey {
    hash: String,
    model: String,
    provider: String,
    dialect: Dialect,
}

fn cache_scope(caller: &Caller) -> String {
    caller.key_id().map(|id| id.to_string()).unwrap_or_default()
}

fn cache_bypassed(headers: &HeaderMap) -> bool {
    headers
        .get(CACHE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("bypass"))
}

fn json_text_response(body: String) -> Response {
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

fn insert_cache_header(resp: &mut Response, state: &'static str) {
    resp.headers_mut()
        .insert(CACHE_HEADER, HeaderValue::from_static(state));
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedEnvelope {
    rrouter_cache_version: u8,
    response: ChatResponse,
}

fn encode_cached_response(response: &ChatResponse) -> Result<String> {
    let envelope = CachedEnvelope {
        rrouter_cache_version: CACHE_ENVELOPE_VERSION,
        response: response.clone(),
    };
    serde_json::to_string(&envelope)
        .map_err(|e| Error::Translation(format!("failed to serialize cache envelope: {e}")))
}

fn decode_cached_response(raw: &str) -> Option<ChatResponse> {
    let envelope: CachedEnvelope = serde_json::from_str(raw).ok()?;
    (envelope.rrouter_cache_version == CACHE_ENVELOPE_VERSION).then_some(envelope.response)
}

fn resolve_exact_cache_hash(
    attempt: &Attempt<'_>,
    served: &Candidate,
    primary_key: Option<&CacheKey>,
    scope: &str,
) -> Option<String> {
    if let Some(key) = primary_key {
        if served.model == key.model && attempt.route_dialect(served) == key.dialect {
            return Some(key.hash.clone());
        }
        return None;
    }
    attempt.cache_key(served, scope).ok().map(|key| key.hash)
}

const CACHE_KEY_NOISE_KEYS: &[&str] = &[
    "user",
    "metadata",
    "prompt_cache_key",
    "stream",
    "stream_options",
];

fn response_to_stream_events(
    inbound: Dialect,
    response: &ChatResponse,
) -> Result<Vec<StreamEvent>> {
    let mut events = Vec::with_capacity(response.parts.len() * 2 + 2);
    events.push(StreamEvent::Start {
        id: response.id.clone(),
        model: response.model.clone(),
    });
    let mut tool_index: u32 = 0;
    for part in &response.parts {
        match part {
            Part::Reasoning { text, signature } => {
                if !text.is_empty() {
                    events.push(StreamEvent::ReasoningDelta(text.clone()));
                }
                if let Some(sig) = signature {
                    if !sig.is_empty() {
                        events.push(StreamEvent::OpaqueItem(serde_json::json!({
                            "type": "anthropic_block",
                            "op": "signature",
                            "signature": sig,
                        })));
                    }
                }
            }
            Part::Text(text) => {
                if !text.is_empty() {
                    events.push(StreamEvent::TextDelta(text.clone()));
                }
            }
            Part::ToolUse { id, name, input } => {
                let index = tool_index;
                tool_index = tool_index.saturating_add(1);
                events.push(StreamEvent::ToolCallStart {
                    index,
                    id: id.clone(),
                    name: name.clone(),
                });
                let args = serde_json::to_string(input).map_err(|e| {
                    Error::Translation(format!(
                        "tool call {name:?} ({id}) arguments failed to serialize: {e}"
                    ))
                })?;
                if !args.is_empty() {
                    events.push(StreamEvent::ToolCallArgsDelta {
                        index,
                        partial_json: args,
                    });
                }
            }
            Part::Opaque(block) => match inbound {
                Dialect::AnthropicMessages => {
                    let wrapped =
                        if block.get("type").and_then(Value::as_str) == Some("anthropic_block") {
                            block.clone()
                        } else {
                            serde_json::json!({
                                "type": "anthropic_block",
                                "op": "start",
                                "block": block,
                            })
                        };
                    events.push(StreamEvent::OpaqueItem(wrapped));
                }
                _ => events.push(StreamEvent::OpaqueItem(block.clone())),
            },
            Part::Image { .. } | Part::ToolResult { .. } => {}
        }
    }
    events.push(StreamEvent::Done {
        reason: response.finish_reason,
        usage: Some(response.usage),
    });
    Ok(events)
}

fn synthesize_sse(inbound: Dialect, response: &ChatResponse) -> Result<Bytes> {
    let events = response_to_stream_events(inbound, response)?;
    let mut encoder = rrouter_translate::StreamEncoder::new(inbound, &response.model);
    let mut out = Vec::new();
    for ev in &events {
        let bytes = encoder.encode(ev)?;
        if !bytes.is_empty() {
            out.extend_from_slice(&bytes);
        }
    }
    Ok(Bytes::from(out))
}

fn cached_response(body: String, label: &'static str) -> Response {
    let mut resp = json_text_response(body);
    insert_cache_header(&mut resp, label);
    resp
}

fn cached_stream_response(frames: Bytes, label: &'static str) -> Response {
    let mut resp = Response::new(Body::from(frames));
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    insert_cache_header(&mut resp, label);
    resp
}

#[allow(clippy::too_many_arguments)]
async fn serve_cache_hit(
    state: &Arc<AppState>,
    caller: &Caller,
    candidate: &Candidate,
    model: &str,
    inbound: Dialect,
    client_stream: bool,
    key_id: Option<Uuid>,
    trace: &RequestTrace,
    started: Instant,
    mut response: ChatResponse,
    label: &'static str,
    redact_pii: bool,
) -> Result<Response> {
    let budget_hold = trace.take_budget_hold();
    if let Some(policy) = caller.output_guardrails() {
        let recorded = Recorded {
            candidate,
            model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: Usage::default(),
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: Some(response.finish_reason.openai()),
            started,
            upstream_ms: 0,
            ttft: None,
            streamed: client_stream,
            status: 200,
            error: None,
            budget_hold: budget_hold.clone(),
        };
        guard_output(state, policy, &response_text(&response), &recorded)?;
    }
    if redact_pii {
        let report = crate::redaction::redact_chat_response(&mut response);
        if report.redacted {
            crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
            tracing::debug!(stage = "output", %report, "pii redacted from cache");
        }
    }
    crate::metrics::cache_hit();
    trace.set_provider(&candidate.provider);
    record_cache_hit(
        state,
        candidate,
        model,
        inbound,
        client_stream,
        key_id,
        trace,
        started,
        budget_hold,
    );
    if client_stream {
        let frames = synthesize_sse(inbound, &response)?;
        return Ok(cached_stream_response(frames, label));
    }
    let out = rrouter_translate::build_response(inbound, &response)?;
    Ok(cached_response(out.to_string(), label))
}

#[allow(clippy::too_many_arguments)]
fn record_cache_hit(
    state: &AppState,
    candidate: &Candidate,
    model: &str,
    inbound: Dialect,
    streamed: bool,
    key: Option<Uuid>,
    trace: &RequestTrace,
    started: Instant,
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
) {
    let meta = trace.meta();
    spawn_record(
        state,
        UsageRecord {
            id: None,
            ts: crate::now_unix(),
            request_id: Some(trace.request_id),
            trace_id: Some(trace.trace_id().to_string()),
            provider: candidate.provider.clone(),
            model: model.to_string(),
            connection_id: rrouter_router::free_mode::logged_connection_id(candidate.connection),
            endpoint: Some(endpoint_of(inbound).to_string()),
            key_id: key,
            cost_micros: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed,
            error: None,
            requested_model: meta.requested_model,
            finish_reason: None,
            reasoning_effort: meta.reasoning_effort,
            reasoning_tokens: 0,
            session_id: meta.session_id,
            end_user: meta.end_user,
            tag: meta.tag,
            fallback_reason: meta.fallback_reason,
            unrouted_reason: None,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
        },
        budget_hold,
        None,
    );
}

struct StreamRoute {
    upstream: Dialect,
    client_model: String,
}

struct Failure {
    error: Error,
    answer: Option<(u16, Bytes)>,
}

impl Failure {
    fn transport(error: Error) -> Self {
        Self {
            error,
            answer: None,
        }
    }

    fn answer(error: Error, status: u16, body: Bytes) -> Self {
        Self {
            error,
            answer: Some((status, body)),
        }
    }
}

struct CachedOutboundBody {
    provider: String,
    model: String,
    dialect: Dialect,
    body: Value,
    extra_beta: Option<&'static str>,
}

struct Attempt<'a> {
    state: &'a Arc<AppState>,
    inbound: Dialect,
    canonical: ChatRequest,
    affinity: u64,
    raw: &'a Value,
    upstream_stream: bool,
    trace: &'a RequestTrace,
    strip_provider: bool,
    client_headers: Option<&'a axum::http::HeaderMap>,
    redact_pii: bool,
    recovered: Mutex<Vec<Uuid>>,
    resolved_dialects: Mutex<std::collections::HashMap<(Uuid, String), Dialect>>,
    cached_outbound: Mutex<Option<CachedOutboundBody>>,
}

impl Attempt<'_> {
    fn upstream_error(
        &self,
        candidate: &Candidate,
        status: u16,
        bytes: &Bytes,
        rate_limited: bool,
        retry_after: Option<u64>,
    ) -> Error {
        if self.redact_pii {
            let text = String::from_utf8_lossy(bytes);
            let (redacted, report) = crate::redaction::redact(&text);
            if report.redacted {
                crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                let redacted = Bytes::from(redacted.into_owned());
                return answered(candidate, status, &redacted, rate_limited, retry_after);
            }
        }
        answered(candidate, status, bytes, rate_limited, retry_after)
    }

    fn provider(&self, candidate: &Candidate) -> Result<&'static ProviderSpec> {
        self.state
            .provider_spec(&candidate.provider)
            .ok_or_else(|| Error::NoRoute {
                model: candidate.model.clone(),
                detail: format!("unknown provider {}", candidate.provider),
            })
    }

    fn route_dialect(&self, candidate: &Candidate) -> Dialect {
        if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
            return Dialect::OpenAiChat;
        }
        if let Some(&dialect) = self
            .resolved_dialects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(candidate.connection, candidate.model.clone()))
        {
            return dialect;
        }
        if is_google_cca(&candidate.provider) {
            return Dialect::GoogleCodeAssist;
        }
        if is_qoder(&candidate.provider) {
            return Dialect::QoderAgent;
        }
        match self.state.provider_spec(&candidate.provider) {
            Some(spec) => endpoint(spec, None, self.inbound).1,
            None => candidate.dialect,
        }
    }

    fn outbound_dropping(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        extra: &[&'static str],
        efforts: Option<&crate::models_registry::PublishedEfforts>,
    ) -> Result<(Value, Option<&'static str>)> {
        if extra.is_empty() {
            let mut slot = self
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let matches = slot.as_ref().is_some_and(|cached| {
                cached.provider == candidate.provider
                    && cached.model == candidate.model
                    && cached.dialect == prepared.dialect
            });
            if matches {
                if let Some(mut cached) = slot.take() {
                    drop(slot);
                    if let (Some(efforts), Some(reasoning)) = (efforts, &self.canonical.reasoning) {
                        apply_published_effort(
                            prepared.dialect,
                            &mut cached.body,
                            reasoning,
                            efforts,
                        );
                    }
                    self.trace.fill_reasoning_effort(&cached.body);
                    return Ok((cached.body, cached.extra_beta));
                }
            }
        }
        self.body_for(
            candidate,
            prepared.dialect,
            prepared.project.as_deref(),
            prepared.qoder.as_ref(),
            extra,
            efforts,
        )
    }

    fn body_for(
        &self,
        candidate: &Candidate,
        dialect: Dialect,
        project: Option<&str>,
        qoder: Option<&QoderPrepared>,
        extra: &[&'static str],
        efforts: Option<&crate::models_registry::PublishedEfforts>,
    ) -> Result<(Value, Option<&'static str>)> {
        if dialect == Dialect::QoderAgent {
            let qoder = qoder.ok_or_else(|| {
                Error::Translation("qoder needs the account's fetched model_config".into())
            })?;
            let mut request = self.canonical.clone();
            request.model = candidate.model.clone();
            let body = rrouter_translate::qoder::build_request(
                &request,
                &rrouter_translate::qoder::Envelope {
                    model: &qoder.model,
                    model_config: &qoder.model_config,
                    session_id: &qoder.session_id,
                },
            )?;
            return Ok((body, None));
        }
        if dialect == Dialect::GoogleCodeAssist {
            let project = project.ok_or_else(|| {
                Error::BadRequest(
                    "google-antigravity connection is missing credentials.extra.project_id".into(),
                )
            })?;
            let mut dropped = self
                .state
                .envelope_drops
                .get(&candidate.provider, candidate.connection);
            for field in extra {
                if !dropped.contains(field) {
                    dropped.push(field);
                }
            }
            let envelope = rrouter_translate::google_cca::build_request(
                &self.canonical,
                &candidate.model,
                project,
            )?;
            return Ok((
                rrouter_translate::google_cca::without_fields(envelope, &dropped),
                None,
            ));
        }
        let mut body = if dialect == self.inbound {
            same_dialect_body(
                dialect,
                self.raw,
                &candidate.model,
                self.upstream_stream,
                self.strip_provider,
            )
        } else {
            let mut request = self.canonical.clone();
            request.model = candidate.model.clone();
            let wire = self
                .provider(candidate)?
                .wire_profile()
                .with_auto_cache(false);
            rrouter_translate::build_request_with(dialect, &request, self.upstream_stream, &wire)?
        };
        drop_unsupported_sampling(&candidate.provider, &candidate.model, &mut body);
        let mut extra_beta = None;
        if dialect == Dialect::AnthropicMessages {
            crate::claude_code::inject_identity(self.provider(candidate)?, &mut body);
            if self.state.cache_breakpoints() {
                let policy =
                    rrouter_translate::cache::CachePolicy::new(self.state.cache_breakpoint_ttl());
                let added = rrouter_translate::cache::anthropic_breakpoints_with(&mut body, policy);
                if added > 0 {
                    extra_beta = policy.ttl.beta_token();
                }
            }
        }
        if let (Some(efforts), Some(reasoning)) = (efforts, &self.canonical.reasoning) {
            apply_published_effort(dialect, &mut body, reasoning, efforts);
        }
        self.trace.fill_reasoning_effort(&body);
        Ok((body, extra_beta))
    }

    fn cache_key(&self, candidate: &Candidate, scope: &str) -> Result<CacheKey> {
        let dialect = self.route_dialect(candidate);
        if dialect == Dialect::GoogleCodeAssist || dialect == Dialect::QoderAgent {
            return Err(Error::Translation(format!(
                "{dialect} envelopes are request-scoped and not cacheable"
            )));
        }
        let (body, extra_beta) = self.body_for(candidate, dialect, None, None, &[], None)?;
        let mut canonical = String::with_capacity(1024);
        canonical.push_str(scope);
        canonical.push('\n');
        canonical.push_str(self.inbound.as_str());
        canonical.push('\n');
        canonical.push_str(dialect.as_str());
        canonical.push('\n');
        crate::semantic::write_canonical_json_skipping(&body, CACHE_KEY_NOISE_KEYS, &mut canonical);
        *self
            .cached_outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedOutboundBody {
            provider: candidate.provider.clone(),
            model: candidate.model.clone(),
            dialect,
            body,
            extra_beta,
        });
        Ok(CacheKey {
            hash: rrouter_store::cache_key(&canonical),
            model: candidate.model.clone(),
            provider: candidate.provider.clone(),
            dialect,
        })
    }

    async fn prepare(&self, candidate: &Candidate, trace: &AttemptTrace) -> Result<Prepared> {
        let rotation = self.state.planner.free_rotation();
        let norm_model =
            rrouter_router::free_mode::normalize_model_key(&candidate.provider, &candidate.model);
        let is_public_free = is_public_free_candidate(self.state.store.as_ref(), candidate).await;

        if is_public_free {
            crate::free_mode::ensure_rotation_seeded(self.state.store.as_ref(), rotation).await;

            if let Some(wait) =
                rotation.provider_limit_wait(candidate.connection, &candidate.provider)
            {
                let secs = wait.as_secs().max(1);
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: format!(
                        "Free usage limit cooldown active for {} ({secs}s remaining)",
                        candidate.provider
                    ),
                    payload: Some(serde_json::json!({ "retry_after": secs })),
                });
            }

            if let Some(cap) =
                crate::free_mode::vendored_provider_daily_cap(&candidate.provider, false)
            {
                let count = rotation.provider_day_count(candidate.connection, &candidate.provider);
                if count >= cap {
                    let secs = rrouter_router::free_mode::seconds_until_utc_midnight(
                        crate::now_unix().max(0) as u64,
                    );
                    return Err(Error::Upstream {
                        provider: candidate.provider.clone(),
                        status: 429,
                        body: format!(
                            "{} free-tier daily request cap ({cap}) reached; retry after UTC midnight",
                            candidate.provider
                        ),
                        payload: Some(serde_json::json!({ "retry_after": secs })),
                    });
                }
            }

            let limits = crate::free_mode::effective_model_limits(
                rotation,
                &candidate.provider,
                &candidate.model,
            );
            if let Some(hit) = rotation.check_model_caps(candidate.connection, norm_model, limits) {
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: hit.describe(&candidate.provider, &candidate.model),
                    payload: Some(serde_json::json!({ "retry_after": hit.retry_after_secs() })),
                });
            }
        }

        if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
            let url = crate::free_mode::anonymous_endpoint_for(
                self.state.store.as_ref(),
                &candidate.provider,
                &candidate.model,
            )
            .await
            .ok_or_else(|| {
                Error::Unauthorized(format!(
                    "anonymous free dispatch is only permitted for verified free models ({}/{})",
                    candidate.provider, candidate.model
                ))
            })?;
            tracing::info!(
                provider = %candidate.provider,
                model = %candidate.model,
                auth_mode = "anonymous",
                "dispatching verified free model anonymously"
            );
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_static("Bearer public"),
            );
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            headers.insert(
                header::USER_AGENT,
                HeaderValue::from_static("rrouter-free-mode/1.0"),
            );
            if matches!(candidate.provider.as_str(), "opencode" | "opencode-go") {
                let session = opencode_session(self.client_headers, self.affinity);
                if let Ok(value) = HeaderValue::from_str(&session) {
                    headers.insert("x-opencode-session", value);
                }
            }
            inject_trace_headers(&mut headers, trace);
            self.resolved_dialects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    (candidate.connection, candidate.model.clone()),
                    Dialect::OpenAiChat,
                );
            rotation.note_model_send(candidate.connection, norm_model);
            let mut prepared = Prepared {
                urls: vec![url],
                dialect: Dialect::OpenAiChat,
                headers,
                project: None,
                qoder: None,
                http: self.state.http.clone(),
                egress: None,
                direct: None,
            };
            self.route_via_egress(candidate, &mut prepared, trace, false);
            return Ok(prepared);
        }

        let spec = self.provider(candidate)?;
        let creds = self
            .state
            .refresher
            .fresh_via(
                self.state.store.as_ref(),
                spec,
                candidate.connection,
                |creds| self.state.http_for(creds),
            )
            .await?;

        let is_free_send = is_public_free || creds.free_mode;
        if is_free_send && !is_public_free {
            crate::free_mode::ensure_rotation_seeded(self.state.store.as_ref(), rotation).await;
            if let Some(wait) =
                rotation.provider_limit_wait(candidate.connection, &candidate.provider)
            {
                let secs = wait.as_secs().max(1);
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: format!(
                        "Free usage limit cooldown active for {} ({secs}s remaining)",
                        candidate.provider
                    ),
                    payload: Some(serde_json::json!({ "retry_after": secs })),
                });
            }
            let limits = crate::free_mode::effective_model_limits(
                rotation,
                &candidate.provider,
                &candidate.model,
            );
            if let Some(hit) = rotation.check_model_caps(candidate.connection, norm_model, limits) {
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: hit.describe(&candidate.provider, &candidate.model),
                    payload: Some(serde_json::json!({ "retry_after": hit.retry_after_secs() })),
                });
            }
        }

        let mut prepared = self.prepare_with(candidate, spec, &creds, trace).await?;
        if is_free_send {
            if is_public_free
                && crate::free_mode::vendored_provider_daily_cap(&candidate.provider, false)
                    .is_some()
            {
                rotation.note_provider_day(candidate.connection, &candidate.provider);
            }
            rotation.note_model_send(candidate.connection, norm_model);
            self.route_via_egress(candidate, &mut prepared, trace, true);
        }
        Ok(prepared)
    }

    fn route_via_egress(
        &self,
        candidate: &Candidate,
        prepared: &mut Prepared,
        trace: &AttemptTrace,
        keyed: bool,
    ) -> Option<String> {
        if prepared.dialect != Dialect::OpenAiChat || prepared.egress.is_some() {
            return None;
        }
        let target = prepared.urls.first().and_then(|url| egress_target(url))?;
        let account = prepared
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let lease = self
            .state
            .egress()
            .acquire(&candidate.provider, keyed, crate::now_unix())?;
        tracing::info!(
            egress = %lease.id,
            provider = %candidate.provider,
            model = %candidate.model,
            target = %target,
            credential = account.is_some(),
            "routing free-mode send through an egress"
        );
        prepared.direct = Some(DirectLeg {
            urls: prepared.urls.clone(),
            headers: prepared.headers.clone(),
            http: prepared.http.clone(),
        });
        prepared.urls = vec![lease.chat_url()];
        prepared.http = self.state.http.clone();
        let mut headers = lease.request_headers(&target, account.as_deref());
        inject_trace_headers(&mut headers, trace);
        prepared.headers = headers;
        prepared.egress = Some(lease.id.clone());
        Some(lease.id)
    }

    async fn prepare_with(
        &self,
        candidate: &Candidate,
        spec: &'static ProviderSpec,
        creds: &Credentials,
        trace: &AttemptTrace,
    ) -> Result<Prepared> {
        if !custom_base_present(self.state, &candidate.provider, creds) {
            return Err(Error::Unauthorized(format!(
                "provider {} needs an account base URL",
                candidate.provider
            )));
        }
        let http = self.state.http_for(creds)?;
        if is_google_cca(&candidate.provider) {
            let project = cca_project(creds)?;
            let daily = match creds.base_url_override.as_deref() {
                Some(base) => base.trim_end_matches('/').to_string(),
                None => rrouter_translate::google_cca::daily_host(spec.base_url),
            };
            let prod = rrouter_translate::google_cca::prod_host();
            let mut urls = vec![rrouter_translate::google_cca::endpoint(
                &daily,
                self.upstream_stream,
            )];
            if prod != daily {
                urls.push(rrouter_translate::google_cca::endpoint(
                    &prod,
                    self.upstream_stream,
                ));
            }
            let mut headers = google_cca_headers(spec, creds, self.client_headers)?;
            inject_trace_headers(&mut headers, trace);
            return Ok(Prepared {
                urls,
                dialect: Dialect::GoogleCodeAssist,
                headers,
                project: Some(project),
                qoder: None,
                http,
                egress: None,
                direct: None,
            });
        }
        if is_qoder(&candidate.provider) {
            return self
                .prepare_qoder(spec, creds, candidate, trace, http)
                .await;
        }
        let target_inbound = if self.inbound == Dialect::OpenAiResponses
            && candidate.provider == "opencode"
            && crate::free_mode::is_chat_only_free_model(
                self.state.store.as_ref(),
                &candidate.provider,
                &candidate.model,
            )
            .await
        {
            Dialect::OpenAiChat
        } else {
            self.inbound
        };
        let (url, dialect) = endpoint(spec, creds.base_url_override.as_deref(), target_inbound);
        if target_inbound != self.inbound {
            self.resolved_dialects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((candidate.connection, candidate.model.clone()), dialect);
        }
        let mut headers = outbound_headers(spec, creds, self.client_headers)?;
        if matches!(candidate.provider.as_str(), "opencode" | "opencode-go") {
            let session = opencode_session(self.client_headers, self.affinity);
            if let Ok(value) = HeaderValue::from_str(&session) {
                headers.insert("x-opencode-session", value);
            }
        }
        inject_trace_headers(&mut headers, trace);
        Ok(Prepared {
            urls: vec![url],
            dialect,
            headers,
            project: None,
            qoder: None,
            http,
            egress: None,
            direct: None,
        })
    }

    async fn prepare_qoder(
        &self,
        spec: &'static ProviderSpec,
        creds: &Credentials,
        candidate: &Candidate,
        trace: &AttemptTrace,
        http: reqwest::Client,
    ) -> Result<Prepared> {
        let signer = rrouter_auth::qoder::resolve(&http, creds).await?;
        let base = creds
            .base_url_override
            .as_deref()
            .map(|base| base.trim().trim_end_matches('/').to_string())
            .unwrap_or_else(|| rrouter_translate::qoder::base_for(&signer.token).to_string());
        let model = candidate
            .model
            .strip_prefix("qoder/")
            .unwrap_or(&candidate.model)
            .to_string();
        let model_config = rrouter_auth::qoder::model_config(&http, &signer, &base, &model).await?;
        let mut headers = outbound_headers(spec, creds, self.client_headers)?;
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        if let Ok(value) = HeaderValue::from_str(&model) {
            headers.insert("x-model-key", value);
        }
        if let Some(source) = model_config.get("source").and_then(Value::as_str) {
            if let Ok(value) = HeaderValue::from_str(source) {
                headers.insert("x-model-source", value);
            }
        }
        inject_trace_headers(&mut headers, trace);
        Ok(Prepared {
            urls: vec![rrouter_translate::qoder::chat_url(&base)],
            dialect: Dialect::QoderAgent,
            headers,
            project: None,
            egress: None,
            direct: None,
            qoder: Some(QoderPrepared {
                session_id: rrouter_translate::qoder::session_id(&signer.user_id, &model),
                signer,
                model_config,
                model,
            }),
            http,
        })
    }

    async fn post_with_fallback(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        wire: &Value,
        extra_anthropic_beta: Option<&'static str>,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut transport: Option<Error> = None;
        let mut last_server_error: Option<(u16, Bytes, Option<u64>)> = None;
        for url in &prepared.urls {
            let sent = Instant::now();
            let (mut headers, body) = match &prepared.qoder {
                Some(qoder) => match signed_qoder_body(prepared, qoder, url, wire) {
                    Ok((headers, body)) => (headers, Some(body)),
                    Err(error) => return Err(Box::new(Failure::transport(error))),
                },
                None => (prepared.headers.clone(), None),
            };
            if let Some(token) = extra_anthropic_beta {
                merge_anthropic_beta(&mut headers, token);
            }
            let mut request = prepared.http.post(url).headers(headers);
            if !self.upstream_stream {
                request = request.timeout(self.state.request_timeout());
            }
            request = match body {
                Some(body) => request.body(body),
                None => request.json(wire),
            };
            match request.send().await {
                Ok(resp) => {
                    self.trace.set_upstream_ms(sent.elapsed());
                    let status = resp.status();
                    if status.is_success() {
                        if let Some(id) = prepared.egress.as_deref() {
                            self.state.egress().record_success(id, crate::now_unix());
                        }
                        return Ok(resp);
                    }
                    let rate_limited = carries_rate_limit_headers(resp.headers());
                    let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
                    let bytes = read_truncated(resp, body_caps(self.state).1)
                        .await
                        .map_err(|e| Box::new(Failure::transport(e)))?;
                    if let Some(id) = prepared.egress.as_deref() {
                        if crate::egress::is_relay_refusal(status.as_u16(), &bytes) {
                            self.state.egress().record_refusal(id, crate::now_unix());
                            if let Some(direct) = prepared
                                .direct
                                .as_ref()
                                .filter(|_| prepared.qoder.is_none())
                            {
                                tracing::warn!(
                                    egress = %id,
                                    status = status.as_u16(),
                                    "egress rejected the relay credential; retrying the account directly"
                                );
                                let fallback = Prepared {
                                    urls: direct.urls.clone(),
                                    dialect: prepared.dialect,
                                    headers: direct.headers.clone(),
                                    project: prepared.project.clone(),
                                    qoder: None,
                                    http: direct.http.clone(),
                                    egress: None,
                                    direct: None,
                                };
                                return Box::pin(self.post_with_fallback(
                                    candidate,
                                    &fallback,
                                    wire,
                                    extra_anthropic_beta,
                                ))
                                .await;
                            }
                        } else {
                            self.state.egress().record_failure(
                                id,
                                Some(status.as_u16()),
                                &format!("upstream HTTP {}", status.as_u16()),
                                crate::now_unix(),
                            );
                        }
                    }
                    if matches!(status.as_u16(), 429 | 413) {
                        let text = String::from_utf8_lossy(&bytes);
                        let rotation = self.state.planner.free_rotation();
                        let norm_model = rrouter_router::free_mode::normalize_model_key(
                            &candidate.provider,
                            &candidate.model,
                        );
                        if let Some((kind, limit)) = crate::free_mode::learn_limit_from_error(&text)
                        {
                            rotation.learn_model_limit(
                                &candidate.provider,
                                &candidate.model,
                                kind,
                                limit,
                            );
                        }
                        if status.as_u16() == 429
                            && crate::free_mode::is_free_usage_limit_error(429, &text)
                        {
                            let wait = crate::free_mode::free_cooldown_duration(
                                429,
                                retry_after,
                                &text,
                                crate::now_unix(),
                            );
                            rotation.record_provider_limit(
                                candidate.connection,
                                &candidate.provider,
                                wait,
                            );
                        } else if crate::free_mode::is_daily_exhaustion(status.as_u16(), &text)
                            && rotation.is_tracking_model(candidate.connection, norm_model)
                        {
                            let wait = crate::free_mode::daily_park_duration(
                                retry_after,
                                &text,
                                crate::now_unix(),
                            );
                            rotation.record_model_daily_park(
                                candidate.connection,
                                norm_model,
                                wait,
                            );
                        }
                    }
                    if status.as_u16() < 500 {
                        let error = self.upstream_error(
                            candidate,
                            status.as_u16(),
                            &bytes,
                            rate_limited,
                            retry_after,
                        );
                        return Err(Box::new(Failure::answer(error, status.as_u16(), bytes)));
                    }
                    last_server_error = Some((status.as_u16(), bytes, retry_after));
                    transport = None;
                }
                Err(e) => {
                    if let Some(id) = prepared.egress.as_deref() {
                        self.state.egress().record_failure(
                            id,
                            None,
                            "egress transport failure",
                            crate::now_unix(),
                        );
                    }
                    transport = Some(transport_error(e));
                }
            }
        }
        if let Some((status, bytes, retry_after)) = last_server_error {
            let error = self.upstream_error(candidate, status, &bytes, false, retry_after);
            return Err(Box::new(Failure::answer(error, status, bytes)));
        }
        Err(Box::new(Failure::transport(transport.unwrap_or_else(
            || Error::Transport("no upstream endpoint".into()),
        ))))
    }

    async fn post_repairing(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut repair: Vec<&'static str> = Vec::new();
        let efforts = crate::models_registry::published_efforts_cached(
            &self.state.planner,
            self.state.store.as_ref(),
            &candidate.provider,
            &candidate.model,
        )
        .await;
        loop {
            let (wire, extra_beta) = self
                .outbound_dropping(candidate, prepared, &repair, efforts.as_ref())
                .map_err(|error| Box::new(Failure::transport(error)))?;
            let failure = match self
                .post_with_fallback(candidate, prepared, &wire, extra_beta)
                .await
            {
                Ok(resp) => {
                    self.state.envelope_drops.record(
                        &candidate.provider,
                        candidate.connection,
                        &repair,
                    );
                    return Ok(resp);
                }
                Err(failure) => failure,
            };
            let Some(fields) = self.repairable(prepared, &failure, &repair) else {
                return Err(failure);
            };
            repair.extend(fields);
        }
    }

    fn repairable(
        &self,
        prepared: &Prepared,
        failure: &Failure,
        repair: &[&'static str],
    ) -> Option<Vec<&'static str>> {
        if prepared.dialect != Dialect::GoogleCodeAssist || !repair.is_empty() {
            return None;
        }
        let (status, bytes) = failure.answer.as_ref()?;
        if *status != 400 {
            return None;
        }
        let fields: Vec<&'static str> = rrouter_translate::google_cca::rejected_fields(bytes)
            .into_iter()
            .filter(|field| !repair.contains(field))
            .collect();
        (!fields.is_empty()).then_some(fields)
    }

    async fn attempt_response(
        &self,
        candidate: &Candidate,
        trace: &AttemptTrace,
    ) -> Result<(reqwest::Response, Dialect)> {
        let _busy = self.state.planner.enter_busy(candidate.connection);
        let prepared = self.prepare(candidate, trace).await?;
        let dialect = prepared.dialect;
        match self.post_repairing(candidate, &prepared).await {
            Ok(resp) => Ok((resp, dialect)),
            Err(failure) => {
                self.recover_rejection(candidate, &prepared, trace, failure)
                    .await
            }
        }
    }

    async fn recover_rejection(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        trace: &AttemptTrace,
        failure: Box<Failure>,
    ) -> Result<(reqwest::Response, Dialect)> {
        let Some((status, _)) = failure.answer.as_ref() else {
            return Err(failure.error);
        };
        if *status != 401 {
            return Err(failure.error);
        }
        let Ok(spec) = self.provider(candidate) else {
            return Err(failure.error);
        };
        if !spec.is_oauth() || spec.refresh.is_none() || !self.claim_recovery(candidate.connection)
        {
            return Err(failure.error);
        }

        let creds = self
            .state
            .refresher
            .fresh_after_rejection_via(
                self.state.store.as_ref(),
                spec,
                candidate.connection,
                sent_bearer(prepared),
                |creds| self.state.http_for(creds),
            )
            .await?;
        tracing::debug!(
            provider = %candidate.provider,
            connection = %candidate.connection,
            "upstream rejected the bearer; retrying once with the refreshed credential"
        );

        let prepared = self.prepare_with(candidate, spec, &creds, trace).await?;
        let dialect = prepared.dialect;
        let resp = self
            .post_repairing(candidate, &prepared)
            .await
            .map_err(|failure| failure.error)?;
        Ok((resp, dialect))
    }

    fn claim_recovery(&self, connection: Uuid) -> bool {
        let mut recovered = self
            .recovered
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if recovered.contains(&connection) {
            return false;
        }
        recovered.push(connection);
        true
    }

    async fn send_once(&self, candidate: Candidate) -> Result<ChatResponse> {
        self.trace
            .time(self.state, candidate, |c, trace| {
                self.send_once_inner(c, trace)
            })
            .await
    }

    async fn send_once_inner(
        &self,
        candidate: Candidate,
        trace: std::sync::Arc<AttemptTrace>,
    ) -> Result<ChatResponse> {
        let (resp, dialect) = self.attempt_response(&candidate, &trace).await?;
        let bytes = read_capped(resp, body_caps(self.state).0).await?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Upstream {
            provider: candidate.provider.clone(),
            status: 502,
            body: format!("upstream returned a non-JSON body: {e}"),
            payload: None,
        })?;
        rrouter_translate::parse_response(dialect, &value)
    }

    async fn open_stream(&self, candidate: Candidate) -> Result<ByteStream> {
        let (first, _) = stream_timeouts(self.state);
        let opening = self.trace.time(self.state, candidate, |c, trace| {
            self.open_stream_inner(c, trace)
        });
        if first.is_zero() {
            return opening.await;
        }
        match tokio::time::timeout(first, opening).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout(format!(
                "upstream produced no first byte within {}s",
                first.as_secs()
            ))),
        }
    }

    async fn open_stream_inner(
        &self,
        candidate: Candidate,
        trace: std::sync::Arc<AttemptTrace>,
    ) -> Result<ByteStream> {
        let (resp, dialect) = self.attempt_response(&candidate, &trace).await?;
        let (first, idle) = stream_timeouts(self.state);
        if dialect == Dialect::QoderAgent {
            let bytes = qoder_stream(resp).await?;
            return Ok(rrouter_router::with_idle_timeout(bytes, idle, idle));
        }
        let content_type = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if content_type.starts_with("text/html") {
            return Err(Error::Upstream {
                provider: candidate.provider.clone(),
                status: 502,
                body: "upstream answered a stream request with an HTML page".to_string(),
                payload: None,
            });
        }
        if content_type.starts_with("application/json")
            && matches!(dialect, Dialect::OpenAiChat | Dialect::GoogleCodeAssist)
        {
            let bytes = read_capped(resp, body_caps(self.state).0).await?;
            let body: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Upstream {
                provider: candidate.provider.clone(),
                status: 502,
                body: format!("upstream returned a non-JSON body: {e}"),
                payload: None,
            })?;
            let bytes: ByteStream = if dialect == Dialect::OpenAiChat {
                if !body.get("choices").is_some_and(Value::is_array) {
                    return Err(Error::Upstream {
                        provider: candidate.provider.clone(),
                        status: 502,
                        body: "upstream answered a stream request with a JSON body that is not a chat completion".to_string(),
                        payload: None,
                    });
                }
                let frames = json_chat_as_sse(&body, &candidate.model);
                Box::pin(futures_util::stream::once(async move { Ok(frames) }))
            } else {
                let frame = format!(
                    "data: {}\n\n",
                    serde_json::to_string(&body).unwrap_or_else(|_| "{}".into())
                );
                Box::pin(futures_util::stream::once(
                    async move { Ok(Bytes::from(frame)) },
                ))
            };
            return Ok(rrouter_router::with_idle_timeout(bytes, idle, idle));
        }
        let raw: ByteStream = Box::pin(resp.bytes_stream().map(|c| c.map_err(transport_error)));
        let mut probe = rrouter_translate::StreamDecoder::new(dialect, &candidate.model);
        let peeked =
            rrouter_router::peek_first_frame(raw, rrouter_router::PEEK_LIMIT, first, |chunk| {
                first_frame_commits(&mut probe, chunk)
            })
            .await?;
        Ok(rrouter_router::with_idle_timeout(peeked.stream, idle, idle))
    }
}

fn json_chat_as_sse(body: &Value, model: &str) -> Bytes {
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let text = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut frames = String::new();
    if !text.is_empty() {
        let chunk = serde_json::json!({
            "id": id,
            "object": "chat.completion.chunk",
            "model": model,
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": null}]
        });
        frames.push_str(&format!("data: {chunk}\n\n"));
    }
    let mut finish = serde_json::json!({
        "id": id,
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
    });
    if let Some(usage) = body.get("usage").filter(|value| value.is_object()) {
        finish["usage"] = usage.clone();
    }
    frames.push_str(&format!("data: {finish}\n\n"));
    frames.push_str("data: [DONE]\n\n");
    Bytes::from(frames)
}

fn canary_seed_for(trace: &RequestTrace, affinity: Option<u64>) -> u64 {
    affinity.unwrap_or_else(|| rrouter_router::canary_seed(trace.request_id.as_bytes()))
}

struct AttemptAbort<'a> {
    trace: &'a RequestTrace,
    state: &'a Arc<AppState>,
    candidate: Candidate,
    child: crate::telemetry::TraceContext,
    number: u32,
    started: Instant,
    settled: bool,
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
struct AttemptTrace {
    context: crate::telemetry::TraceContext,
    tracestate: Option<String>,
}

fn inject_trace_headers(headers: &mut axum::http::HeaderMap, trace: &AttemptTrace) {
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

struct RequestTrace {
    request_id: Uuid,
    inbound: Dialect,
    trace: crate::telemetry::TraceContext,
    tracestate: Option<String>,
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
struct TraceLabels {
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
    provider: String,
    connection: Option<Uuid>,
    key: Option<Uuid>,
    limits: Option<RateLimits>,
}

impl RequestTrace {
    fn new(request_id: Uuid, inbound: Dialect, headers: Option<&HeaderMap>) -> Self {
        let traceparent = headers
            .and_then(|headers| headers.get("traceparent"))
            .and_then(|value| value.to_str().ok());
        let tracestate = headers
            .and_then(|headers| headers.get("tracestate"))
            .and_then(|value| value.to_str().ok());
        let started = crate::telemetry::start(traceparent, tracestate);
        let (end_user, tag) = crate::headers::attribution(headers);
        let labels = TraceLabels {
            session_id: session_id_of(headers),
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

    fn attach(&self, state: &Arc<AppState>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(state));
    }

    fn mark_recorded(&self) {
        self.recorded.store(true, Ordering::Release);
    }

    fn recorded_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.recorded)
    }

    fn set_input_estimate(&self, tokens: u32) {
        self.input_tokens_est.store(tokens, Ordering::Relaxed);
    }

    fn meta(&self) -> RequestMeta {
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

    fn set_fallback_reason(&self, reason: Option<&str>) {
        self.labels().fallback_reason = reason.map(str::to_string);
    }

    fn label_plan(&self, plan: &Plan) {
        let mut labels = self.labels();
        labels.resolved_ref = Some(plan.model.clone());
        labels.route_trail = plan.route.iter().map(|step| step.summary()).collect();
    }

    fn resolved_ref(&self) -> Option<String> {
        self.labels().resolved_ref.clone()
    }

    fn route_trail(&self) -> Option<String> {
        let trail = self.labels().route_trail.join("\n");
        (!trail.is_empty()).then_some(trail)
    }

    fn set_budget_hold(&self, hold: Option<Arc<crate::state::BudgetHold>>) {
        *self.budget_hold.lock().unwrap_or_else(|e| e.into_inner()) = hold;
    }

    fn take_budget_hold(&self) -> Option<Arc<crate::state::BudgetHold>> {
        self.budget_hold
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    fn trace_id(&self) -> &str {
        &self.trace.trace_id
    }

    fn labels(&self) -> MutexGuard<'_, TraceLabels> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_key(&self, key: Option<Uuid>) {
        self.labels().key = key;
    }

    fn set_track_tpm(&self, track: bool) {
        self.track_tpm.store(track, Ordering::Relaxed);
    }

    fn tracks_tpm(&self) -> bool {
        self.track_tpm.load(Ordering::Relaxed)
    }

    async fn authenticate(&self, state: &AppState, headers: &HeaderMap) -> Result<Caller> {
        let caller = state.authenticate(headers).await?;
        self.set_key(caller.key_id());
        self.set_track_tpm(caller.tracks_tpm());
        self.authenticated.store(true, Ordering::Relaxed);
        Ok(caller)
    }

    fn authenticate_internal(&self) -> Caller {
        self.set_key(None);
        self.set_track_tpm(false);
        self.authenticated.store(true, Ordering::Relaxed);
        Caller::Anonymous
    }

    fn set_rate_limits(&self, limits: RateLimits) {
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

    fn set_upstream_ms(&self, elapsed: std::time::Duration) {
        self.upstream_ms.store(
            (elapsed.as_millis().min(u32::MAX as u128) as u32).max(1),
            Ordering::Relaxed,
        );
    }

    fn upstream_ms(&self) -> u32 {
        self.upstream_ms.load(Ordering::Relaxed)
    }

    fn set_model(&self, model: &str) {
        self.labels().model = model.to_string();
    }

    fn set_requested_model(&self, model: &str) {
        self.labels().requested_model = Some(model.to_string());
    }

    fn set_reasoning_effort(&self, body: &Value) {
        let mut labels = self.labels();
        labels.reasoning_effort = reasoning_effort_of(body);
        labels.service_tier = body
            .get("service_tier")
            .and_then(Value::as_str)
            .map(|tier| tier.trim().to_lowercase())
            .filter(|tier| !tier.is_empty());
    }

    fn fill_reasoning_effort(&self, outbound: &Value) {
        let mut labels = self.labels();
        if labels.reasoning_effort.is_none() {
            labels.reasoning_effort = reasoning_effort_of(outbound);
        }
    }

    fn set_provider(&self, provider: &str) {
        self.labels().provider = provider.to_string();
    }

    fn next_attempt(&self) -> (u32, Instant) {
        (
            self.attempts.fetch_add(1, Ordering::Relaxed) + 1,
            Instant::now(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn attempted(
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

    async fn time<T, F, Fut>(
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

    fn respond(&self, started: Instant, mut resp: Response) -> Response {
        self.finish(started, resp.status().as_u16());
        if let Ok(value) = HeaderValue::from_str(&self.request_id.to_string()) {
            resp.headers_mut().insert("x-request-id", value);
        }
        if let Ok(value) = HeaderValue::from_str(self.trace_id()) {
            resp.headers_mut().insert("x-trace-id", value);
        }
        self.apply_rate_headers(resp.headers_mut());
        resp
    }

    fn fail(
        &self,
        state: &Arc<AppState>,
        started: Instant,
        inbound: Dialect,
        err: &Error,
    ) -> Response {
        self.fail_at(state, started, inbound, endpoint_of(inbound), err)
    }

    fn fail_at(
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
            return self.respond(started, error_response(inbound, err));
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
        self.respond(started, error_response(inbound, err))
    }

    fn finish(&self, started: Instant, status: u16) {
        self.mark_recorded();
        let (provider, model) = {
            let labels = self.labels();
            (labels.provider.clone(), labels.model.clone())
        };
        crate::metrics::request_finished(&provider, &model, status, started.elapsed());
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

fn attempt_status(e: &Error) -> u16 {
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
        Error::NoRoute { detail, .. } => {
            if detail.contains("no candidate was declared")
                || detail.contains("no connection declares this model")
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

fn record_account_refusal(state: &AppState, connection: Uuid, refusal: Refusal, detail: &str) {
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

struct Wire {
    incoming: ByteStream,
    decoder: rrouter_translate::StreamDecoder,
    encoder: rrouter_translate::StreamEncoder,
    inbound: Dialect,
    pending: std::collections::VecDeque<StreamEvent>,
    usage: Option<Usage>,
    finish: Option<rrouter_core::FinishReason>,
    finished: bool,
    failed: bool,
    first_output: Option<Instant>,
    guardrails: Option<Guardrails>,
    stream_redactor: Option<crate::redaction::StreamRedactor>,
    blocked: Option<String>,
    terminal_error: Option<(u16, String)>,
    terminal_refusal: Option<Refusal>,
    guard_max: usize,
    guard_text_tail: String,
    guard_reasoning_tail: String,
    verdict: rrouter_router::StreamVerdict,
    accumulator: Option<StreamAccumulator>,
}

impl Wire {
    #[allow(clippy::too_many_arguments)]
    fn new(
        inbound: Dialect,
        upstream: Dialect,
        client_model: &str,
        incoming: ByteStream,
        guardrails: Option<Guardrails>,
        redact_pii: bool,
        verdict: rrouter_router::StreamVerdict,
        cache_capture_limit: Option<usize>,
    ) -> Self {
        let guard_max = guardrails
            .as_ref()
            .map(|policy| {
                policy
                    .blocked
                    .iter()
                    .map(|term| term.chars().count())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        let accumulator = cache_capture_limit
            .map(|limit| StreamAccumulator::new(upstream, client_model.to_string(), Some(limit)));
        Self {
            incoming,
            decoder: rrouter_translate::StreamDecoder::new(upstream, client_model),
            encoder: rrouter_translate::StreamEncoder::new(inbound, client_model),
            inbound,
            pending: std::collections::VecDeque::new(),
            usage: None,
            finish: None,
            finished: false,
            failed: false,
            first_output: None,
            guardrails,
            stream_redactor: redact_pii.then(crate::redaction::StreamRedactor::new),
            blocked: None,
            terminal_error: None,
            terminal_refusal: None,
            guard_max,
            guard_text_tail: String::new(),
            guard_reasoning_tail: String::new(),
            verdict,
            accumulator,
        }
    }

    fn blocked_by(&mut self, event: &StreamEvent) -> Option<String> {
        let policy = self.guardrails.as_ref()?;
        let (text, tail) = match event {
            StreamEvent::TextDelta(text) => (text, &mut self.guard_text_tail),
            StreamEvent::ReasoningDelta(text) => (text, &mut self.guard_reasoning_tail),
            _ => return None,
        };
        let combined = if tail.is_empty() {
            text.clone()
        } else {
            format!("{tail}{text}")
        };
        *tail = suffix_chars(&combined, self.guard_max.saturating_sub(1));
        policy
            .hit(&combined)
            .map(|term| format!("the response contains the blocked term {term:?}"))
    }

    fn drain_events(&mut self, events: Vec<StreamEvent>) -> Option<Bytes> {
        self.pending.extend(events);
        let mut out: Option<Bytes> = None;
        while let Some(ev) = self.pending.pop_front() {
            if self.first_output.is_none()
                && matches!(
                    ev,
                    StreamEvent::TextDelta(_)
                        | StreamEvent::ReasoningDelta(_)
                        | StreamEvent::ToolCallStart { .. }
                        | StreamEvent::ToolCallArgsDelta { .. }
                )
            {
                self.first_output = Some(Instant::now());
            }
            let mut ev = ev;
            if let Some(redactor) = self.stream_redactor.as_mut() {
                match &ev {
                    StreamEvent::TextDelta(text) => {
                        let (ready, report) = redactor.push(text);
                        record_stream_redaction(&report);
                        if ready.is_empty() {
                            continue;
                        }
                        ev = StreamEvent::TextDelta(ready);
                    }
                    StreamEvent::ReasoningDelta(text) => {
                        let (ready, report) = redactor.push(text);
                        record_stream_redaction(&report);
                        if ready.is_empty() {
                            continue;
                        }
                        ev = StreamEvent::ReasoningDelta(ready);
                    }
                    _ => {}
                }
            }
            if let Some(message) = self.blocked_by(&ev) {
                crate::metrics::guardrail_blocked(Stage::Output);
                self.blocked = Some(message.clone());
                self.guard_text_tail.clear();
                self.guard_reasoning_tail.clear();
                self.stream_redactor = None;
                self.pending.clear();
                self.failed = true;
                self.verdict.fail(403, None);
                let err = Error::Forbidden {
                    code: "output_blocked",
                    message,
                };
                return Some(join(out, Bytes::from(error_frame(self.inbound, &err))));
            }
            if let StreamEvent::Done { reason, usage } = &ev {
                self.finish = Some(*reason);
                match self.flush_stream_tail() {
                    Ok(Some(bytes)) => out = Some(join(out, bytes)),
                    Ok(None) => {}
                    Err(e) => {
                        self.failed = true;
                        self.verdict.fail(breaker_status(&e), None);
                        self.pending.clear();
                        return Some(join(out, Bytes::from(error_frame(self.inbound, &e))));
                    }
                }
                self.usage = Some(usage.unwrap_or_default());
                self.finished = true;
            }
            if let Some(acc) = self.accumulator.as_mut() {
                acc.push(&ev);
            }
            match self.encoder.encode(&ev) {
                Ok(bytes) if bytes.is_empty() => continue,
                Ok(bytes) => out = Some(join(out, bytes)),
                Err(e) => {
                    self.failed = true;
                    self.verdict.fail(breaker_status(&e), None);
                    self.stream_redactor = None;
                    self.pending.clear();
                    return Some(join(out, Bytes::from(error_frame(self.inbound, &e))));
                }
            }
        }
        out
    }
    fn flush_stream_tail(&mut self) -> rrouter_core::Result<Option<Bytes>> {
        self.flush_stream_tail_mode(false)
    }

    fn flush_stream_tail_mode(&mut self, interrupted: bool) -> rrouter_core::Result<Option<Bytes>> {
        let Some(redactor) = self.stream_redactor.as_mut() else {
            return Ok(None);
        };
        let (tail, report) = if interrupted {
            redactor.finish_interrupted()
        } else {
            redactor.finish()
        };
        record_stream_redaction(&report);
        if tail.is_empty() {
            return Ok(None);
        }
        let tail_ev = StreamEvent::TextDelta(tail);
        if !interrupted {
            if let Some(acc) = self.accumulator.as_mut() {
                acc.push(&tail_ev);
            }
        }
        let bytes = self.encoder.encode(&tail_ev)?;
        Ok((!bytes.is_empty()).then_some(bytes))
    }

    fn close_with_error(&mut self, err: Error) -> Bytes {
        self.verdict.fail(
            breaker_status(&err),
            crate::error::retry_after_secs(&err).map(Duration::from_secs),
        );
        self.terminal_error = Some((err.status(), err.to_string()));
        self.terminal_refusal = err.refusal();
        let tail = match self.flush_stream_tail_mode(true) {
            Ok(tail) => tail,
            Err(e) => return Bytes::from(error_frame(self.inbound, &e)),
        };
        let frame = Bytes::from(error_frame(self.inbound, &err));
        tail.map_or(frame.clone(), |bytes| join(Some(bytes), frame))
    }

    fn hang_up(&mut self) {
        self.incoming = Box::pin(futures_util::stream::empty());
    }
}

fn record_stream_redaction(report: &crate::redaction::RedactionReport) {
    if report.redacted {
        crate::metrics::pii_redacted(crate::metrics::RedactStage::Stream, report);
        tracing::debug!(stage = "stream", %report, "pii redacted from stream delta");
    }
}

fn suffix_chars(text: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let mut chars: Vec<char> = text.chars().rev().take(n).collect();
    chars.reverse();
    chars.into_iter().collect()
}

fn join(acc: Option<Bytes>, next: Bytes) -> Bytes {
    match acc {
        None => next,
        Some(acc) => {
            let mut joined = Vec::with_capacity(acc.len() + next.len());
            joined.extend_from_slice(&acc);
            joined.extend_from_slice(&next);
            Bytes::from(joined)
        }
    }
}

impl Stream for Wire {
    type Item = Bytes;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        let this = &mut *self;
        loop {
            if this.finished || this.failed {
                return Poll::Ready(None);
            }
            match this.incoming.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => match this.decoder.push(&chunk) {
                    Ok(events) => {
                        if let Some(out) = this.drain_events(events) {
                            return Poll::Ready(Some(out));
                        }
                    }
                    Err(e) => {
                        this.failed = true;
                        let frame = this.close_with_error(e);
                        return Poll::Ready(Some(frame));
                    }
                },
                Poll::Ready(Some(Err(e))) => {
                    this.failed = true;
                    let frame = this.close_with_error(e);
                    return Poll::Ready(Some(frame));
                }
                Poll::Ready(None) => {
                    this.finished = true;
                    return match this.decoder.finish() {
                        Ok(events) => {
                            this.verdict.ok();
                            Poll::Ready(this.drain_events(events))
                        }
                        Err(e) => {
                            this.failed = true;
                            Poll::Ready(Some(this.close_with_error(e)))
                        }
                    };
                }
            }
        }
    }
}

struct PendingExactCacheWrite {
    mode: CacheMode,
    hash: String,
    ttl_secs: u64,
    max_entries: usize,
}

enum PendingSemanticEmbedding {
    Ready(Vec<u8>),
    Compute {
        team_id: Option<Uuid>,
        prompt: String,
        timeout_ms: u64,
    },
}

struct PendingSemanticCacheWrite {
    mode: CacheMode,
    prompt_hash: String,
    embedding_model: String,
    provider: String,
    model: String,
    scope_key: String,
    constraint_hash: String,
    embedding: PendingSemanticEmbedding,
    ttl_secs: u64,
    max_entries: usize,
}

struct PendingCacheWrite {
    exact: Option<PendingExactCacheWrite>,
    semantic: Option<PendingSemanticCacheWrite>,
}

#[allow(clippy::too_many_arguments)]
fn build_pending_cache_write(
    config: &crate::config::Config,
    attempt: &Attempt<'_>,
    served: &Candidate,
    served_dialect: Dialect,
    exact_cache_key: Option<&CacheKey>,
    primary_cache_key: Option<&CacheKey>,
    constraint_hash: Option<&str>,
    scope_key: &str,
    team_id: Option<Uuid>,
    semantic_lookup: SemanticLookup,
) -> Option<PendingCacheWrite> {
    let exact = if config.cache != CacheMode::Off {
        resolve_exact_cache_hash(attempt, served, exact_cache_key, scope_key).map(|hash| {
            PendingExactCacheWrite {
                mode: config.cache,
                hash,
                ttl_secs: config.cache_ttl_secs,
                max_entries: config.cache_max_entries,
            }
        })
    } else {
        None
    };
    let semantic = if config.semantic_cache != CacheMode::Off {
        match (
            primary_cache_key,
            config.semantic_embedding_model.as_deref(),
            constraint_hash,
        ) {
            (Some(key), Some(embedding_model), Some(constraint_hash))
                if served.provider == key.provider
                    && served.model == key.model
                    && served_dialect == key.dialect =>
            {
                let pair = match semantic_lookup {
                    SemanticLookup::Embedded {
                        vector,
                        prompt_hash,
                    } => Some((
                        prompt_hash,
                        PendingSemanticEmbedding::Ready(crate::semantic::encode_embedding(&vector)),
                    )),
                    SemanticLookup::Skipped => {
                        let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
                        let prompt_hash = crate::semantic::prompt_hash(&prompt);
                        Some((
                            prompt_hash,
                            PendingSemanticEmbedding::Compute {
                                team_id,
                                prompt,
                                timeout_ms: config.semantic_embedding_timeout_ms,
                            },
                        ))
                    }
                    SemanticLookup::Failed => None,
                };
                pair.map(|(prompt_hash, embedding)| PendingSemanticCacheWrite {
                    mode: config.semantic_cache,
                    prompt_hash,
                    embedding_model: embedding_model.to_string(),
                    provider: served.provider.clone(),
                    model: served.model.clone(),
                    scope_key: scope_key.to_string(),
                    constraint_hash: constraint_hash.to_string(),
                    embedding,
                    ttl_secs: config.semantic_cache_ttl_secs,
                    max_entries: config.semantic_cache_max_entries,
                })
            }
            _ => None,
        }
    } else {
        None
    };
    if exact.is_some() || semantic.is_some() {
        Some(PendingCacheWrite { exact, semantic })
    } else {
        None
    }
}

fn spawn_cache_write(state: Arc<AppState>, cache_write: PendingCacheWrite, response: ChatResponse) {
    tokio::spawn(async move {
        let now = crate::now_unix();
        if let Some(exact) = cache_write.exact {
            match encode_cached_response(&response) {
                Ok(envelope) => {
                    let expires_at = now.saturating_add(exact.ttl_secs as i64);
                    let write_res = match exact.mode {
                        CacheMode::Sqlite => {
                            state
                                .store
                                .cache_put(
                                    &exact.hash,
                                    &envelope,
                                    now,
                                    expires_at,
                                    exact.max_entries,
                                )
                                .await
                        }
                        CacheMode::Redis => match state.redis() {
                            Some(redis) => {
                                redis
                                    .cache_put(&exact.hash, &envelope, exact.ttl_secs)
                                    .await
                            }
                            None => Ok(()),
                        },
                        CacheMode::Off => Ok(()),
                    };
                    if let Err(e) = write_res {
                        tracing::warn!(error = %e, "response cache write failed");
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "response cache serialization failed");
                }
            }
        }
        if let Some(semantic) = cache_write.semantic {
            let embedding = match semantic.embedding {
                PendingSemanticEmbedding::Ready(bytes) => Some(bytes),
                PendingSemanticEmbedding::Compute {
                    team_id,
                    prompt,
                    timeout_ms,
                } => match embed_text_with_timeout(
                    &state,
                    team_id,
                    &semantic.embedding_model,
                    &prompt,
                    timeout_ms,
                )
                .await
                {
                    Ok(vector) => Some(crate::semantic::encode_embedding(&vector)),
                    Err(e) => {
                        tracing::warn!(
                            status = e.status(),
                            error = %e,
                            "semantic cache population embedding failed"
                        );
                        None
                    }
                },
            };
            if let Some(embedding) = embedding {
                match serde_json::to_string(&response) {
                    Ok(canonical_body) => {
                        let now = crate::now_unix();
                        let entry = rrouter_store::SemanticCacheEntry {
                            prompt_hash: semantic.prompt_hash,
                            embedding_model: semantic.embedding_model,
                            provider: semantic.provider,
                            model: semantic.model,
                            scope_key: semantic.scope_key,
                            constraint_hash: semantic.constraint_hash,
                            body_format: rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL.to_string(),
                            embedding,
                            body: canonical_body,
                            created_at: now,
                            expires_at: now.saturating_add(semantic.ttl_secs as i64),
                        };
                        let write_res = match semantic.mode {
                            CacheMode::Sqlite => {
                                state
                                    .store
                                    .semantic_cache_put(&entry, semantic.max_entries)
                                    .await
                            }
                            CacheMode::Redis => match state.redis() {
                                Some(redis) => {
                                    redis
                                        .semantic_cache_put(
                                            &entry,
                                            semantic.ttl_secs,
                                            semantic.max_entries,
                                        )
                                        .await
                                }
                                None => Ok(()),
                            },
                            CacheMode::Off => Ok(()),
                        };
                        if let Err(e) = write_res {
                            tracing::warn!(error = %e, "semantic cache write failed");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "semantic cache canonical serialization failed"
                        );
                    }
                }
            }
        }
    });
}

struct PendingRecord {
    recorded: Arc<AtomicBool>,
    state: Arc<AppState>,
    candidate: Candidate,
    model: String,
    resolved_ref: Option<String>,
    route_trail: Option<String>,
    started: Instant,
    upstream_ms: u32,
    key: Option<Uuid>,
    track_tpm: bool,
    request_id: Uuid,
    trace_id: String,
    meta: RequestMeta,
    _permit: Option<crate::state::SlotGuard>,
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
    cache_write: Option<PendingCacheWrite>,
}

struct ResponseStream {
    inner: Wire,
    pending: Option<PendingRecord>,
    bytes_out: u64,
}

impl ResponseStream {
    fn commit(&mut self, completed: bool) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        pending.recorded.store(true, Ordering::Release);
        let usage = self.inner.usage;
        let mut tokens = usage.unwrap_or_default();
        if usage.is_none() && !completed {
            tokens.output_tokens = (self.bytes_out / 4).min(u64::from(u32::MAX)) as u32;
        }
        let ttft = self
            .inner
            .first_output
            .map(|at| at.saturating_duration_since(pending.started));
        if let Some(refusal) = self.inner.terminal_refusal {
            self.inner.hang_up();
            let detail = self
                .inner
                .terminal_error
                .as_ref()
                .map(|(_, message)| message.as_str())
                .unwrap_or_default();
            if let Some(conn_id) =
                rrouter_router::free_mode::logged_connection_id(pending.candidate.connection)
            {
                record_account_refusal(&pending.state, conn_id, refusal, detail);
            }
        }
        let (status, error) = match self.inner.blocked.as_deref() {
            Some(message) => (403, Some(message)),
            None => match self.inner.terminal_error.as_ref() {
                Some((status, message)) => (*status, Some(message.as_str())),
                None if !completed => (
                    CLIENT_CLOSED,
                    Some("client closed the connection before the stream completed"),
                ),
                None => (200, None),
            },
        };
        let accumulator = self.inner.accumulator.take();
        let cache_write = pending.cache_write.take();
        if completed
            && status == 200
            && self.inner.blocked.is_none()
            && self.inner.terminal_error.is_none()
            && !self.inner.failed
            && !cache_exempt(&pending.candidate.provider)
        {
            if let (Some(cache_write), Some(accumulator)) = (cache_write, accumulator) {
                match accumulator.into_cached_response() {
                    Ok(Some(response)) => {
                        spawn_cache_write(Arc::clone(&pending.state), cache_write, response);
                    }
                    Ok(None) => {
                        tracing::debug!(
                            provider = %pending.candidate.provider,
                            "streaming response exceeded cache capture byte limit; skipping cache write"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "streaming response assembly failed; skipping cache write");
                    }
                }
            }
        }
        record_once(
            &pending.state,
            Recorded {
                candidate: &pending.candidate,
                model: &pending.model,
                resolved_ref: pending.resolved_ref.clone(),
                route_trail: pending.route_trail.clone(),
                endpoint: endpoint_of(self.inner.inbound),
                usage: tokens,
                key: pending.key,
                track_tpm: pending.track_tpm,
                request_id: pending.request_id,
                trace_id: &pending.trace_id,
                meta: pending.meta.clone(),
                finish_reason: self.inner.finish.map(|f| f.openai()),
                started: pending.started,
                upstream_ms: pending.upstream_ms,
                ttft,
                streamed: true,
                status,
                error,
                budget_hold: pending.budget_hold,
            },
        );
        if !completed {
            tracing::debug!(
                provider = %pending.candidate.provider,
                usage_known = usage.is_some(),
                "client disconnected mid-stream"
            );
        }
    }
}

impl Stream for ResponseStream {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(bytes)) => {
                self.bytes_out = self.bytes_out.saturating_add(bytes.len() as u64);
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        };
        if matches!(polled, Poll::Ready(None)) {
            self.commit(true);
        }
        polled
    }
}

impl Drop for ResponseStream {
    fn drop(&mut self) {
        self.commit(false);
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_response(
    inbound: Dialect,
    pending: PendingRecord,
    open: StreamRoute,
    bytes: ByteStream,
    verdict: rrouter_router::StreamVerdict,
    guardrails: Option<Guardrails>,
    redact_pii: bool,
    cache_capture_limit: Option<usize>,
) -> Response {
    let wire = Wire::new(
        inbound,
        open.upstream,
        &open.client_model,
        bytes,
        guardrails,
        redact_pii,
        verdict,
        cache_capture_limit,
    );
    let stream = ResponseStream {
        inner: wire,
        pending: Some(pending),
        bytes_out: 0,
    };
    let mut resp = Response::new(Body::from_stream(stream));
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

fn endpoint_of(dialect: Dialect) -> &'static str {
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
struct RequestMeta {
    requested_model: Option<String>,
    reasoning_effort: Option<String>,
    service_tier: Option<String>,
    session_id: Option<String>,
    end_user: Option<String>,
    tag: Option<String>,
    fallback_reason: Option<String>,
}

#[derive(Clone)]
struct Recorded<'a> {
    candidate: &'a Candidate,
    model: &'a str,
    resolved_ref: Option<String>,
    route_trail: Option<String>,
    endpoint: &'static str,
    usage: Usage,
    key: Option<Uuid>,
    track_tpm: bool,
    request_id: Uuid,
    trace_id: &'a str,
    meta: RequestMeta,
    finish_reason: Option<&'static str>,
    started: Instant,
    upstream_ms: u32,
    ttft: Option<std::time::Duration>,
    streamed: bool,
    status: u16,
    error: Option<&'a str>,
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
}

fn record_once(state: &AppState, r: Recorded<'_>) {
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

#[derive(Debug, Clone)]
enum PostStop {
    Blocked(String),
    Unavailable(String),
}

impl PostStop {
    fn status(&self) -> u16 {
        match self {
            Self::Blocked(_) => 400,
            Self::Unavailable(_) => 503,
        }
    }

    fn note(&self) -> &'static str {
        match self {
            Self::Blocked(_) => "guardrail blocked the completion",
            Self::Unavailable(_) => "the external guardrail was unavailable",
        }
    }

    fn response(&self, inbound: Dialect) -> Response {
        match self {
            Self::Blocked(reason) => guardrail_blocked_response(inbound, reason),
            Self::Unavailable(detail) => guardrail_unavailable_response(inbound, detail),
        }
    }
}

async fn external_post_check(
    http: &reqwest::Client,
    cfg: &crate::guardrail::Config,
    response: &mut ChatResponse,
    call: crate::guardrail::Call<'_>,
) -> Option<PostStop> {
    match crate::guardrail::post(http, cfg, call, &response_text(response)).await {
        Verdict::Allow => None,
        Verdict::Redact { payload } => {
            if let Some(text) = payload.as_str() {
                replace_completion_text(response, text.to_string());
            }
            None
        }
        Verdict::Block { reason } => Some(PostStop::Blocked(reason)),
        Verdict::Unavailable { detail } => Some(PostStop::Unavailable(detail)),
    }
}

fn replace_completion_text(response: &mut ChatResponse, text: String) {
    let mut pending = Some(text);
    response.parts.retain_mut(|part| {
        if let Part::Text(slot) = part {
            match pending.take() {
                Some(next) => {
                    *slot = next;
                    true
                }
                None => false,
            }
        } else {
            true
        }
    });
    if let Some(text) = pending {
        response.parts.insert(0, Part::Text(text));
    }
}

fn replace_messages(body: &mut Value, messages: Value) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    let key = if object.contains_key("messages") {
        "messages"
    } else if object.contains_key("input") {
        "input"
    } else {
        "messages"
    };
    object.insert(key.to_string(), messages);
}

fn guardrail_error_response(
    inbound: Dialect,
    status: StatusCode,
    message: &str,
    code: &'static str,
) -> Response {
    let error = serde_json::json!({
        "message": message,
        "type": "guardrail_blocked",
        "code": code,
    });
    let body = match inbound {
        Dialect::AnthropicMessages => serde_json::json!({"type": "error", "error": error}),
        _ => serde_json::json!({"error": error}),
    };
    (status, axum::Json(body)).into_response()
}

fn guardrail_blocked_response(inbound: Dialect, reason: &str) -> Response {
    guardrail_error_response(
        inbound,
        StatusCode::BAD_REQUEST,
        reason,
        "guardrail_blocked",
    )
}

fn guardrail_unavailable_response(inbound: Dialect, detail: &str) -> Response {
    let message = format!("the external guardrail could not be reached: {detail}");
    guardrail_error_response(
        inbound,
        StatusCode::SERVICE_UNAVAILABLE,
        &message,
        "guardrail_unavailable",
    )
}

fn guard_output(
    state: &AppState,
    policy: &Guardrails,
    text: &str,
    recorded: &Recorded<'_>,
) -> Result<()> {
    let Some(term) = policy.hit(text) else {
        return Ok(());
    };
    crate::metrics::guardrail_blocked(Stage::Output);
    let message = format!("the response contains the blocked term {term:?}");
    record_once(
        state,
        Recorded {
            status: 403,
            error: Some(&message),
            ..recorded.clone()
        },
    );
    Err(Error::Forbidden {
        code: "output_blocked",
        message,
    })
}

fn response_text(response: &ChatResponse) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for part in &response.parts {
        match part {
            Part::Text(text) => segments.push(text),
            Part::Reasoning { text, .. } => segments.push(text),
            _ => {}
        }
    }
    segments.join("\n")
}

fn spawn_record(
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

async fn embed_text_with_timeout(
    state: &Arc<AppState>,
    team_id: Option<Uuid>,
    model_ref: &str,
    text: &str,
    timeout_ms: u64,
) -> Result<Vec<f32>> {
    match tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        embed_text(state, team_id, model_ref, text),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err(Error::Upstream {
            provider: model_ref
                .split_once('/')
                .map(|(p, _)| p)
                .unwrap_or("embedding")
                .to_string(),
            status: 504,
            body: format!("semantic cache embedding timed out after {timeout_ms}ms"),
            payload: None,
        }),
    }
}

async fn embed_text(
    state: &Arc<AppState>,
    team_id: Option<Uuid>,
    model_ref: &str,
    text: &str,
) -> Result<Vec<f32>> {
    let config = state.config.load();
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: model_ref,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: None,
                allowed_models: None,
                team_id,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await?;
    let dispatcher =
        rrouter_router::Dispatcher::with_shared_breaker(state.dispatcher.breaker_arc())
            .with_max_attempts(1)
            .with_hedge(None)
            .with_retry_policy(rrouter_router::dispatch::RetryPolicy {
                attempts: 0,
                ..rrouter_router::dispatch::RetryPolicy::default()
            });
    let state = Arc::clone(state);
    let text = text.to_string();
    let outcome = dispatcher
        .run(&plan, move |candidate| {
            let state = Arc::clone(&state);
            let text = text.clone();
            async move { send_embedding_once(&state, candidate, &text).await }
        })
        .await?;
    outcome.result
}

async fn send_embedding_once(
    state: &AppState,
    candidate: Candidate,
    text: &str,
) -> Result<Vec<f32>> {
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    if !matches!(
        spec.default_dialect,
        Dialect::OpenAiChat | Dialect::OpenAiEmbeddings
    ) {
        return Err(Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("{} has no embeddings endpoint", candidate.provider),
        });
    }
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, candidate.connection, |creds| {
            state.http_for(creds)
        })
        .await?;
    if !custom_base_present(state, &candidate.provider, &creds) {
        return Err(Error::Unauthorized(format!(
            "provider {} needs an account base URL",
            candidate.provider
        )));
    }
    let url = creds
        .base_url_override
        .clone()
        .map(|base| rewrite_embeddings(&base, spec.base_url))
        .unwrap_or_else(|| embeddings_url(spec.base_url));
    let outbound = request_headers(spec, &creds)?;
    let body = serde_json::json!({ "model": candidate.model, "input": text });
    let resp = state
        .http_for(&creds)?
        .post(&url)
        .headers(outbound)
        .json(&body)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    let status = resp.status();
    let bytes = read_capped(resp, body_caps(state).0).await?;
    if !status.is_success() {
        return Err(Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: String::from_utf8_lossy(&bytes).chars().take(512).collect(),
            payload: None,
        });
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    let vector = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("embedding"))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: "embedding response carried no vector".to_string(),
            payload: None,
        })?;
    let mut out = Vec::with_capacity(vector.len());
    for item in vector {
        let Some(number) = item.as_f64() else {
            return Err(Error::Upstream {
                provider: candidate.provider.clone(),
                status: status.as_u16(),
                body: "embedding vector is not numeric".to_string(),
                payload: None,
            });
        };
        out.push(number as f32);
    }
    if out.is_empty() {
        return Err(Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: "empty embedding vector".to_string(),
            payload: None,
        });
    }
    Ok(out)
}

async fn embeddings_inner(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    trace: &RequestTrace,
    caller: Caller,
) -> Result<Response> {
    let mut body: Value = serde_json::from_slice(raw)?;
    let mut rewritten = None;
    if body.get("model").is_none() {
        if let Some(default) =
            crate::settings::capability_default(crate::settings::CapabilityDefault::Embeddings)
        {
            if let Some(object) = body.as_object_mut() {
                object.insert("model".to_string(), Value::String(default));
                rewritten = Some(serde_json::to_vec(&body)?);
            }
        }
    }
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing model".into()))?
        .to_string();
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    admit_or_explain(state, &caller, &model, trace).await?;
    let policy = provider_policy(&body, headers)?;
    let config = state.config.load();
    let canary_seed = canary_seed_for(trace, None);
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start: None,
                default_group: caller.default_group(),
            },
        )
        .await?;
    trace.label_plan(&plan);
    let candidate = plan
        .candidates
        .first()
        .ok_or_else(|| Error::NoRoute {
            model: model.clone(),
            detail: "no candidates".into(),
        })?
        .clone();
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    if !matches!(
        spec.default_dialect,
        Dialect::OpenAiChat | Dialect::OpenAiEmbeddings
    ) {
        return Ok(not_implemented(
            Dialect::OpenAiEmbeddings,
            "embeddings for this provider",
        ));
    }
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, candidate.connection, |creds| {
            state.http_for(creds)
        })
        .await?;
    if !custom_base_present(state, &candidate.provider, &creds) {
        return Err(Error::Unauthorized(format!(
            "provider {} needs an account base URL",
            candidate.provider
        )));
    }
    let url = creds
        .base_url_override
        .clone()
        .map(|base| rewrite_embeddings(&base, spec.base_url))
        .unwrap_or_else(|| embeddings_url(spec.base_url));
    let (number, started) = trace.next_attempt();
    let child = trace.trace.child(&mut crate::telemetry::RandomIds);
    let attempt_trace = AttemptTrace {
        context: child.clone(),
        tracestate: trace.tracestate.clone(),
    };
    let mut outbound = request_headers(spec, &creds)?;
    inject_trace_headers(&mut outbound, &attempt_trace);
    let sent = state
        .http_for(&creds)?
        .post(&url)
        .headers(outbound)
        .body(rewritten.unwrap_or_else(|| raw.to_vec()))
        .timeout(state.request_timeout())
        .send()
        .await;
    let resp = match sent {
        Ok(resp) => {
            trace.attempted(
                state,
                &candidate,
                &child,
                number,
                started,
                resp.status().as_u16(),
                None,
            );
            resp
        }
        Err(e) => {
            let err = transport_error(e);
            trace.attempted(
                state,
                &candidate,
                &child,
                number,
                started,
                attempt_status(&err),
                Some(err.to_string()),
            );
            return Err(err);
        }
    };
    let status = resp.status();
    let content_type = resp.headers().get(header::CONTENT_TYPE).cloned();
    let bytes = read_capped(resp, body_caps(state).0).await?;
    if status.is_success() {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            record_once(
                state,
                Recorded {
                    candidate: &candidate,
                    model: &model,
                    resolved_ref: None,
                    route_trail: None,
                    endpoint: "/v1/embeddings",
                    usage: embedding_usage(&value),
                    key: caller.key_id(),
                    track_tpm: caller.tracks_tpm(),
                    request_id: trace.request_id,
                    trace_id: trace.trace_id(),
                    meta: trace.meta(),
                    finish_reason: None,
                    started,
                    upstream_ms: 0,
                    ttft: None,
                    streamed: false,
                    status: 200,
                    error: None,
                    budget_hold: trace.take_budget_hold(),
                },
            );
        }
    }
    let mut out = Response::new(Body::from(bytes));
    *out.status_mut() = status;
    if let Some(ct) = content_type {
        out.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    Ok(out)
}

fn embedding_usage(value: &Value) -> Usage {
    Usage {
        input_tokens: value
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        ..Usage::default()
    }
}

fn rewrite_embeddings(base: &str, native_chat_url: &str) -> String {
    let rewritten = embeddings_url(native_chat_url);
    rewrite_base(&rewritten, base)
}

fn embeddings_url(base_url: &str) -> String {
    base_url
        .strip_suffix("/chat/completions")
        .map(|prefix| format!("{prefix}/embeddings"))
        .unwrap_or_else(|| format!("{base_url}/embeddings"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ruleset(json: &str) -> rrouter_router::RuleSet {
        serde_json::from_str::<rrouter_router::rules::RuleFile>(json)
            .expect("rule file")
            .into_set()
            .expect("rules")
    }

    #[test]
    fn a_rule_rewrites_the_model_and_can_replace_the_provider_order() {
        let body = serde_json::json!({"model": "gpt-4.1", "messages": []});
        let set = ruleset(
            r#"{"rules":[
                {"id":"block","match":{"header":{"name":"x-tier","value":"blocked"}},"action":{"reject":"not served"}}
            ]}"#,
        );
        let mut model = "gpt-4.1".to_string();
        let mut policy = None;
        let mut headers = HeaderMap::new();
        headers.insert("x-tier", HeaderValue::from_static("blocked"));
        let err = apply_rules(
            &set,
            &mut model,
            &mut policy,
            None,
            None,
            Some(&headers),
            &body,
        )
        .expect_err("blocked tier");
        assert!(err.to_string().contains("not served"), "{err}");

        let set = ruleset(
            r#"{"rules":[{"id":"cheap","match":{"model":"gpt-4*"},"action":{"route":"openai/gpt-4.1-mini"}}]}"#,
        );
        let mut model = "gpt-4.1".to_string();
        let mut policy = None;
        apply_rules(&set, &mut model, &mut policy, None, None, None, &body).expect("route");
        assert_eq!(model, "openai/gpt-4.1-mini");
        assert!(policy.is_none());

        let set = ruleset(
            r#"{"rules":[{"id":"order","match":{"model":"openai/gpt-4.1-mini"},"action":{"providers":["github","openai"]}}]}"#,
        );
        apply_rules(&set, &mut model, &mut policy, None, None, None, &body).expect("order");
        assert_eq!(model, "openai/gpt-4.1-mini");
        assert_eq!(
            policy.as_ref().map(|policy| policy.order.clone()),
            Some(vec!["github".to_string(), "openai".to_string()])
        );
    }

    #[test]
    fn published_efforts_rewrite_the_outbound_effort_on_both_openai_wires() {
        let efforts = crate::models_registry::PublishedEfforts {
            supported: vec!["xhigh".into(), "high".into(), "low".into(), "none".into()],
            mandatory: false,
        };
        let asked = |effort: &str| rrouter_core::Reasoning {
            effort: Some(effort.to_string()),
            ..Default::default()
        };
        let mut chat = serde_json::json!({"reasoning_effort": "high"});
        apply_published_effort(Dialect::OpenAiChat, &mut chat, &asked("max"), &efforts);
        assert_eq!(chat["reasoning_effort"], "xhigh");
        let mut responses = serde_json::json!({"reasoning": {"effort": "high"}});
        apply_published_effort(
            Dialect::OpenAiResponses,
            &mut responses,
            &asked("xhigh"),
            &efforts,
        );
        assert_eq!(responses["reasoning"]["effort"], "xhigh");
        let mut bare = serde_json::json!({"model": "m"});
        apply_published_effort(Dialect::OpenAiChat, &mut bare, &asked("max"), &efforts);
        assert_eq!(bare, serde_json::json!({"model": "m"}));
    }

    fn spec_with_api_version() -> ProviderSpec {
        ProviderSpec {
            id: "acme",
            display: "Acme AI",
            kind: rrouter_auth::registry::ProviderKind::ApiKey,
            base_url: "https://api.acme.ai/v1/chat/completions",
            base_url_requires_override: false,
            responses_url: None,
            models_url: None,
            messages_url: None,
            images_url: None,
            audio_speech_url: None,
            audio_transcriptions_url: None,
            audio_voices_url: None,
            default_dialect: Dialect::OpenAiChat,
            auth: rrouter_auth::registry::AuthStyle::Bearer,
            extra_headers: &[],
            auth_header: "",
            query: &[("api-version", "2024-10-21")],
            max_tokens_key: rrouter_translate::MaxTokensKey::MaxTokens,
            passthrough_headers: &[],
            default_max_tokens: None,
            refresh: None,
            profile_url: None,
            login: None,
            stream_only: false,
        }
    }

    #[test]
    fn claude_thinking_drops_sampling_controls() {
        let mut body = serde_json::json!({
            "thinking": {"type": "enabled"},
            "temperature": 0.2,
            "top_p": 0.9,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut body);
        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());

        let mut disabled = serde_json::json!({
            "thinking": {"type": "disabled"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut disabled);
        assert_eq!(disabled["temperature"], 0.2);

        let mut effort = serde_json::json!({
            "output_config": {"effort": "high"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut effort);
        assert!(effort.get("temperature").is_none());
    }

    #[test]
    fn terminal_stream_error_is_recorded_for_usage() {
        let incoming: ByteStream = Box::pin(futures_util::stream::empty());
        let mut wire = Wire::new(
            Dialect::OpenAiChat,
            Dialect::OpenAiChat,
            "mock-model",
            incoming,
            None,
            false,
            rrouter_router::StreamVerdict::default(),
            None,
        );
        let frame = wire.close_with_error(Error::Translation("bad stream".into()));
        assert!(String::from_utf8_lossy(&frame).contains("bad stream"));
        let (status, message) = wire.terminal_error.as_ref().expect("terminal error");
        assert_eq!(*status, 400);
        assert!(message.contains("bad stream"));
    }

    #[test]
    fn endpoint_appends_a_manifest_declared_query_parameter() {
        let (url, dialect) = endpoint(&spec_with_api_version(), None, Dialect::OpenAiChat);
        assert_eq!(dialect, Dialect::OpenAiChat);
        assert!(
            url.ends_with("chat/completions?api-version=2024-10-21"),
            "{url}"
        );
    }

    #[test]
    fn endpoint_keeps_a_query_the_connection_already_sets() {
        let (url, _) = endpoint(
            &spec_with_api_version(),
            Some("http://127.0.0.1:9?api-version=preview"),
            Dialect::OpenAiChat,
        );
        assert!(url.contains("api-version=preview"), "{url}");
        assert_eq!(url.matches("api-version").count(), 1, "{url}");
        assert!(
            url.starts_with("http://127.0.0.1:9/v1/chat/completions"),
            "{url}"
        );
    }

    #[test]
    fn azure_declares_no_query_parameter() {
        let spec = rrouter_auth::get("azure").expect("azure manifest");
        assert!(spec.query.is_empty(), "the GA surface needs no api-version");
        let (url, _) = endpoint(spec, None, Dialect::OpenAiChat);
        assert!(!url.contains("api-version"), "{url}");
    }

    #[test]
    fn embeddings_url_rewrites_chat_suffix() {
        assert_eq!(
            embeddings_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/embeddings"
        );
        assert_eq!(
            embeddings_url("http://localhost:1234"),
            "http://localhost:1234/embeddings"
        );
    }

    #[test]
    fn override_moves_origin_but_keeps_native_path() {
        assert_eq!(
            rewrite_base(
                "https://api.openai.com/v1/chat/completions",
                "http://127.0.0.1:9/"
            ),
            "http://127.0.0.1:9/v1/chat/completions"
        );
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn reassemble_keeps_a_thinking_signature_and_opaque_blocks() {
        let body = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":3}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"step one\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig-abc\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"server_tool_use\",\"id\":\"srv1\",\"name\":\"web_search\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"q\\\":\\\"x\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let open = StreamRoute {
            upstream: Dialect::AnthropicMessages,
            client_model: "claude-sonnet-4-5".to_string(),
        };
        let verdict = rrouter_router::StreamVerdict::default();
        let mut bytes: ByteStream = Box::pin(futures_util::stream::once(async move {
            Ok(bytes::Bytes::from_static(body.as_bytes()))
        }));

        let assembled = reassemble(&open, &mut bytes, &verdict)
            .await
            .expect("reassembly");

        let reasoning = assembled
            .parts
            .iter()
            .find_map(|part| match part {
                Part::Reasoning { signature, .. } => Some(signature.clone()),
                _ => None,
            })
            .expect("a reasoning part");
        assert_eq!(reasoning.as_deref(), Some("sig-abc"));

        let opaque = assembled
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Opaque(block) => Some(block.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            opaque.len(),
            1,
            "the server_tool_use block must survive: {opaque:?}"
        );
        assert_eq!(opaque[0]["type"], "server_tool_use");
    }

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

        let response = trace.respond(Instant::now(), Response::new(Body::empty()));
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

    #[test]
    fn provider_object_is_stripped_from_the_upstream_body() {
        let raw = serde_json::json!({
            "model": "client/name",
            "provider": {"order": ["openai"], "zdr": true},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let kept = same_dialect_body(Dialect::OpenAiChat, &raw, "gpt-4.1", false, false);
        assert!(kept.get("provider").is_some());
        let stripped = same_dialect_body(Dialect::OpenAiChat, &raw, "gpt-4.1", false, true);
        assert!(stripped.get("provider").is_none());
        assert_eq!(stripped["model"], "gpt-4.1");
        assert_eq!(stripped["messages"][0]["content"], "hi");
        assert!(raw.get("provider").is_some());
    }

    #[test]
    fn outbound_headers_forward_only_declared_client_headers() {
        let spec = rrouter_auth::get("claude").expect("claude");
        let creds = Credentials {
            access_token: Some("gw-token".into()),
            ..Credentials::default()
        };
        let mut client = HeaderMap::new();
        client.insert("anthropic-beta", HeaderValue::from_static("client-flag"));
        client.insert("openai-beta", HeaderValue::from_static("assistants=v2"));
        client.insert("authorization", HeaderValue::from_static("Bearer CLIENT"));

        let headers = outbound_headers(spec, &creds, Some(&client)).expect("headers");
        let beta = headers
            .get("anthropic-beta")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(beta.contains("client-flag"), "beta was {beta:?}");
        assert!(beta.contains("oauth-2025-04-20"), "beta was {beta:?}");
        assert!(
            headers.get("openai-beta").is_none(),
            "claude declares only anthropic-beta"
        );
        assert!(
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("gw-token") && !v.contains("CLIENT")),
            "the client's authorization must never replace the gateway's"
        );
    }

    #[test]
    fn request_policy_reads_headers_and_body() {
        let mut headers = HeaderMap::new();
        headers.insert("x-rrouter-data-policy", HeaderValue::from_static("deny"));
        let body = serde_json::json!({"provider": {"only": ["anthropic"]}});
        let policy = provider_policy(&body, &headers)
            .expect("policy")
            .expect("some");
        assert_eq!(policy.only, ["anthropic"]);
        assert!(matches!(
            policy.data_collection,
            Some(rrouter_router::DataCollection::Deny)
        ));
        assert!(provider_policy(&serde_json::json!({}), &HeaderMap::new())
            .expect("policy")
            .is_none());
    }

    #[test]
    fn malformed_request_policy_is_a_bad_request() {
        let body = serde_json::json!({"provider": {"allow_fallbacks": "sometimes"}});
        let err = provider_policy(&body, &HeaderMap::new()).expect_err("bad value");
        assert_eq!(err.status(), 400);
    }

    #[test]
    fn google_cca_requires_a_project_and_sends_its_own_headers() {
        let mut creds = Credentials {
            access_token: Some("antigravity-token".into()),
            ..Credentials::default()
        };
        let err = cca_project(&creds).expect_err("no project");
        assert_eq!(err.status(), 400);
        assert!(err.to_string().contains("project_id"), "{err}");

        creds
            .extra
            .insert("project_id".into(), Value::from("  proj-1  "));
        assert_eq!(cca_project(&creds).expect("project"), "proj-1");

        let spec = rrouter_auth::get("claude").expect("claude");
        let headers = google_cca_headers(spec, &creds, None).expect("headers");
        assert_eq!(
            headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok()),
            Some(rrouter_translate::google_cca::user_agent())
        );
        assert_eq!(
            headers
                .get("x-goog-api-client")
                .and_then(|value| value.to_str().ok()),
            Some("google-cloud-sdk vscode_cloudshelleditor/0.1")
        );
        assert_eq!(
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer antigravity-token")
        );
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
    }

    #[test]
    fn capture_text_keeps_a_short_body_whole() {
        let (text, truncated) = capture_text(b"{\"prompt\":\"hi\"}", 14);
        assert_eq!(text, "{\"prompt\":\"hi\"}");
        assert!(!truncated);
    }

    #[test]
    fn capture_text_truncates_past_the_cap_with_a_marker() {
        let body = "é".repeat(CAPTURE_CAP);
        let (text, truncated) = capture_text(body.as_bytes(), body.len());
        assert!(truncated);
        assert!(text.starts_with('é'));
        assert!(
            text.ends_with(&format!(
                "[captured body truncated: kept {CAPTURE_CAP} of {} bytes]",
                body.len()
            )),
            "{}",
            &text[text.len() - 80..]
        );
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
    }

    #[test]
    fn capture_headers_redacts_credentials() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-live"),
        );
        headers.insert("x-api-key", HeaderValue::from_static("sk-abc"));
        headers.insert("api-key", HeaderValue::from_static("sk-def"));
        headers.insert(
            "x-edge-key",
            HeaderValue::from_static("Bearer sk-edge-account"),
        );
        headers.insert(header::COOKIE, HeaderValue::from_static("session=secret"));
        headers.insert("x-client-name", HeaderValue::from_static("dashboard"));
        let parsed: Value = serde_json::from_str(&capture_headers(&headers)).expect("json");
        for key in CAPTURE_REDACTED {
            assert_eq!(parsed[*key], "[redacted]", "{key}");
        }
        assert_eq!(parsed["x-client-name"], "dashboard");
        let raw = parsed.to_string();
        for secret in [
            "sk-live",
            "sk-abc",
            "sk-def",
            "sk-edge-account",
            "session=secret",
        ] {
            assert!(!raw.contains(secret), "{secret} leaked into {raw}");
        }
    }

    #[test]
    fn capture_text_keeps_sse_frames_verbatim() {
        let frame = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let (text, truncated) = capture_text(frame, frame.len());
        assert_eq!(text.as_bytes(), frame);
        assert!(!truncated);
    }

    #[test]
    fn capture_text_marks_binary_bodies_instead_of_storing_them() {
        let audio = [0xff, 0xfb, 0x90, 0x00, 0x80];
        let (text, truncated) = capture_text(&audio, audio.len());
        assert_eq!(text, "[binary body: 5 bytes not stored]");
        assert!(!truncated);
    }

    #[test]
    fn fallback_reason_names_only_quota_rate_limit_and_payment() {
        let quota = |code: &'static str| Error::Limited {
            code,
            message: "x".into(),
            retry_after_secs: 0,
        };
        assert_eq!(
            free_fallback_reason(&quota("budget_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("team_budget_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("quota_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("all_candidates_cooling_down")),
            Some("rate_limit")
        );

        let upstream = |status: u16| Error::Upstream {
            provider: "opencode".into(),
            status,
            body: "{}".into(),
            payload: None,
        };
        assert_eq!(free_fallback_reason(&upstream(429)), Some("rate_limit"));
        assert_eq!(
            free_fallback_reason(&upstream(402)),
            Some("payment_required")
        );

        assert_eq!(free_fallback_reason(&upstream(401)), None);
        assert_eq!(free_fallback_reason(&upstream(400)), None);
        assert_eq!(free_fallback_reason(&upstream(500)), None);
        assert_eq!(free_fallback_reason(&quota("rate_limited_by_rpm")), None);
        assert_eq!(
            free_fallback_reason(&Error::Unauthorized("nope".into())),
            None
        );
    }
}

#[cfg(test)]
mod egress_refusal_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::State;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::Router;
    use serde_json::json;

    #[derive(Clone)]
    struct Mocks {
        relay_hits: Arc<AtomicUsize>,
        direct_hits: Arc<AtomicUsize>,
        direct_auth: Arc<Mutex<String>>,
        direct_client: Arc<Mutex<String>>,
    }

    async fn relay_health() -> impl IntoResponse {
        axum::Json(json!({
            "ok": true,
            "runtime": "test",
            "configured": true,
            "keys": true,
            "targets": true,
            "egress": [{ "ip": "203.0.113.99", "colo": "TST" }],
        }))
    }

    async fn relay_chat(State(state): State<Mocks>) -> Response {
        state.relay_hits.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({
                "error": {
                    "type": "edge_relay_unauthorized",
                    "message": "missing or invalid bearer token",
                }
            })),
        )
            .into_response()
    }

    async fn direct_chat(State(state): State<Mocks>, headers: HeaderMap) -> Response {
        state.direct_hits.fetch_add(1, Ordering::SeqCst);
        *state.direct_auth.lock().unwrap_or_else(|e| e.into_inner()) = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        *state
            .direct_client
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = headers
            .get("x-account-client")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        axum::Json(json!({
            "id": "chatcmpl-direct",
            "object": "chat.completion",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "from direct" },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
        }))
        .into_response()
    }

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn relay_refusal_quarantines_the_member_and_retries_direct() {
        let dir = std::env::temp_dir().join(format!("rrouter-egress-unit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let mut config = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        config.data_dir = dir.clone();
        let state = Arc::new(crate::AppState {
            store: Arc::new(rrouter_store::Store::open_in_memory().expect("store")),
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .expect("client"),
            )),
            planner: std::sync::Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("client"),
            config: crate::config::ConfigSnapshot::from(config),
            started: Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: Default::default(),
            envelope_drops: Default::default(),
            providers: std::sync::RwLock::new(Default::default()),
            concurrency: std::sync::RwLock::new(None),
            proxy_clients: Default::default(),
            rtk_watermarks: Default::default(),
            auth: crate::auth::Auth::load(&dir, false),
        });

        let mocks = Mocks {
            relay_hits: Arc::new(AtomicUsize::new(0)),
            direct_hits: Arc::new(AtomicUsize::new(0)),
            direct_auth: Arc::new(Mutex::new(String::new())),
            direct_client: Arc::new(Mutex::new(String::new())),
        };
        let relay = serve(
            Router::new()
                .route("/health", get(relay_health))
                .route("/v1/chat/completions", post(relay_chat))
                .with_state(mocks.clone()),
        )
        .await;
        let direct = serve(
            Router::new()
                .route("/v1/chat/completions", post(direct_chat))
                .with_state(mocks.clone()),
        )
        .await;

        let now = crate::now_unix();
        state
            .egress()
            .apply(
                crate::egress::MemberInput {
                    id: Some("stale-secret".into()),
                    base_url: Some(format!("{relay}/v1")),
                    secret: Some("stale".into()),
                    platforms: Some(vec!["mock".into()]),
                    ..Default::default()
                },
                now,
            )
            .expect("member");
        let probed = state.egress().probe(&state.http, None, now).await;
        assert!(probed[0].health.keys);
        assert!(state.egress().acquire("mock", false, now).is_some());

        let wire = json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let canonical = rrouter_translate::parse_request(Dialect::OpenAiChat, &wire)
            .expect("canonical request");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "mock".to_string(),
            model: "m".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let affinity = affinity_of(&canonical);
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };

        let mut account_defaults = HeaderMap::new();
        account_defaults.insert("x-account-client", HeaderValue::from_static("proxied"));
        let account_http = reqwest::Client::builder()
            .default_headers(account_defaults)
            .build()
            .expect("account client");

        let mut direct_headers = HeaderMap::new();
        direct_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer account-key"),
        );
        direct_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let mut prepared = Prepared {
            urls: vec![format!("{direct}/v1/chat/completions")],
            dialect: Dialect::OpenAiChat,
            headers: direct_headers,
            project: None,
            qoder: None,
            http: account_http,
            egress: None,
            direct: None,
        };
        let attempt_trace = AttemptTrace {
            context: trace.trace.child(&mut crate::telemetry::RandomIds),
            tracestate: None,
        };
        assert_eq!(
            attempt
                .route_via_egress(&candidate, &mut prepared, &attempt_trace, false)
                .as_deref(),
            Some("stale-secret"),
            "the probed, secret-bearing member is leaseable for keyless traffic"
        );
        assert_eq!(
            prepared.urls,
            vec![format!("{relay}/v1/chat/completions")],
            "the send is rewritten to the relay"
        );

        let resp = match attempt
            .post_with_fallback(&candidate, &prepared, &wire, None)
            .await
        {
            Ok(resp) => resp,
            Err(failure) => panic!("the direct replay must answer: {}", failure.error),
        };
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.expect("json");
        assert_eq!(body["choices"][0]["message"]["content"], "from direct");
        assert_eq!(mocks.relay_hits.load(Ordering::SeqCst), 1);
        assert_eq!(mocks.direct_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            mocks
                .direct_auth
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_str(),
            "Bearer account-key",
            "the replay carries the account's own credential"
        );
        assert_eq!(
            mocks
                .direct_client
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_str(),
            "proxied",
            "the replay uses the account's own client (its proxy), not the home one"
        );

        let member = state.egress().get("stale-secret").expect("member");
        assert!(!member.health.keys);
        assert!(member.quarantined_until.is_some());
        assert!(
            state.egress().acquire("mock", false, now).is_none(),
            "the refused member is skipped"
        );
        assert!(
            state
                .dispatcher
                .breaker()
                .is_available(candidate.connection),
            "the account was never charged with the relay's refusal"
        );
    }

    #[test]
    fn affinity_of_uses_only_model_and_prompt_cache_key_when_present() {
        let with_key = |system: Option<&str>, user: &str, cache_key: &str| {
            let mut req = ChatRequest::new("gpt-4.1");
            req.system = system.map(str::to_string);
            req.messages = vec![rrouter_core::Message::text(rrouter_core::Role::User, user)];
            req.extra = Some((
                Dialect::OpenAiChat,
                serde_json::json!({"prompt_cache_key": cache_key}),
            ));
            req
        };

        let a = with_key(Some("timestamp=1"), "first turn", "cache-key-42");
        let b = with_key(Some("timestamp=2"), "edited first turn", "cache-key-42");
        let c = with_key(Some("timestamp=1"), "first turn", "cache-key-99");
        assert_eq!(
            affinity_of(&a),
            affinity_of(&b),
            "same prompt_cache_key must hash identically despite system or message edits"
        );
        assert_ne!(
            affinity_of(&a),
            affinity_of(&c),
            "different prompt_cache_key must produce a different affinity"
        );

        let fallback_a = with_key(Some("sys-a"), "hello", "   ");
        let fallback_b = with_key(Some("sys-b"), "hello", "");
        assert_ne!(
            affinity_of(&fallback_a),
            affinity_of(&fallback_b),
            "empty prompt_cache_key falls back to system and first message"
        );
    }

    #[test]
    fn reported_usage_subtracts_cached_tokens_from_prompt_and_input_counts() {
        let chat = json!({
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 25,
                "prompt_tokens_details": {"cached_tokens": 40},
                "completion_tokens_details": {"reasoning_tokens": 10}
            }
        });
        assert_eq!(
            reported_usage(&chat),
            Some(Usage {
                input_tokens: 60,
                output_tokens: 25,
                cache_read_tokens: 40,
                cache_write_tokens: 0,
                reasoning_tokens: 10,
            })
        );

        let responses = json!({
            "usage": {
                "input_tokens": 15,
                "output_tokens": 5,
                "input_tokens_details": {"cached_tokens": 20}
            }
        });
        assert_eq!(
            reported_usage(&responses),
            Some(Usage {
                input_tokens: 0,
                output_tokens: 5,
                cache_read_tokens: 20,
                cache_write_tokens: 0,
                reasoning_tokens: 0,
            })
        );
    }

    fn test_app_state(mut config: crate::config::Config) -> Arc<crate::AppState> {
        let dir = std::env::temp_dir().join(format!("rrouter-proxy-unit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        config.data_dir = dir.clone();
        Arc::new(crate::AppState {
            store: Arc::new(rrouter_store::Store::open_in_memory().expect("store")),
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .expect("client"),
            )),
            planner: std::sync::Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("client"),
            config: crate::config::ConfigSnapshot::from(config),
            started: Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: Default::default(),
            envelope_drops: Default::default(),
            providers: std::sync::RwLock::new(Default::default()),
            concurrency: std::sync::RwLock::new(None),
            proxy_clients: Default::default(),
            rtk_watermarks: Default::default(),
            auth: crate::auth::Auth::load(&dir, false),
        })
    }

    #[test]
    fn attempt_cache_key_reuses_translated_body_and_preserves_noise_fields() {
        let cfg = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        let state = test_app_state(cfg);
        let wire = json!({
            "model": "gpt-4.1",
            "messages": [{"role": "user", "content": "hello"}],
            "user": "u-123",
            "metadata": {"trace": "t-1"},
            "prompt_cache_key": "pck-1",
            "reasoning_effort": "high"
        });
        let canonical =
            rrouter_translate::parse_request(Dialect::OpenAiChat, &wire).expect("parse");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity: 0,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };

        let key = attempt.cache_key(&candidate, "").expect("cache key");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some(),
            "cache_key should populate cached_outbound"
        );

        let prepared = Prepared {
            urls: vec!["http://localhost/v1/chat/completions".to_string()],
            dialect: key.dialect,
            headers: HeaderMap::new(),
            project: None,
            qoder: None,
            http: reqwest::Client::new(),
            egress: None,
            direct: None,
        };
        let (reused, _) = attempt
            .outbound_dropping(&candidate, &prepared, &[], None)
            .expect("reused outbound");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "outbound_dropping should consume cached_outbound"
        );
        assert_eq!(reused["user"], "u-123");
        assert_eq!(reused["metadata"], json!({"trace": "t-1"}));
        assert_eq!(reused["prompt_cache_key"], "pck-1");

        let _ = attempt.cache_key(&candidate, "").expect("repopulate");
        let mismatched = Prepared {
            dialect: Dialect::OpenAiResponses,
            ..prepared
        };
        let (rebuilt, _) = attempt
            .outbound_dropping(&candidate, &mismatched, &[], None)
            .expect("rebuilt outbound");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some(),
            "dialect mismatch should leave cached_outbound intact and fall back to body_for"
        );
        assert!(rebuilt.get("input").is_some());
    }

    #[test]
    fn build_pending_cache_write_reuses_embedded_prompt_hash() {
        let mut cfg = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        cfg.semantic_cache = CacheMode::Sqlite;
        cfg.semantic_embedding_model = Some("openai/text-embedding-3-small".to_string());
        let state = test_app_state(cfg.clone());
        let wire = json!({
            "model": "gpt-4.1",
            "messages": [{"role": "user", "content": "hello"}]
        });
        let canonical =
            rrouter_translate::parse_request(Dialect::OpenAiChat, &wire).expect("parse");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity: 0,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };
        let key = attempt.cache_key(&candidate, "").expect("cache key");
        let pending = build_pending_cache_write(
            &cfg,
            &attempt,
            &candidate,
            key.dialect,
            None,
            Some(&key),
            Some("constraint-1"),
            "",
            None,
            SemanticLookup::Embedded {
                vector: vec![1.0, 0.0],
                prompt_hash: "precomputed-hash".to_string(),
            },
        )
        .expect("pending write");
        let semantic = pending.semantic.expect("semantic write");
        assert_eq!(semantic.prompt_hash, "precomputed-hash");
        assert!(matches!(
            semantic.embedding,
            PendingSemanticEmbedding::Ready(_)
        ));
    }
}
