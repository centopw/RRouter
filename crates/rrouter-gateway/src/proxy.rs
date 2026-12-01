//! The proxy hot path: authenticate → parse once → plan → attempt → translate back.
//!
//! Non-streaming bodies are parsed exactly once and re-serialized once per dialect hop.
//! Streaming bodies are never buffered: each upstream chunk is decoded to canonical
//! events and re-encoded for the client, and whatever bytes the encoder produced are
//! yielded immediately (at most one `Bytes` per upstream chunk).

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
use rrouter_store::{AttemptRecord, ConnectionScope, Guardrails, UsageRecord};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::OwnedSemaphorePermit;
use tracing::Instrument;
use uuid::Uuid;

use crate::config::CacheMode;
use crate::error::{error_frame, error_response, not_implemented};
use crate::metrics::Stage;
use crate::overloaded_response;
use crate::state::{
    check_prompt, dialect_of, prompt_text, AppState, Caller, RateLimits, Slot, WindowUsage,
};

/// Request body limit: a 100k-token request plus base64 images still fits.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Upstream error bodies are truncated to this many bytes before being passed on.
const MAX_ERROR_BODY: usize = 4096;

/// Rows one semantic lookup compares. The scan is already scope-filtered in SQL; this
/// bound keeps a pathological table from turning one request into a million cosine calls.
const SEMANTIC_SCAN_LIMIT: usize = 512;
/// Smart-combo decision budget. The decision is an optimization, never a dependency.
const SMART_DECISION_TIMEOUT: Duration = Duration::from_secs(8);
/// Output cap for the decision call: one short JSON object.
const SMART_DECISION_MAX_TOKENS: u32 = 128;
/// User text included in the decision prompt.
const SMART_PROMPT_CHARS: usize = 4_000;
/// Exact-match cache control: `hit`/`miss` on the response, and the client's `bypass`
/// opt-out on the request.
const CACHE_HEADER: &str = "x-rrouter-cache";

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

/// Registry id of the Antigravity (Google Cloud Code Assist) provider.
const GOOGLE_ANTIGRAVITY: &str = "google-antigravity";

fn is_google_cca(provider: &str) -> bool {
    provider == GOOGLE_ANTIGRAVITY
}

/// Registry id of the Claude subscription (Anthropic OAuth) provider.
///
/// Only this id takes the refusal taxonomy: the `anthropic` API-key provider is a different
/// credential, never subject to the subscription gate, and its `400`s are ordinary request
/// errors.
const CLAUDE_SUBSCRIPTION: &str = "claude";

fn is_claude_subscription(provider: &str) -> bool {
    provider == CLAUDE_SUBSCRIPTION
}

/// `true` when an answer carried the provider's own rate-limit headers.
///
/// The one signal that separates a real throttle from the Claude subscription gate's fake
/// `429`: every genuine throttle reports its budget, and the gate reports nothing at all.
fn carries_rate_limit_headers(headers: &HeaderMap) -> bool {
    headers
        .keys()
        .any(|name| name.as_str().starts_with("anthropic-ratelimit-"))
}

/// Bytes of one captured body kept in the database.
///
/// Capture is a debugging aid, never a reason to fail a request or let the database grow
/// without bound, so a longer body is stored as a prefix plus an explicit marker naming
/// both sizes.
const CAPTURE_CAP: usize = 64 * 1024;

/// Headers whose values never reach the capture table. They are still listed by name so
/// a reader can see that the client sent one; only the value is replaced.
const CAPTURE_REDACTED: &[&str] = &[
    // `x-edge-key` carries a free-mode account credential on an egress hop.
    "authorization",
    "x-api-key",
    "api-key",
    "cookie",
    "x-edge-key",
];

/// The stored prefix of one body, and whether it was cut.
///
/// `total` is the byte count actually observed, which a live stream knows even when only
/// a prefix was kept. The cut is moved back onto a character boundary so the stored text
/// never ends in a mangled multibyte sequence.
fn capture_text(raw: &[u8], total: usize) -> (String, bool) {
    if total <= CAPTURE_CAP {
        return match std::str::from_utf8(raw) {
            Ok(text) => (text.to_string(), false),
            // An audio or multipart upload is counted, never stored as a lossy string:
            // mojibake in the inspector would suggest the body was text.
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

/// The client's request headers as JSON, with every credential-bearing value replaced.
///
/// Only the client-facing headers are captured: the headers sent upstream carry the
/// gateway's own provider credentials and must never be stored.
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

/// Store the request half of a capture, off the hot path.
///
/// Nothing is written while the setting is off, so an operator who never enables capture
/// accumulates no rows to clean up afterwards.
fn capture_request(state: &Arc<AppState>, request_id: Uuid, headers: &HeaderMap, raw: &[u8]) {
    if !crate::settings::capture_bodies() {
        return;
    }
    let (body, truncated) = capture_text(raw, raw.len());
    let headers = capture_headers(headers);
    let bytes = raw.len() as u64;
    let ts = crate::now_unix();
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store
            .record_capture_request(request_id, ts, Some(&headers), &body, bytes, truncated)
            .await
        {
            tracing::warn!(error = %e, "request capture failed");
        }
    });
}

/// Tee a response body into the capture table as it streams.
///
/// The client sees every chunk unchanged and immediately; the copy is bounded and is
/// written when the body ends or is dropped (a disconnected client), whichever comes
/// first. A response built while capture is off is returned untouched.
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

/// The forwarding stream behind [`capture_response`].
struct CaptureBody {
    inner: axum::body::BodyDataStream,
    store: Arc<rrouter_store::Store>,
    request_id: Uuid,
    /// The first [`CAPTURE_CAP`] bytes seen, which is all that is stored.
    buffer: Vec<u8>,
    /// Every byte forwarded, including the ones past the cap.
    total: usize,
    written: bool,
}

impl CaptureBody {
    /// Write the stored copy once. Called from the stream end and from `Drop`; the flag
    /// makes it idempotent because whichever comes first wins.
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

/// Registry id of Qoder, whose COSY-signed envelope is rebuilt and re-signed per attempt.
const QODER: &str = "qoder";

fn is_qoder(provider: &str) -> bool {
    provider == QODER
}

/// `true` when a request to this provider's dialect can never be served from a cache: both
/// upstream-only dialects embed per-attempt ids (and Qoder a timestamp-bound signature).
fn cache_exempt(provider: &str) -> bool {
    is_google_cca(provider) || is_qoder(provider)
}

/// Bytes of upstream SSE buffered while looking for Qoder's first frame. Beyond this the
/// gateway stops waiting and forwards what it has: a first frame that large is not a failure
/// signal, and a client waiting on a completion matters more than a late peek.
const QODER_PEEK_LIMIT: usize = 64 * 1024;

/// Project id the CCA envelope must carry, from the credential's provider-specific data.
///
/// A missing project is a configuration error the operator can fix; answer `400` with the
/// field's name instead of sending an envelope the backend will reject.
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

/// One attempt's outbound target: primary URL, the CCA production fallback (when the
/// primary is not already it), the dialect that URL speaks, its headers and, for CCA, the
/// project id the envelope needs.
struct Prepared {
    urls: Vec<String>,
    dialect: Dialect,
    headers: HeaderMap,
    project: Option<String>,
    /// COSY state for a Qoder attempt; `None` for every other provider.
    qoder: Option<QoderPrepared>,
    /// The account's own egress client: pinned to its proxy when it has one, so every
    /// send for this attempt — including the catalog and signer calls a Qoder attempt
    /// makes before the chat — leaves from the same address.
    http: reqwest::Client,
    /// The pool member this send is routed through, when the attempt was rewritten to an
    /// egress. The id is fed back to the pool's breaker after the send.
    egress: Option<String>,
    /// The direct send this attempt was rewritten away from. Kept so a relay that rejects
    /// RRouter's own credential (a relay-side 401/403) can be retried from the account's
    /// own address instead of charging that refusal to the account's breaker.
    direct: Option<DirectLeg>,
}

/// The account's own target for an attempt, saved before an egress rewrite.
///
/// `http` is the account's per-account proxy client: the replay must leave from the same
/// address the operator configured, never from the gateway's home address.
struct DirectLeg {
    urls: Vec<String>,
    headers: HeaderMap,
    http: reqwest::Client,
}

/// What one Qoder attempt needs beyond its headers: the signer, the account's own
/// `model_config` block for the model, and the envelope's model identity.
struct QoderPrepared {
    signer: rrouter_auth::qoder::QoderCredentials,
    model_config: Value,
    /// Canonical Qoder key, alias prefix stripped.
    model: String,
    /// Stable per-(account, model) session id; the upstream keys its queue by it.
    session_id: String,
}

/// The bearer token a prepared attempt will actually send.
///
/// The `401` recovery compares this with what the store holds: if they differ, a peer
/// already rotated the credential while this request was in flight and the stored token is
/// the answer, so the refresh endpoint must not be contacted again.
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

/// Encode and sign one Qoder attempt: the obfuscated body plus the headers that cover it.
///
/// Separate from [`Prepared`] because the signature is body-bound: building it once per
/// attempt (rather than once per request) is what makes a retry legal.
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

/// Read Qoder's first SSE frame before the gateway commits to `200`.
///
/// The HTTP status is always `200`; a queued model, a quota block or an upstream failure
/// arrives as the first `{statusCodeValue, body}` envelope. Those have to fail the attempt
/// so the dispatcher can cool the candidate down and try the next one, which is only
/// possible before a byte reaches the client. Everything buffered is forwarded untouched:
/// the decoder re-reads it, so nothing is lost.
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

/// The store combo a model reference resolves to, mirroring the planner's one alias
/// hop and `combo:` prefix rule.
async fn resolve_combo(
    state: &AppState,
    model: &str,
) -> Result<Option<(String, rrouter_store::Combo)>> {
    let direct = model.strip_prefix("combo:").unwrap_or(model);
    if let Some(combo) = state.store.get_combo(direct).await? {
        return Ok(Some((direct.to_string(), combo)));
    }
    if model == direct {
        if let Some(target) = state.store.alias_target(model).await? {
            let name = target.strip_prefix("combo:").unwrap_or(&target);
            if let Some(combo) = state.store.get_combo(name).await? {
                return Ok(Some((name.to_string(), combo)));
            }
        }
    }
    Ok(None)
}

/// Request-scoped combo rotation: `None` keeps stored order (fallback), `Some(i)` starts
/// the model list at `i`. Round-robin advances the durable cursor exactly once here.
async fn combo_rotation(
    state: &Arc<AppState>,
    model: &str,
    canonical: &ChatRequest,
    key: Option<Uuid>,
    trace: &RequestTrace,
) -> Result<Option<usize>> {
    let Some((name, combo)) = resolve_combo(state, model).await? else {
        return Ok(None);
    };
    match combo.strategy {
        rrouter_store::ComboStrategy::Fallback => Ok(None),
        rrouter_store::ComboStrategy::RoundRobin => Ok(state.store.next_combo_start(&name).await?),
        rrouter_store::ComboStrategy::Smart => Ok(Some(
            smart_start(state, &name, &combo, canonical, key, trace).await?,
        )),
    }
}

async fn smart_start(
    state: &Arc<AppState>,
    name: &str,
    combo: &rrouter_store::Combo,
    canonical: &ChatRequest,
    key: Option<Uuid>,
    trace: &RequestTrace,
) -> Result<usize> {
    let Some(router) = combo
        .router_model
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    else {
        tracing::warn!(request_id = %trace.request_id, combo = %name, "smart combo has no router_model; using the first candidate");
        return Ok(0);
    };
    // Runtime recursion guard in addition to create-time validation: a later edit could
    // make the router model a combo, and a decision must never re-enter one.
    if router == name || resolve_combo(state, router).await?.is_some() {
        tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo router_model resolves to a combo; using the first candidate");
        return Ok(0);
    }
    let prompt = smart_prompt(canonical, &combo.models);
    let body = serde_json::json!({
        "model": router,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": SMART_DECISION_MAX_TOKENS,
        "temperature": 0.0,
        "stream": false,
    });
    // Boxed: the decision path re-enters the proxy, and boxing breaks the async
    // recursion cycle (runtime recursion itself is blocked by validation/guards).
    let call = Box::pin(complete_for(state, Dialect::OpenAiChat, &body, key));
    let decision = tokio::time::timeout(SMART_DECISION_TIMEOUT, call).await;
    let start = match decision {
        Ok(Ok(response)) => match smart_choice(&response, &combo.models) {
            Some(index) => index,
            None => {
                tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo returned no listed choice; using the first candidate");
                0
            }
        },
        Ok(Err(error)) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, error = %error, "smart combo decision failed; using the first candidate");
            0
        }
        Err(_) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo decision timed out; using the first candidate");
            0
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

/// The request's provider policy: the body's `provider` object with the `x-rrouter-*`
/// headers laid over it. `None` means the request expressed no preference.
///
/// Parsed once per request so a validation error is a `400` before any planning, and so
/// the policy cannot disagree with the body field that will be stripped from the
/// outbound request (the gateway consumes `provider`; a provider must not see it).
pub(crate) fn provider_policy(body: &Value, headers: &HeaderMap) -> Result<Option<ProviderPolicy>> {
    ProviderPolicy::from_request(body, |name| {
        headers.get(name).and_then(|value| value.to_str().ok())
    })
}

/// Admit a request, and record where the key stands whatever the answer.
///
/// A request refused by a rate limit still carries the headers: "remaining 0, reset in 1s"
/// is the actionable form of the 429 the client is about to receive, and it is the same
/// numbers the next successful response would report.
async fn admit_or_explain(
    state: &crate::state::AppState,
    caller: &Caller,
    model: &str,
    trace: &RequestTrace,
) -> Result<()> {
    // Budgeted keys/teams take their lock before the spend check; the guard moves into
    // the response and is released only after the usage row is durable.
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

/// Entry point for `/v1/chat/completions`, `/v1/messages`, `/v1/responses`.
pub async fn proxy(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    let started = Instant::now();
    // The slot is taken before the body is read: an overloaded gateway must not spend
    // memory buffering a request it has already decided to refuse.
    let permit = match state.try_slot() {
        Slot::Granted(permit) => permit,
        Slot::Full => return trace.respond(started, overloaded_response(inbound)),
    };
    let raw = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return trace.fail(
                &state,
                started,
                inbound,
                &Error::BadRequest(format!("request body could not be read: {e}")),
            );
        }
    };
    capture_request(&state, trace.request_id, &parts.headers, &raw);
    match handle(&state, inbound, &parts.headers, &raw, &trace, permit).await {
        Ok(resp) => capture_response(&state, trace.request_id, trace.respond(started, resp)),
        Err(e) => trace.fail(&state, started, inbound, &e),
    }
}

/// `/v1/embeddings`: passthrough for [OI]-compatible providers, `501` otherwise.
pub async fn embeddings(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    let started = Instant::now();
    // Held for this whole scope: a non-streaming response releases it when it is built.
    let _permit = match state.try_slot() {
        Slot::Granted(permit) => permit,
        Slot::Full => {
            return trace.respond(started, overloaded_response(Dialect::OpenAiEmbeddings))
        }
    };
    let raw = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return trace.fail(
                &state,
                started,
                Dialect::OpenAiEmbeddings,
                &Error::BadRequest(format!("request body could not be read: {e}")),
            );
        }
    };
    capture_request(&state, trace.request_id, &parts.headers, &raw);
    match embeddings_inner(&state, &parts.headers, &raw, &trace).await {
        // Non-streaming: the permit dies with this scope, after the body is built.
        Ok(resp) => capture_response(&state, trace.request_id, trace.respond(started, resp)),
        Err(e) => trace.fail(&state, started, Dialect::OpenAiEmbeddings, &e),
    }
}

/// Endpoints that only some providers implement. RRouter forwards the client body to the
/// resolved provider instead of translating it: both are provider-native JSON shapes the
/// canonical request cannot represent, and pretending with an estimate would be worse
/// than a clear 501 for providers that do not have the endpoint.
#[derive(Clone, Copy)]
enum Special {
    /// `POST /v1/messages/count_tokens` — Anthropic counts exactly.
    CountTokens,
    /// `POST /v1/responses/compact` — OpenAI/Codex conversation compaction.
    Compact,
}

impl Special {
    fn dialect(self) -> Dialect {
        match self {
            Self::CountTokens => Dialect::AnthropicMessages,
            Self::Compact => Dialect::OpenAiResponses,
        }
    }

    /// Provider base URL for this endpoint family, when the provider has one.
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

    /// The client-facing path, recorded on usage rows: these endpoints have no canonical
    /// dialect endpoint to fall back on.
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
    let started = Instant::now();
    // Held for this whole scope: a non-streaming response releases it when it is built.
    let _permit = match state.try_slot() {
        Slot::Granted(permit) => permit,
        Slot::Full => return trace.respond(started, overloaded_response(kind.dialect())),
    };
    let raw = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return trace.fail_at(
                state,
                started,
                kind.dialect(),
                kind.endpoint(),
                &Error::BadRequest(format!("request body could not be read: {e}")),
            );
        }
    };
    capture_request(state, trace.request_id, &parts.headers, &raw);
    match special_inner(state, &parts.headers, &raw, kind, &trace).await {
        // Non-streaming: the permit dies with this scope, after the body is built.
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
) -> Result<Response> {
    let caller = trace.authenticate(state, headers).await?;
    let body: Value = serde_json::from_slice(raw)?;
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing model".into()))?
        .to_string();
    // Per-key mapping first, then governance and planning, so the allowlist and the
    // routed ref both see the model this key actually asked for.
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    // These endpoints forward a provider-native body, so the prompt is read through the
    // canonical parser — but only for a key that has a policy: a body these parsers do
    // not model must keep streaming through untouched for every other key. Only the
    // input side applies here: a count/compaction reply is provider-shaped JSON that
    // never becomes a canonical response, so `scan_output` guards chat responses only.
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
    // Fallback only makes sense between providers that have the endpoint; asking the
    // next candidate would answer with a NoRoute that stops the chain anyway.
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
    // These endpoints are not chat requests, so a body without usage is not a zero-cost
    // row: it means the upstream reported nothing to account for.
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

/// Token counts a passthrough body reports, in either protocol's naming.
///
/// `None` means the upstream said nothing about cost, which is the normal answer for
/// `count_tokens`; `Some` means the call did billable work and belongs in the usage log.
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
        input_tokens: input,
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
        let bytes = resp.bytes().await.map_err(transport_error)?;
        return Err(upstream_error(
            &candidate,
            status.as_u16(),
            &bytes,
            retry_after,
        ));
    }
    let bytes = resp.bytes().await.map_err(transport_error)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Endpoints some providers implement and others do not, forwarded without translation:
/// the body and the response are both the provider's own wire shapes.
///
/// Translation is impossible here (the canonical request has no image, audio or
/// multipart representation), and an invented one would be worse than the `501` a
/// provider without the endpoint earns.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// `POST /v1/images/generations` — JSON in, JSON out.
    Images,
    /// `POST /v1/audio/speech` — JSON in, audio bytes out.
    Speech,
    /// `POST /v1/audio/transcriptions` — multipart in, JSON out.
    Transcriptions,
    /// `GET /v1/audio/voices` — JSON out.
    Voices,
}

impl Pass {
    /// These endpoints are OpenAI protocol, so their errors are too.
    fn dialect(self) -> Dialect {
        Dialect::OpenAiChat
    }

    /// The provider's native URL, when it documents the endpoint.
    fn native(self, spec: &ProviderSpec) -> Option<&'static str> {
        match self {
            Self::Images => spec.images_url,
            Self::Speech => spec.audio_speech_url,
            Self::Transcriptions => spec.audio_transcriptions_url,
            Self::Voices => spec.audio_voices_url,
        }
    }

    /// Client-facing path, recorded on usage rows and named in a `501`.
    fn endpoint(self) -> &'static str {
        match self {
            Self::Images => "/v1/images/generations",
            Self::Speech => "/v1/audio/speech",
            Self::Transcriptions => "/v1/audio/transcriptions",
            Self::Voices => "/v1/audio/voices",
        }
    }

    /// `501` message prefix: names the endpoint the provider does not serve.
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
    let started = Instant::now();
    let permit = match state.try_slot() {
        Slot::Granted(permit) => permit,
        Slot::Full => return trace.respond(started, overloaded_response(kind.dialect())),
    };
    let raw = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return trace.fail_at(
                state,
                started,
                kind.dialect(),
                kind.endpoint(),
                &Error::BadRequest(format!("request body could not be read: {e}")),
            );
        }
    };
    capture_request(state, trace.request_id, &parts.headers, &raw);
    match passthrough_inner(state, &parts.headers, &raw, kind, &trace).await {
        // Audio streams: the slot has to outlive this handler and die with the body.
        Ok(resp) => capture_response(
            state,
            trace.request_id,
            trace.respond(started, hold_slot(resp, permit)),
        ),
        Err(e) => trace.fail_at(state, started, kind.dialect(), kind.endpoint(), &e),
    }
}

/// Keep a response's concurrency slot until its body is consumed or dropped.
fn hold_slot(resp: Response, permit: Option<OwnedSemaphorePermit>) -> Response {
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

/// A body that holds a semaphore permit for its whole life.
struct Held {
    inner: axum::body::BodyDataStream,
    _permit: OwnedSemaphorePermit,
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
) -> Result<Response> {
    let caller = trace.authenticate(state, headers).await?;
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
                // An audio body reports no token counts: the row says 0, not a guess.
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

/// Token Saver: compress noisy tool results in a canonical request. Headers may force
/// it on or off per request (`x-rrouter-rtk: on|off`); otherwise the stored setting wins.
/// Guardrails run before this, so a blocked phrase cannot hide inside a dropped middle.
fn rtk_enabled(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-rrouter-rtk")
        .and_then(|v| v.to_str().ok())
        .map(|value| !matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
        .unwrap_or_else(crate::settings::rtk)
}

/// Record what this request's compression removed, off the response path.
///
/// Called once per request and only when the body actually changed, so a row's presence
/// is the signal. Reporting must never cost a request: a failed write is a warning.
fn record_compression(
    state: &Arc<AppState>,
    request_id: Uuid,
    key_id: Option<Uuid>,
    rtk: Option<&rrouter_rtk::Stats>,
    caveman: bool,
) {
    let event = rrouter_store::CompressionEvent {
        ts: crate::now_unix(),
        request_id: Some(request_id),
        key_id,
        rtk_before: rtk.map_or(0, |s| s.before as u64),
        rtk_after: rtk.map_or(0, |s| s.after as u64),
        caveman,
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
    tracing::info!(
        saved = stats.saved(),
        before = stats.before,
        percent = stats.percent(),
        filters = ?stats.filters,
        "token saver compressed tool output"
    );
}

/// Caveman: append the terse-output instruction to the canonical prompt. Headers may
/// force it off per request (`x-rrouter-caveman: off|0|false`); otherwise the stored
/// setting wins. Guardrails and RTK have already run, so the decision sees what the
/// provider will.
fn caveman_enabled(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-rrouter-caveman")
        .and_then(|v| v.to_str().ok())
        .map(|value| !matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
        .unwrap_or_else(crate::settings::caveman)
}

/// Plan for a JSON passthrough: the model is required, this key's mapping and limits
/// apply, and only providers that serve the endpoint stay in the plan.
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

/// Drop the candidates whose provider does not have the endpoint. `None` means nobody
/// does, so the route answers `501` and nothing is sent.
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

/// An upstream audio body and the content type that describes it, relayed untouched.
struct Audio {
    content_type: Option<HeaderValue>,
    bytes: ByteStream,
}

/// Relay audio bytes, never buffering the clip.
fn audio_response(audio: Audio) -> Response {
    let mut resp = Response::new(Body::from_stream(audio.bytes));
    if let Some(ct) = audio.content_type {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    resp
}

/// Native URL (account override applied), outbound headers and the account's egress
/// client for one passthrough attempt.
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

/// One JSON passthrough attempt. The model is the provider's own bare id.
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
    read_json(&candidate, resp).await
}

/// One speech attempt: headers are enough to commit, the body streams to the client.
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
        let bytes = resp.bytes().await.map_err(transport_error)?;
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

/// One transcription attempt. The client's own `content-type` (boundary included) and
/// raw bytes are forwarded: re-encoding the form would invalidate the boundary.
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
    read_json(&candidate, resp).await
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
    read_json(&candidate, resp).await
}

/// A passthrough reply: 4xx/5xx become the proxy's upstream error, a JSON success is
/// relayed with the upstream status (some providers answer `202` with a handle).
async fn read_json(candidate: &Candidate, resp: reqwest::Response) -> Result<(StatusCode, Value)> {
    let status = resp.status();
    if !status.is_success() {
        let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
        let bytes = resp.bytes().await.map_err(transport_error)?;
        return Err(upstream_error(
            candidate,
            status.as_u16(),
            &bytes,
            retry_after,
        ));
    }
    let bytes = resp.bytes().await.map_err(transport_error)?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

/// `POST /v1/audio/transcriptions` with the client's multipart body untouched.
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
            // A multipart body has no `provider` object; only the headers can carry
            // routing preferences on this endpoint.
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
            // No model in the form: the endpoint needs an account, not a model. The
            // allowlist is checked against the empty model, so a key restricted to
            // specific models is told to name one rather than bypassing its list.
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

/// First active connection whose provider serves `kind`: the account an endpoint with no
/// model in its request has to borrow. A team key borrows only its own team's account.
async fn hint_candidate(
    state: &Arc<AppState>,
    kind: Pass,
    team_id: Option<Uuid>,
) -> Result<Option<Candidate>> {
    let connections = state
        .store
        .list_connections_scoped(ConnectionScope::for_team(team_id), None)
        .await?;
    Ok(connections
        .into_iter()
        .filter(|c| c.is_active)
        .find_map(|c| {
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

/// One form field from a raw `multipart/form-data` body.
///
/// A real multipart parser exists to re-encode the form, and re-encoding would break the
/// boundary the client signed its `content-type` with. This reads the one value the route
/// needs and leaves the bytes alone.
fn multipart_field(raw: &[u8], name: &str) -> Option<String> {
    let needle = format!("name=\"{name}\"");
    let needle = needle.as_bytes();
    let mut at = 0usize;
    while let Some(rel) = find_bytes(&raw[at..], needle) {
        let pos = at + rel;
        let value_start = pos + needle.len();
        at = value_start;
        // `filename="model"` contains the needle; only a real attribute counts.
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

/// One usage row per delivered passthrough. Token counts are the upstream's own; a body
/// that reports nothing records 0 instead of a guess.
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

/// Fallback reason token when a paid request fails with quota/429/402 and automatic
/// free-mode fallback is turned on. Any other error (auth, 400, 5xx, rate-limit RPM/TPM)
/// returns `None` and is surfaced untouched to the client.
fn free_fallback_reason(err: &Error) -> Option<&'static str> {
    match err {
        Error::Limited { code, .. } => match *code {
            // The admission/planner codes actually emitted for durable spend exhaustion
            // and account-quota exhaustion.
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

/// Restore the paid attempt's provider/connection labels after a failed free fallback, so
/// the usage/failure row is attributed to the provider that actually took the paid request
/// rather than the last (failed) free candidate.
fn restore_paid_labels(trace: &RequestTrace, paid: &(String, Option<Uuid>)) {
    let mut labels = trace.labels();
    labels.provider.clone_from(&paid.0);
    labels.connection = paid.1;
}

/// Retry a failed paid request once against the `"free"` pool when automatic fallback is
/// opted in. Returns the original paid error unchanged if fallback is disabled, not
/// allowed by policy, or the free pool itself fails.
#[allow(clippy::too_many_arguments)]
async fn try_free_fallback(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &HeaderMap,
    caller: &Caller,
    body: &Value,
    canonical: &ChatRequest,
    original_model: &str,
    policy: Option<&ProviderPolicy>,
    trace: &RequestTrace,
    started: Instant,
    permit: Option<OwnedSemaphorePermit>,
    redact_pii: bool,
    paid_err: Error,
) -> Result<Response> {
    if rrouter_router::free_mode::is_free_ref(original_model)
        || policy.is_some_and(|p| p.allow_fallbacks == Some(false))
    {
        return Err(paid_err);
    }
    // A key whose allowlist does not admit the `free` pool may never be served by it: an
    // allowlist of `["gpt-4o"]` with an exhausted budget is still a 403, not an anonymous
    // OpenCode send. `model_allowed` also honours `*`.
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

    // Snapshot the paid attempt's labels before any free dispatch overwrites them, so a
    // failed fallback still reports the *paid* provider/connection on the usage row.
    let paid_labels = {
        let labels = trace.labels();
        (labels.provider.clone(), labels.connection)
    };

    let config = state.config.load();
    let affinity = affinity_of(canonical);
    let capacity = crate::provider_usage::cached_hints();
    // The request's routing policy (only/ignore/zdr/data_collection/max_price) applies to
    // the free plan too: a fallback must not silently route around an explicit
    // `provider.only` / `data_collection: deny` / `max_price` ceiling. `only`/`ignore`
    // will usually leave no free candidates, in which case the original paid error is
    // returned below.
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
    // Free fallback costs 0; release any paid budget hold so it does not serialize free traffic.
    let _ = trace.take_budget_hold();

    let client_stream = plan.stream || canonical.stream;
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));
    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
    };
    let key_id = caller.key_id();

    if !client_stream {
        let outcome: Result<(Candidate, rrouter_core::ChatResponse)> = if upstream_stream {
            match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
                .await
            {
                Ok((candidate, bytes)) => {
                    let open = StreamRoute {
                        upstream: attempt.route_dialect(&candidate),
                        client_model: candidate.model.clone(),
                    };
                    reassemble(&open, bytes)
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
        let served_model = format!("{}/{}", candidate.provider, candidate.model);
        let recorded = Recorded {
            candidate: &candidate,
            model: &served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key: key_id,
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

    let (candidate, bytes) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await
    {
        Ok(pair) => pair,
        Err(_) => {
            trace.set_fallback_reason(None);
            restore_paid_labels(trace, &paid_labels);
            return Err(paid_err);
        }
    };
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let served_model = format!("{}/{}", candidate.provider, candidate.model);
    let mut http_resp = stream_response(
        inbound,
        PendingRecord {
            state: Arc::clone(state),
            candidate: candidate.clone(),
            model: served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            started,
            upstream_ms: trace.upstream_ms(),
            key: key_id,
            request_id: trace.request_id,
            trace_id: trace.trace_id().to_string(),
            meta: trace.meta(),
            _permit: permit,
            budget_hold: None,
        },
        open,
        bytes,
        caller.output_guardrails().cloned(),
        redact_pii,
    );
    attach_fallback_headers(&mut http_resp, reason, &candidate);
    Ok(http_resp)
}

/// `permit` is this request's concurrency slot. It is moved into the streamed response
/// when there is one (the stream owns it), and simply dropped otherwise — after the body
/// has been built.
async fn handle(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    trace: &RequestTrace,
    permit: Option<OwnedSemaphorePermit>,
) -> Result<Response> {
    let caller = trace.authenticate(state, headers).await?;
    let started = Instant::now();
    // One snapshot for the whole request: planning, cache and usage bookkeeping below all
    // read the same configuration even if a reload lands mid-request.
    let config = state.config.load();

    let mut body: Value = serde_json::from_slice(raw)?;
    let mut canonical = rrouter_translate::parse_request(inbound, &body)?;
    // This key's model mapping is one hop that runs before alias/combo resolution.
    let model = state
        .mapped_model(caller.key_id(), &canonical.model)
        .await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(&body);
    // Guardrails run on the canonical text after authentication and before any
    // governance bookkeeping or dispatch: a refused prompt costs no provider call, no
    // rate-limit slot and no cache entry.
    check_prompt(&caller, &prompt_text(&canonical))?;
    // PII redaction is an explicit per-key opt-in and runs after the guardrail decision
    // (a blocked phrase inside an email must still block) and before planning, the cache
    // key and dispatch. The wire body is redacted, so same-dialect forwarding is covered
    // too, then the canonical request is refreshed from it.
    let redact_pii = caller.guardrails().is_some_and(|policy| policy.redact_pii);
    if redact_pii {
        let report = crate::redaction::redact_json_body(&mut body);
        if report.redacted {
            crate::metrics::pii_redacted(crate::metrics::RedactStage::Input, &report);
            tracing::debug!(stage = "input", %report, "pii redacted");
            canonical = rrouter_translate::parse_request(inbound, &body)?;
        }
    }
    // Routing preferences are read early enough that a budget-exhausted fallback respects
    // an explicit `allow_fallbacks: false`.
    let policy = provider_policy(&body, headers)?;
    // Governance runs before planning: an inactive/expired key, a model outside the
    // allowlist, or an exhausted quota must not reach a paid provider. When the key's or
    // team's paid budget is exhausted and automatic free fallback is on, route to `free`.
    if let Err(err) = admit_or_explain(state, &caller, &model, trace).await {
        return try_free_fallback(
            state,
            inbound,
            headers,
            &caller,
            &body,
            &canonical,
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
    // Token Saver runs on the wire body after guardrails: same-dialect forwarding sends
    // this body unchanged, and the canonical parse is refreshed from the compressed text.
    let mut rtk_stats: Option<rrouter_rtk::Stats> = None;
    if rtk_enabled(headers) {
        if let Some(stats) = rrouter_rtk::compress_source(&mut body, inbound) {
            record_rtk(&stats);
            canonical = rrouter_translate::parse_request(inbound, &body)?;
            rtk_stats = Some(stats);
        }
    }
    // Caveman runs after RTK: the style instruction is appended to the prompt that will
    // actually be sent, and the canonical parse is refreshed from the rewritten body.
    // Injection is fail-open, so an unrecognised body simply stays as it was.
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
            caller.key_id(),
            rtk_stats.as_ref(),
            caveman_injected,
        );
    }
    let key_id = caller.key_id();
    let affinity = affinity_of(&canonical);
    let canary_seed = canary_seed_for(trace, Some(affinity));
    // Combo strategy is request-scoped: round-robin advances its durable cursor and a
    // smart decision runs exactly once here, before the plan that dispatch consumes.
    let combo_start = combo_rotation(state, &model, &canonical, key_id, trace).await?;
    // Subscription headroom is a cached, per-account hint. Reading it never performs a
    // provider call: the background refresh owns that traffic.
    let capacity = crate::provider_usage::cached_hints();
    let plan = match state
        .planner
        .plan_with_capacity(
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
    // A stream-only upstream (codex) refuses every non-streaming request, so a
    // non-streaming client is served by streaming upstream and reassembling.
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));

    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        raw: &body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
    };

    // Cache eligibility is decided once, before anything is sent: a non-streaming
    // client (a stream has no body to store), no explicit bypass, and a candidate to
    // key the canonical upstream body against. The exact cache and its semantic
    // fallback share this key; the semantic cache additionally needs an embedding model.
    let caching = !client_stream
        && !cache_bypassed(headers)
        && !plan.candidates.is_empty()
        // CCA's envelope carries a per-attempt request id and a credential project, and
        // Qoder's carries per-request ids plus a timestamp-bound signature, so neither's
        // exact bytes are stable or cacheable across accounts.
        && !plan
            .candidates
            .iter()
            .any(|candidate| cache_exempt(&candidate.provider));
    let cache_key = if caching
        && (config.cache == CacheMode::Sqlite || config.semantic_cache == CacheMode::Sqlite)
    {
        match attempt.cache_key(&plan.candidates[0], &cache_scope(&caller)) {
            Ok(key) => Some(key),
            Err(e) => {
                tracing::warn!(error = %e, "response cache: canonical request unavailable");
                None
            }
        }
    } else {
        None
    };
    let cache = if config.cache == CacheMode::Sqlite {
        cache_key.clone()
    } else {
        None
    };

    // Exact entries always win: a byte-identical request never pays for an embedding.
    if let Some(key) = &cache {
        match state.store.cache_get(&key.hash, crate::now_unix()).await {
            Ok(Some(body)) => {
                return serve_cache_hit(
                    state,
                    &caller,
                    &plan.candidates[0],
                    &plan.model,
                    inbound,
                    key_id,
                    trace,
                    started,
                    body,
                    "hit",
                    redact_pii,
                )
                .await;
            }
            Ok(None) => crate::metrics::cache_miss(),
            // A cache is an optimisation: a store failure must never fail the request.
            Err(e) => {
                tracing::warn!(error = %e, "response cache read failed");
                crate::metrics::cache_miss();
            }
        }
    }

    // Semantic fallback, only after an exact miss. Every failure here is a miss, never a
    // request failure: the embedding provider being down must not take the gateway down
    // with it. The embedding is kept for the store step so a miss costs one call, not two.
    let mut semantic_embedding: Option<Vec<f32>> = None;
    if let (Some(key), Some(embedding_model), CacheMode::Sqlite) = (
        &cache_key,
        config.semantic_embedding_model.as_deref(),
        config.semantic_cache,
    ) {
        let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
        match embed_text(state, caller.team_id(), embedding_model, &prompt).await {
            Ok(vector) => {
                let scope = rrouter_store::SemanticCacheScope {
                    embedding_model,
                    provider: &key.provider,
                    model: &key.model,
                    team_id: caller.team_id(),
                };
                match state
                    .store
                    .semantic_cache_scan(&scope, crate::now_unix(), SEMANTIC_SCAN_LIMIT)
                    .await
                {
                    Ok(candidates) => {
                        let mut best: Option<(f32, i64, String)> = None;
                        for candidate in candidates {
                            let stored = crate::semantic::decode_embedding(&candidate.embedding);
                            let score = crate::semantic::cosine(&vector, &stored);
                            if score >= config.semantic_cache_threshold as f32
                                && best.as_ref().is_none_or(|(seen, _, _)| score > *seen)
                            {
                                best = Some((score, candidate.id, candidate.body));
                            }
                        }
                        if let Some((_score, id, body)) = best {
                            // Best effort: a lost hit counter must not fail the response.
                            if let Err(e) = state.store.semantic_cache_hit(id).await {
                                tracing::warn!(error = %e, "semantic cache hit counter failed");
                            }
                            return serve_cache_hit(
                                state,
                                &caller,
                                &plan.candidates[0],
                                &plan.model,
                                inbound,
                                key_id,
                                trace,
                                started,
                                body,
                                "semantic-hit",
                                redact_pii,
                            )
                            .await;
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "semantic cache read failed"),
                }
                semantic_embedding = Some(vector);
            }
            Err(e) => {
                // The prompt is never part of this line: only the failure class, which is
                // all an operator needs to know the cache is degraded.
                tracing::warn!(
                    status = e.status(),
                    "semantic cache embedding failed; serving without it"
                );
            }
        }
    }

    if !client_stream {
        // Two ways to get one JSON body: a plain non-streaming dispatch, or a
        // stream-only upstream whose stream is folded back into one response.
        let (served, out) = if upstream_stream {
            let (candidate, bytes) = match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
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
            let mut assembled = reassemble(&open, bytes).await?;
            let recorded = Recorded {
                candidate: &candidate,
                model: &plan.model,
                resolved_ref: trace.resolved_ref(),
                route_trail: trace.route_trail(),
                endpoint: endpoint_of(inbound),
                usage: assembled.usage,
                key: key_id,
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
            // Scan before the row is written, so a refusal is logged as one 403 row
            // instead of a 200 that the client never received.
            if let Some(policy) = caller.output_guardrails() {
                guard_output(state, policy, &response_text(&assembled), &recorded)?;
            }
            // Redaction happens after the guardrail decision (which must see the original
            // text) and before the response is built, cached or returned.
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut assembled);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            record_once(state, recorded);
            (
                candidate,
                rrouter_translate::build_response(inbound, &assembled)?,
            )
        } else {
            let (candidate, mut resp) = match complete_traced(
                state,
                inbound,
                &body,
                key_id,
                caller.output_guardrails(),
                Some(headers),
                policy.as_ref(),
                caller.allowed_models(),
                caller.team_id(),
                combo_start,
                trace,
                redact_pii,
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
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut resp);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            (
                candidate,
                rrouter_translate::build_response(inbound, &resp)?,
            )
        };

        // Serialize once: the bytes stored are exactly the bytes the client receives,
        // so a later hit is byte-identical to this response.
        let text = out.to_string();
        if let Some(key) = &cache {
            // Only what this key describes may be stored: a fallback to another model,
            // or a provider that speaks another dialect, is a different request.
            if served.model == key.model && attempt.route_dialect(&served) == key.dialect {
                let now = crate::now_unix();
                let expires_at = now.saturating_add(config.cache_ttl_secs as i64);
                if let Err(e) = state
                    .store
                    .cache_put(&key.hash, &text, now, expires_at, config.cache_max_entries)
                    .await
                {
                    tracing::warn!(error = %e, "response cache write failed");
                }
            }
        }
        // Semantic write: only when this request paid for an embedding (a miss), and only
        // for the provider the scope was computed from. A fallback to another provider is
        // not stored — a later request looks in the first provider's scope and would
        // never find it.
        if let (Some(key), Some(vector), Some(embedding_model)) = (
            &cache_key,
            semantic_embedding.as_ref(),
            config.semantic_embedding_model.as_deref(),
        ) {
            if config.semantic_cache == CacheMode::Sqlite
                && served.provider == key.provider
                && served.model == key.model
                && attempt.route_dialect(&served) == key.dialect
            {
                let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
                let now = crate::now_unix();
                let entry = rrouter_store::SemanticCacheEntry {
                    prompt_hash: crate::semantic::prompt_hash(&prompt),
                    embedding_model: embedding_model.to_string(),
                    provider: served.provider.clone(),
                    model: served.model.clone(),
                    team_id: caller.team_id(),
                    embedding: crate::semantic::encode_embedding(vector),
                    body: text.clone(),
                    created_at: now,
                    expires_at: now.saturating_add(config.semantic_cache_ttl_secs as i64),
                };
                if let Err(e) = state
                    .store
                    .semantic_cache_put(&entry, config.semantic_cache_max_entries)
                    .await
                {
                    tracing::warn!(error = %e, "semantic cache write failed");
                }
            }
        }
        let mut resp = json_text_response(text);
        if cache.is_some() {
            insert_cache_header(&mut resp, "miss");
        }
        return Ok(resp);
    }

    // The dispatcher only sees `Result<ByteStream>`; which dialect that stream speaks is
    // carried alongside by [`OpenStream`], so the wrapper never guesses.
    let (candidate, bytes) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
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
    Ok(stream_response(
        inbound,
        PendingRecord {
            state: Arc::clone(state),
            candidate,
            model: plan.model.clone(),
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            started,
            upstream_ms: trace.upstream_ms(),
            key: key_id,
            request_id: trace.request_id,
            trace_id: trace.trace_id().to_string(),
            meta: trace.meta(),
            // The slot belongs to the stream, not to this handler: it is released when
            // the body ends or the client disconnects, whichever comes first.
            _permit: permit,
            budget_hold: trace.take_budget_hold(),
        },
        open,
        bytes,
        caller.output_guardrails().cloned(),
        redact_pii,
    ))
}

/// One non-streaming completion through the full routing path, attributed to no key.
/// Used by the admin probe, whose traffic belongs to the operator, not to a virtual key.
pub async fn complete(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
) -> Result<rrouter_core::ChatResponse> {
    complete_for(state, inbound, body, None).await
}

/// [`complete`] with usage attributed to `key` (the gateway key that paid for it).
///
/// Shared by the proxy and the admin probe so a green "test" button means exactly what
/// a client request would do: same planner, same fallback, same forced streaming for
/// providers that reject non-streaming calls, same reassembly.
pub async fn complete_for(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
) -> Result<rrouter_core::ChatResponse> {
    // A probe is still a request: it gets its own id, its attempt rows and its usage
    // row, so nothing it does is invisible in the log. It carries no key's policy: the
    // probe is the operator's own traffic, not a team's.
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, None);
    // No inbound request means no client headers and no header-form policy; a `provider`
    // object in the probe's own body is still honoured. There is no allowlist either: a
    // probe is the operator's own traffic, not a key's, so no key's model policy applies
    // to it (the admin gate already decided the caller may probe at all).
    let policy = ProviderPolicy::from_body(body)?;
    // A probe runs with no key and therefore instance-wide; a keyed completion is routed
    // inside that key's team, exactly as the proxy path is.
    let team_id = match key {
        Some(id) => state.store.key_team(id).await?,
        None => None,
    };
    // A probe is a real request: its combo strategy resolves once here, and the same
    // start is handed to the planner below (no second round-robin advance).
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    let combo_start = combo_rotation(state, &model, &canonical, key, &trace).await?;
    complete_traced(
        state,
        inbound,
        body,
        key,
        None,
        None,
        policy.as_ref(),
        None,
        team_id,
        combo_start,
        &trace,
        false,
    )
    .await
    .map(|(_, resp)| resp)
}

/// Both the candidate that answered and its canonical response. The candidate is what
/// lets the caller decide whether the answer may be cached under the key it planned.
///
/// `guardrails` is the paying key's output policy: scanning happens here, before the
/// usage row is written, so a refusal is one `403` row and never a `200` that the
/// client did not receive. `client` is the inbound request's headers (`None` for the
/// admin probe, which has no client), and `policy` is the routing policy the caller
/// already parsed from the body plus `x-rrouter-*` headers — parsed once, so the
/// non-streaming path cannot disagree with the planner's inputs.
///
/// `allowed_models` is the paying key's model allowlist. It is a required input here,
/// not an optional extra: this function builds the plan that actually dispatches on the
/// non-streaming path, so planning without it would let a provider-scoped allowlist be
/// bypassed by exactly the requests it exists to constrain (a lower-priority or
/// differently-spelled provider serving the same model id).
///
/// `redact_pii` is the key's redaction opt-in, kept separate from `guardrails`: a key can
/// opt into redaction without opting into output scanning, and the upstream error path
/// needs it even when no output policy exists.
#[allow(clippy::too_many_arguments)]
async fn complete_traced(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
    guardrails: Option<&Guardrails>,
    client: Option<&HeaderMap>,
    policy: Option<&ProviderPolicy>,
    allowed_models: Option<&[String]>,
    team_id: Option<Uuid>,
    combo_start: Option<usize>,
    trace: &RequestTrace,
    redact_pii: bool,
) -> Result<(Candidate, rrouter_core::ChatResponse)> {
    trace.set_key(key);
    let started = Instant::now();
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(body);
    let config = state.config.load();
    let affinity = affinity_of(&canonical);
    let canary_seed = canary_seed_for(trace, Some(affinity));
    let capacity = crate::provider_usage::cached_hints();
    let plan = state
        .planner
        .plan_with_capacity(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy,
                allowed_models,
                team_id,
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start,
                default_group: None,
            },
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
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: client,
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
    };

    if !upstream_stream {
        let outcome = state
            .dispatcher
            .run(&plan, |c| attempt.send_once(c))
            .await?;
        let candidate = outcome.candidate.clone();
        let resp = outcome.result?;
        let recorded = Recorded {
            candidate: &candidate,
            model: &plan.model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key,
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
        record_once(state, recorded);
        return Ok((candidate, resp));
    }

    let (candidate, bytes) = state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await?;
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let assembled = reassemble(&open, bytes).await?;
    let recorded = Recorded {
        candidate: &candidate,
        model: &plan.model,
        resolved_ref: trace.resolved_ref(),
        route_trail: trace.route_trail(),
        endpoint: endpoint_of(inbound),
        usage: assembled.usage,
        key,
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
    record_once(state, recorded);
    Ok((candidate, assembled))
}

/// Fold a streamed response back into a single canonical response.
///
/// Used only when the upstream cannot answer non-streaming. Every event is consumed
/// through the same decoder the streaming path uses, so the two paths cannot drift.
async fn reassemble(open: &StreamRoute, bytes: ByteStream) -> Result<rrouter_core::ChatResponse> {
    use futures_util::StreamExt as _;

    let mut decoder = rrouter_translate::StreamDecoder::new(open.upstream, &open.client_model);
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tools: Vec<(u32, String, String, String)> = Vec::new();
    let mut usage = Usage::default();
    let mut finish = rrouter_core::FinishReason::Stop;
    let mut id = String::new();
    let mut model = open.client_model.clone();
    let mut stream = bytes;

    let absorb = |events: Vec<StreamEvent>,
                  text: &mut String,
                  reasoning: &mut String,
                  tools: &mut Vec<(u32, String, String, String)>,
                  usage: &mut Usage,
                  finish: &mut rrouter_core::FinishReason,
                  id: &mut String,
                  model: &mut String| {
        for ev in events {
            match ev {
                StreamEvent::Start {
                    id: sid,
                    model: smodel,
                } => {
                    if !sid.is_empty() {
                        *id = sid;
                    }
                    if !smodel.is_empty() {
                        *model = smodel;
                    }
                }
                StreamEvent::TextDelta(t) => text.push_str(&t),
                StreamEvent::ReasoningDelta(t) => reasoning.push_str(&t),
                StreamEvent::ToolCallStart { index, id, name } => {
                    tools.push((index, id, name, String::new()))
                }
                StreamEvent::ToolCallArgsDelta {
                    index,
                    partial_json,
                } => {
                    if let Some(slot) = tools.iter_mut().find(|t| t.0 == index) {
                        slot.3.push_str(&partial_json);
                    }
                }
                // A non-streaming client has no envelope for an opaque output item;
                // remote compaction is streaming-only, so this path drops it.
                StreamEvent::OpaqueItem(_) => {}
                StreamEvent::Done { reason, usage: u } => {
                    *finish = reason;
                    if let Some(u) = u {
                        *usage = u;
                    }
                }
            }
        }
    };

    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let events = decoder.push(&chunk)?;
        absorb(
            events,
            &mut text,
            &mut reasoning,
            &mut tools,
            &mut usage,
            &mut finish,
            &mut id,
            &mut model,
        );
    }
    let events = decoder.finish()?;
    absorb(
        events,
        &mut text,
        &mut reasoning,
        &mut tools,
        &mut usage,
        &mut finish,
        &mut id,
        &mut model,
    );

    let mut parts: Vec<rrouter_core::Part> = Vec::with_capacity(tools.len() + 2);
    if !reasoning.is_empty() {
        parts.push(rrouter_core::Part::Reasoning {
            text: reasoning,
            signature: None,
        });
    }
    if !text.is_empty() {
        parts.push(rrouter_core::Part::Text(text));
    }
    for (_, tid, name, args) in tools {
        let input = serde_json::from_str(&args).map_err(|e| {
            rrouter_core::Error::Translation(format!(
                "tool call {name:?} ({tid}) returned invalid JSON arguments: {e}"
            ))
        })?;
        parts.push(rrouter_core::Part::ToolUse {
            id: tid,
            name,
            input,
        });
    }
    Ok(rrouter_core::ChatResponse {
        id,
        model,
        parts,
        finish_reason: finish,
        usage,
    })
}

/// Stable per-conversation key for account selection.
///
/// Hashing the model, the system prompt, the first turn, and an explicit
/// `prompt_cache_key` gives every turn of one conversation the same upstream account
/// while still spreading unrelated conversations across the pool.
fn affinity_of(req: &ChatRequest) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    req.model.hash(&mut hasher);
    req.system.hash(&mut hasher);
    if let Some(first) = req.messages.first() {
        first.joined_text().hash(&mut hasher);
    }
    if let Some((_, extra)) = &req.extra {
        if let Some(key) = extra.get("prompt_cache_key").and_then(Value::as_str) {
            key.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Codex answers through the Responses endpoint with sampling controls removed: a
/// ChatGPT-backed account rejects `temperature`/`top_p` outright instead of ignoring
/// them ("Unsupported parameter: temperature"), which failed every Playground turn.
fn drop_unsupported_sampling(provider: &str, body: &mut Value) {
    // Claude's extended thinking rejects sampling controls; any request that still
    // carries them (an older client, or a translation path) must not fail upstream.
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
    if provider != "codex" && !claude_thinking {
        return;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.remove("temperature");
        obj.remove("top_p");
    }
}

/// Forward a client body unchanged in its own dialect, patching only routing fields.
///
/// The canonical model cannot represent every protocol feature, and two of the losses
/// are expensive: Anthropic `cache_control` (automatic and block-level breakpoints) and
/// the OpenAI Responses caching fields (`prompt_cache_options`, `prompt_cache_key`,
/// per-block `prompt_cache_breakpoint`). Rebuilding the body drops them, so a warm
/// 0.1x cache read silently becomes a full-price prompt.
///
/// Only what the provider itself demands is changed: the resolved model id, streaming,
/// `store:false` for Codex, and a bare-string `input` expanded into a message list.
///
/// `strip_provider` removes a client `provider` object the gateway already interpreted:
/// routing preferences are RRouter's to honour, and forwarding them to a single upstream
/// only invites a strict schema to reject the whole request.
fn same_dialect_body(
    dialect: Dialect,
    raw: &Value,
    model: &str,
    stream: bool,
    strip_provider: bool,
) -> Value {
    let mut out = raw.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    if strip_provider {
        obj.remove("provider");
    }
    obj.insert("model".into(), Value::String(model.to_string()));
    match dialect {
        Dialect::OpenAiResponses => {
            // Codex rejects stored responses ("Store must be set to false").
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
                // Usage only arrives in the final chunk when asked for explicitly.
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
        // Upstream-only: the proxy never forwards an inbound CCA or Qoder body.
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => {}
    }
    obj.insert("stream".into(), Value::Bool(stream));
    out
}

/// Outbound URL + dialect for a candidate's provider. Public so the admin probe uses
/// exactly the same routing rules as the hot path.
/// The upstream base a relay needs to rebuild this attempt's URL:
/// `https://api.groq.com/openai/v1/chat/completions` -> `https://api.groq.com/openai/v1`.
/// `None` when the URL does not end in a chat endpoint, in which case the send stays direct
/// rather than asking a relay to guess.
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

/// Provider's native endpoint for the inbound dialect, when it has one.
fn native_url(spec: &ProviderSpec, inbound: Dialect) -> Option<&'static str> {
    match inbound {
        Dialect::AnthropicMessages => spec.messages_url,
        Dialect::OpenAiResponses => spec.responses_url,
        // `base_url` speaks Chat only when the provider's native dialect is Chat.
        // Codex exposes a Responses URL as its base; claiming it speaks Chat sent a
        // chat-completions body to the Responses endpoint.
        Dialect::OpenAiChat if spec.default_dialect == Dialect::OpenAiChat => Some(spec.base_url),
        Dialect::OpenAiChat => None,
        Dialect::OpenAiEmbeddings => None,
        // Both are upstream-only: the provider's base is an origin, and the transport
        // builds the real URL (project id / COSY query) per attempt.
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => None,
    }
}

/// Outbound URL and the dialect that URL speaks.
///
/// A connection's `base_url_override` always wins: it is the deployment's statement about
/// where this account's traffic goes (self-hosted gateway, regional endpoint, mock). The
/// native endpoint's path is grafted onto the override's origin, so a provider that speaks
/// the inbound dialect keeps being talked to in that dialect.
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
    // Manifest-declared query parameters (`api-version` and friends). A parameter the
    // connection's own URL already sets wins, which is how a tenant pins a version.
    (rrouter_auth::with_query(&url, spec), dialect)
}

/// Keep the native endpoint's path but move it to the override's origin, so tests and
/// self-hosted gateways can redirect a provider without lying about its dialect.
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

/// Outbound headers for one upstream call: the provider's auth and static headers, plus
/// the client's own protocol headers that this provider declares it understands.
///
/// `client` is the inbound request's header map. Only names in
/// [`ProviderSpec::passthrough_headers`] are read at all (`anthropic-beta` for the
/// Claude/Anthropic surface, `openai-beta` for OpenAI's), so a client's `authorization`,
/// `x-api-key`, `cookie` or `host` can never reach a provider. A header the gateway
/// already set is unioned, never replaced, so neither side's beta flags are lost.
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

/// Stable `x-opencode-session` for one conversation.
///
/// OpenCode asks clients for a stable conversation id and rejects a missing header. A
/// native client header wins when it is a sane value; otherwise the gateway hashes its
/// conversation affinity into the `ses_<32 hex>` shape OpenCode uses.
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
        // Writing a two-digit hex byte into a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Conversation id the client sent, when it sent one.
///
/// Several CLIs name the same idea differently, and the gateway records whichever
/// header the client actually used. Nothing is invented: a client that sends no id gets
/// `None`, so the log never shows a session for a request that had none.
fn session_id_of(headers: Option<&HeaderMap>) -> Option<String> {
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

/// Effort the client asked the model to think with, when the body names one.
///
/// The three shapes are OpenAI chat (`reasoning_effort`), OpenAI Responses
/// (`reasoning.effort`) and Anthropic (`output_config.effort`). Anthropic's
/// `thinking.budget_tokens` is a budget, not an effort, so it is not recorded here.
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

/// Provider headers with nothing of the client's added, for calls that have no inbound
/// request (the admin probe).
fn request_headers(spec: &ProviderSpec, creds: &Credentials) -> Result<axum::http::HeaderMap> {
    outbound_headers(spec, creds, None)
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
    // A 429/503/413 body that states its own retry delay (Gemini `RetryInfo.retryDelay`,
    // anchored prose "try again in Ns") is authoritative for the breaker cooldown when the
    // header said nothing — the parity gap-4 hint, clamped to 24 h. Restricted to throttle /
    // overload statuses so 4xx/5xx error text is never misread as a cooldown.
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

/// The error one upstream answer becomes.
///
/// Almost every answer is an ordinary [`Error::Upstream`], pass-through for the client.
/// A subscription provider can also refuse the *account* itself, which the dispatcher and
/// the connection row must treat differently, so that class is read here — next to the
/// body it comes from — and carried as [`Error::AccountRefused`].
///
/// `rate_limited` is `true` when the answer carried `anthropic-ratelimit-*` headers: a
/// `429` with them is a real throttle and must stay an ordinary error, which is the whole
/// reason the classifier is told about them.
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

/// `true` when this candidate may be dispatched. A custom provider's address lives on
/// its accounts, so an account with no override would silently use the compiled
/// protocol's own host.
fn custom_base_present(
    state: &AppState,
    provider: &str,
    creds: &rrouter_auth::Credentials,
) -> bool {
    !state.provider_is_custom(provider) || creds.base_url_override.is_some()
}

/// `true` when this candidate's provider cannot answer non-streaming requests.
fn stream_only(state: &AppState, candidate: &Candidate) -> bool {
    state
        .provider_spec(&candidate.provider)
        .is_some_and(|spec| spec.stream_only)
}

/// `true` when `candidate` targets a public-catalog free model (anonymous OpenCode, keyed
/// OpenCode public-catalog free row, or an OpenRouter `:free` model).
///
/// Gated cheaply first so paid candidates (including paid OpenRouter models like
/// `anthropic/claude-sonnet-4` and every non-public provider) pay zero store reads.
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

/// One cache lookup: the hashed key plus the exact model id and wire dialect it was
/// built from. A response may only be stored under it when the candidate that answered
/// matches both, so a fallback to a different model never poisons the entry.
#[derive(Debug, Clone)]
struct CacheKey {
    hash: String,
    model: String,
    /// Provider the plan would call first: the semantic cache scope dimension.
    provider: String,
    dialect: Dialect,
}

/// The exact-cache scope of the caller: the key that will be billed for the answer.
///
/// A stored body is only ever served back to the credential that produced it. The cache
/// key otherwise hashes the request alone, so any other key — on another team, or with
/// another owner — sending the identical body would be served the first one's response
/// bytes. Anonymous traffic has no key and keeps the single shared bucket it already had.
fn cache_scope(caller: &Caller) -> String {
    caller.key_id().map(|id| id.to_string()).unwrap_or_default()
}

/// Write `value` with object keys sorted, so two spellings of the same JSON request
/// hash to the same key. Arrays keep their order: message and tool order are part of
/// the request. Scalars are rendered by `serde_json`, so numbers keep their value.
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("a JSON string always serializes"));
                out.push(':');
                write_canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// `x-rrouter-cache: bypass` skips the read *and* the write: a bypassed request never
/// observes a stored response and never extends one.
fn cache_bypassed(headers: &HeaderMap) -> bool {
    headers
        .get(CACHE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("bypass"))
}

/// A JSON body that is already serialized, so the bytes stored in the cache and the
/// bytes the client receives are the same string.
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

/// A stored response: same JSON body the original client received, plus the header
/// that tells this client it came from the cache (`hit` or `semantic-hit`).
fn cached_response(body: String, label: &'static str) -> Response {
    let mut resp = json_text_response(body);
    insert_cache_header(&mut resp, label);
    resp
}

/// Serve one cache hit — exact or semantic — through the same policy path a fresh
/// response takes.
///
/// A stored body is client-facing JSON, so it is still subject to this key's output
/// guardrails (a guardrail added after the row was written must not be bypassed) and to
/// on-the-way-out redaction. The usage row is a zero-token cache-hit row: the upstream
/// was not called for this request.
#[allow(clippy::too_many_arguments)]
async fn serve_cache_hit(
    state: &Arc<AppState>,
    caller: &Caller,
    candidate: &Candidate,
    model: &str,
    inbound: Dialect,
    key_id: Option<Uuid>,
    trace: &RequestTrace,
    started: Instant,
    body: String,
    label: &'static str,
    redact_pii: bool,
) -> Result<Response> {
    // Take the hold once: a guardrail refusal and the cache-hit row share it, and the
    // local handle keeps it alive until `record_cache_hit` moves it into the writer.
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
            budget_hold: budget_hold.clone(),
        };
        guard_output(state, policy, &body, &recorded)?;
    }
    crate::metrics::cache_hit();
    trace.set_provider(&candidate.provider);
    record_cache_hit(
        state,
        candidate,
        model,
        inbound,
        key_id,
        trace,
        started,
        budget_hold,
    );
    // A cached body may have been written by a key without redaction (or before this
    // policy existed): re-redact on the way out. Idempotent.
    let body = if redact_pii {
        let (redacted, report) = crate::redaction::redact(&body);
        if report.redacted {
            crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
            tracing::debug!(stage = "output", %report, "pii redacted from cache");
        }
        redacted.into_owned()
    } else {
        body
    };
    Ok(cached_response(body, label))
}

/// One usage row for a cache hit: the request happened and is joinable to the activity
/// log by the `x-request-id` the client saw, but it cost nothing. Tokens stay zero —
/// no prompt was sent and nothing was generated, so inventing usage here would corrupt
/// spend, budgets and TPM accounting.
#[allow(clippy::too_many_arguments)]
fn record_cache_hit(
    state: &AppState,
    candidate: &Candidate,
    model: &str,
    inbound: Dialect,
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
            streamed: false,
            error: None,
            requested_model: meta.requested_model,
            finish_reason: None,
            reasoning_effort: meta.reasoning_effort,
            reasoning_tokens: 0,
            session_id: meta.session_id,
            fallback_reason: meta.fallback_reason,
            unrouted_reason: None,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
        },
        budget_hold,
    );
}

/// Which dialect the opened stream speaks, and the model id to label it with.
struct StreamRoute {
    upstream: Dialect,
    client_model: String,
}

/// An opened upstream byte stream. `Wire` re-derives the dialect from the route, so the
/// stream itself only needs to stay Send + 'static.
struct OpenStream {
    bytes: ByteStream,
}

impl Stream for OpenStream {
    type Item = Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes>>> {
        self.bytes.as_mut().poll_next(cx)
    }
}

/// An attempt that produced no response, with the upstream's answer when there was one.
///
/// The body is kept alongside the client-facing error so the caller can repair the request
/// it was rejected for; [`Error::Upstream`] keeps a truncated, possibly redacted copy.
struct Failure {
    error: Error,
    /// Status and raw body of the last upstream answer. `None` after a transport failure,
    /// which nothing can repair.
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

/// Per-request attempt state, shared across fallback attempts.
struct Attempt<'a> {
    state: &'a Arc<AppState>,
    inbound: Dialect,
    canonical: ChatRequest,
    /// The client's body, untouched. Same-dialect requests are forwarded from this,
    /// because the canonical model cannot represent every protocol feature.
    raw: &'a Value,
    /// Body the provider can accept unmodified because it speaks the inbound dialect.
    /// Upstream must stream even if the client asked for one JSON response.
    upstream_stream: bool,
    /// Request id and attempt counter shared by every attempt of this request.
    trace: &'a RequestTrace,
    /// The body carried a `provider` object that the gateway consumed as routing policy:
    /// strip it before the body reaches an upstream, which has no use for it and may
    /// reject the field outright.
    strip_provider: bool,
    /// The client's inbound headers, for the protocol headers a provider opts into
    /// forwarding (see [`outbound_headers`]). `None` for the admin probe, which has no
    /// client.
    client_headers: Option<&'a axum::http::HeaderMap>,
    /// The paying key opted into PII redaction: provider error text is redacted before it
    /// is stored or returned, because an upstream error can echo the prompt.
    redact_pii: bool,
    /// Connections whose credential this request has already refreshed after a `401`.
    ///
    /// One recovery per account per request, never per attempt: the dispatcher retries a
    /// retryable failure on the same candidate, and a second forced refresh would rotate
    /// the refresh token again — spending a single-use token twice is what takes the
    /// connection down. A second account rejected in the same request is a different
    /// credential and gets its own recovery.
    recovered: Mutex<Vec<Uuid>>,
    /// Per-candidate outbound dialect overrides recorded by [`Self::prepare`] (for
    /// chat-only free OpenCode models called via `/v1/responses`).
    resolved_dialects: Mutex<std::collections::HashMap<(Uuid, String), Dialect>>,
}

impl Attempt<'_> {
    /// Wrap an upstream failure, redacting the text first when the key opted in: a
    /// provider error often echoes part of the prompt, and this string is both stored on
    /// the usage row and returned to the client.
    ///
    /// A subscription answer that names an *account* refusal becomes
    /// [`Error::AccountRefused`] instead of a generic upstream error: the dispatcher then
    /// fails over without retrying this account, and [`RequestTrace::time`] retires a
    /// permanently refused one. `rate_limited` is the answer's own rate-limit-header hint
    /// (see [`answered`]), captured before the body was consumed.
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

    /// Dialect the upstream speaks for this candidate and inbound path.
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

    /// Build the upstream body for one attempt: extra CCA envelope fields are dropped on
    /// top of the ones this connection already rejected (`sessionId` is undocumented, so it
    /// is built in by default and removed only where an upstream said it does not exist).
    /// Never mutates the canonical request, so concurrent attempts all see the client's
    /// original values.
    fn outbound_dropping(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        extra: &[&'static str],
    ) -> Result<Value> {
        self.body_for(
            candidate,
            prepared.dialect,
            prepared.project.as_deref(),
            prepared.qoder.as_ref(),
            extra,
        )
    }

    /// The one body builder. Only the cache key passes `qoder: None`, and it never asks for
    /// a dialect that needs per-attempt state; `extra` (CCA envelope repairs) never applies
    /// to Qoder, whose envelope has no repairable field.
    fn body_for(
        &self,
        candidate: &Candidate,
        dialect: Dialect,
        project: Option<&str>,
        qoder: Option<&QoderPrepared>,
        extra: &[&'static str],
    ) -> Result<Value> {
        if dialect == Dialect::QoderAgent {
            let qoder = qoder.ok_or_else(|| {
                Error::Translation("qoder needs the account's fetched model_config".into())
            })?;
            let mut request = self.canonical.clone();
            request.model = candidate.model.clone();
            return rrouter_translate::qoder::build_request(
                &request,
                &rrouter_translate::qoder::Envelope {
                    model: &qoder.model,
                    model_config: &qoder.model_config,
                    session_id: &qoder.session_id,
                },
            );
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
            return Ok(rrouter_translate::google_cca::without_fields(
                envelope, &dropped,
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
            // The provider, not the canonical model, decides how the output cap is
            // spelled (`max_tokens` vs `max_completion_tokens`) and what to send when the
            // client named none. `cache_key` goes through this same call, so a cached
            // entry always matches the bytes this attempt would send.
            let wire = self.provider(candidate)?.wire_profile();
            rrouter_translate::build_request_with(dialect, &request, self.upstream_stream, &wire)?
        };
        drop_unsupported_sampling(&candidate.provider, &mut body);
        // Anthropic's subscription models are gated on the request looking like Claude
        // Code; the fingerprint is part of the body, so it belongs here and in the key.
        if dialect == Dialect::AnthropicMessages {
            crate::claude_code::inject_identity(self.provider(candidate)?, &mut body);
        }
        Ok(body)
    }

    /// Identity of the exact upstream request this attempt would send for `candidate`.
    ///
    /// The key covers the caller's `scope` (see [`cache_scope`]) and the canonical
    /// request the gateway would put on the wire — the resolved model (already patched
    /// into the body), messages, system, tools, sampling fields, and any dialect
    /// passthrough — plus both dialects. Two requests share an entry only when the same
    /// key sends the same request to the same API in the same shape.
    ///
    /// A per-key model mapping is deliberately *not* part of the key: a mapping changes
    /// routing, and that routing is already baked into the resolved model and dialect.
    fn cache_key(&self, candidate: &Candidate, scope: &str) -> Result<CacheKey> {
        let dialect = self.route_dialect(candidate);
        if dialect == Dialect::GoogleCodeAssist || dialect == Dialect::QoderAgent {
            return Err(Error::Translation(format!(
                "{dialect} envelopes are request-scoped and not cacheable"
            )));
        }
        let body = self.body_for(candidate, dialect, None, None, &[])?;
        let mut canonical = String::with_capacity(1024);
        canonical.push_str(scope);
        canonical.push('\n');
        canonical.push_str(self.inbound.as_str());
        canonical.push('\n');
        canonical.push_str(dialect.as_str());
        canonical.push('\n');
        write_canonical(&body, &mut canonical);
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

            // Short-circuit free-tier candidates whose `(connection, provider)` already hit
            // a provider-wide `FreeUsageLimitError` or OpenRouter platform cap so one
            // exhausted IP/key does not waste upstream calls across multiple free models.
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

            // Proactive provider-wide daily cap (OpenRouter 1000/day): skip a drained
            // account *before* spending an attempt, rather than after a 429.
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

            // Proactive per-model daily park and RPD/TPD/RPM/TPM caps (gap 2).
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

        // Anonymous keyless free-tier send (OpenCode Zen `Bearer public`): strictly guarded
        // to verified public-catalog free models so it can never be used for a paid model.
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
                let session = opencode_session(self.client_headers, affinity_of(&self.canonical));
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
        // The refresh is an authenticated call on this account's credential, so it leaves
        // through this account's proxy too; a token minted from another address is exactly
        // the inconsistency that suspends accounts.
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

        // Whole-key free-mode accounts (Groq, Cerebras, Gemini, Mistral) carry free_mode=true
        // on the credential; a paid key on those providers (free_mode=false) is never gated
        // by free-tier per-model RPD/TPM/TPD limits.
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
            // Egress is chosen before the send. The member's own secret authenticates the
            // relay hop (`Authorization`), while the account's credential travels in
            // `x-edge-key` for the relay to forward upstream. Paid sends never reach this
            // branch.
            self.route_via_egress(candidate, &mut prepared, trace, true);
        }
        Ok(prepared)
    }

    /// Rewrite a free-mode attempt to leave through a pool member, when one is eligible.
    ///
    /// Only OpenAI-chat attempts qualify: a CCA/Qoder envelope is provider-specific and
    /// cannot be relayed by a generic OpenAI-compatible worker. The account's proxy client
    /// is replaced by the direct one — egress identity is the member's, not the account's.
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
        // The built-in relay's default chain is empty: it needs the selected upstream as
        // `x-edge-target`, derived from the URL the account would have been sent to.
        let target = prepared.urls.first().and_then(|url| egress_target(url))?;
        // The attempt's own upstream credential (account key, or the `Bearer public`
        // placeholder of an anonymous free send). It travels in `x-edge-key`, never as the
        // relay's own bearer, so the relay cannot substitute its PROXY_KEY upstream.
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
        // Keep the account's own target: a relay that rejects our credential must not
        // turn into an account failure, so the attempt can be replayed directly.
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

    /// The rest of [`Self::prepare`], for a caller that already holds this attempt's
    /// credentials.
    ///
    /// The `401` recovery path takes this entry point with the values the refresh returned
    /// instead of re-entering [`Self::prepare`]: asking [`crate::state::AppState::refresher`]
    /// again would consult the expiry, which a token endpoint that omits `expires_in`
    /// leaves stale, and a second refresh there would rotate the token a second time.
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
        // Resolved once per attempt: a proxy URL the client cannot accept fails *this*
        // candidate, and the dispatcher moves on to an account that can leave.
        let http = self.state.http_for(creds)?;
        if is_google_cca(&candidate.provider) {
            let project = cca_project(creds)?;
            // A credential override is a deployment/test statement about where this
            // account goes; the env override applies only to the built-in daily host.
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
            // Chat-only OpenCode free models do not support `/inference/openai/v1/responses`:
            // translate to OpenAI Chat so `/v1/responses` clients still succeed.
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
        // OpenCode Go rejects requests without a session id (`MissingSessionID`). The
        // affinity hash is stable for one conversation and unique across conversations,
        // which is exactly the routing/prompt-cache key OpenCode asks for.
        if matches!(candidate.provider.as_str(), "opencode" | "opencode-go") {
            let session = opencode_session(self.client_headers, affinity_of(&self.canonical));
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

    /// Prepare one Qoder attempt: resolve the COSY signer, fetch (or reuse) the account's
    /// `model_config` for the model, and build the headers the envelope always carries.
    ///
    /// The signature itself is *not* built here: it covers the encoded body bytes, which the
    /// repair loop can rebuild, so [`Self::post_with_fallback`] signs each send.
    async fn prepare_qoder(
        &self,
        spec: &'static ProviderSpec,
        creds: &Credentials,
        candidate: &Candidate,
        trace: &AttemptTrace,
        http: reqwest::Client,
    ) -> Result<Prepared> {
        let signer = rrouter_auth::qoder::resolve(&http, creds).await?;
        // An override is a deployment/test statement about where this account's traffic
        // goes; otherwise the resolved token picks the origin: job tokens are served by
        // api2, device tokens by api3.
        let base = creds
            .base_url_override
            .as_deref()
            .map(|base| base.trim().trim_end_matches('/').to_string())
            .unwrap_or_else(|| rrouter_translate::qoder::base_for(&signer.token).to_string());
        // A client may write `qoder/<key>`; the envelope wants the bare catalog key.
        let model = candidate
            .model
            .strip_prefix("qoder/")
            .unwrap_or(&candidate.model)
            .to_string();
        // A model this account's catalog does not list is a hard error here, never a
        // request the upstream would answer with a different model.
        let model_config = rrouter_auth::qoder::model_config(&http, &signer, &base, &model).await?;
        let mut headers = outbound_headers(spec, creds, self.client_headers)?;
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/event-stream"),
        );
        // gzip makes Qoder's CDN validate the signature against the compressed body.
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

    /// POST one attempt, trying the CCA production fallback after a transport failure or
    /// a 5xx. Only safe before any successful response body was consumed: the streaming
    /// path has committed nothing at this point, so the retry cannot duplicate output.
    async fn post_with_fallback(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        wire: &Value,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut transport: Option<Error> = None;
        let mut last_server_error: Option<(u16, Bytes, Option<u64>)> = None;
        for url in &prepared.urls {
            let sent = Instant::now();
            // COSY signs the *obfuscated* body bytes, so the body is encoded and the
            // signature rebuilt for every send: a fallback URL, a repaired envelope or a
            // retry must never replay an earlier signature (the upstream answers 403 /
            // code 103 for a reused requestId).
            let (headers, body) = match &prepared.qoder {
                Some(qoder) => match signed_qoder_body(prepared, qoder, url, wire) {
                    Ok((headers, body)) => (headers, Some(body)),
                    Err(error) => return Err(Box::new(Failure::transport(error))),
                },
                None => (prepared.headers.clone(), None),
            };
            let mut request = prepared
                .http
                .post(url)
                .headers(headers)
                .timeout(self.state.request_timeout());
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
                    // Read before the body is consumed: these headers are the only thing
                    // that tells a real throttle from the subscription gate's fake 429,
                    // and `Retry-After` drives the breaker cooldown on OpenCode 429s.
                    let rate_limited = carries_rate_limit_headers(resp.headers());
                    let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
                    let bytes = resp
                        .bytes()
                        .await
                        .map_err(|e| Box::new(Failure::transport(transport_error(e))))?;
                    // Feed the pool's breaker. A relay refusal (`edge_relay_*`) is the
                    // member's failure, never the account's: quarantine it and replay the
                    // account's own target directly, so the dispatcher never sees a 401 it
                    // would charge to a healthy account for 300 s.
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
                                return Box::pin(
                                    self.post_with_fallback(candidate, &fallback, wire),
                                )
                                .await;
                            }
                        } else {
                            // 429/5xx/transport trips the breaker after three in a row.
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
            // 5xx only: a `429` took the branch above, and no refusal class is ever read
            // from a server error (see the 5xx guard in the classifiers).
            let error = self.upstream_error(candidate, status, &bytes, false, retry_after);
            return Err(Box::new(Failure::answer(error, status, bytes)));
        }
        Err(Box::new(Failure::transport(transport.unwrap_or_else(
            || Error::Transport("no upstream endpoint".into()),
        ))))
    }

    /// POST this attempt's envelope, repairing it when an upstream rejects an undocumented
    /// top-level field.
    ///
    /// The resend belongs to the same attempt: it never spends a fallback candidate, and it
    /// happens before a byte reaches the client on either path, so the buffered body and
    /// the SSE stream stay consistent. Exactly one repair is allowed per request — a second
    /// 400 is the upstream's answer, not another invitation to guess — and a repair that
    /// works is remembered per provider+connection, so the next request omits the field
    /// without paying for a probe.
    ///
    /// A failure keeps the upstream's status and body ([`Failure::answer`]) rather than only
    /// the client-facing error: the credential-recovery step above needs the status to tell
    /// a rejected bearer from every other refusal.
    async fn post_repairing(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut repair: Vec<&'static str> = Vec::new();
        loop {
            // A body that cannot be built never reached the upstream, so it carries no answer.
            let wire = self
                .outbound_dropping(candidate, prepared, &repair)
                .map_err(|error| Box::new(Failure::transport(error)))?;
            let failure = match self.post_with_fallback(candidate, prepared, &wire).await {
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

    /// Fields to drop for one more try, or `None` when this answer is final.
    ///
    /// Only a `400` on the CCA dialect can be repaired: the upstream must name a top-level
    /// envelope field, that field must still be in the wire, and nothing under `request`
    /// ever qualifies (see [`rrouter_translate::google_cca::rejected_fields`]).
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

    /// One candidate's upstream response, including the credential-recovery resend.
    ///
    /// Every byte the client may see is produced from what this returns, so this is the one
    /// place a rejected bearer can still be replaced: [`Self::post_repairing`] has read at
    /// most the status line and an error body, and nothing has been forwarded.
    async fn attempt_response(
        &self,
        candidate: &Candidate,
        trace: &AttemptTrace,
    ) -> Result<(reqwest::Response, Dialect)> {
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

    /// Turn an upstream `401` on an OAuth connection into one refresh and one resend.
    ///
    /// Claude Code rotates the refresh token on use, so the moment the user's own install
    /// refreshes, the bearer this gateway holds is dead while its expiry still looks fine.
    /// Without this step a healthy account answers `401` until an operator re-authenticates
    /// by hand; that is the "account looks broken" loop that spends a subscription.
    ///
    /// The recovery is deliberately one refresh and one resend:
    /// * one, because a second `401` is the account's answer, not an invitation to try
    ///   again, and every resend of a *rotating* refresh token risks invalidating the
    ///   connection for good;
    /// * pre-stream, because the retry replaces the whole response. [`Failure`] only exists
    ///   below `200`: once a stream has started the status is already `200` and a mid-stream
    ///   error is forwarded to the client as the upstream sent it, never retried;
    /// * replayable, because the attempt rebuilds its body from the canonical request
    ///   ([`Self::body_for`]) for every send, so the resend is the same request with a new
    ///   bearer rather than a replay of the client's bytes.
    ///
    /// An API-key connection has no credential to renew, so its `401` is reported as-is.
    async fn recover_rejection(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        trace: &AttemptTrace,
        failure: Box<Failure>,
    ) -> Result<(reqwest::Response, Dialect)> {
        let Some((status, _)) = failure.answer.as_ref() else {
            // A transport failure carries no upstream verdict, so there is no rejection to
            // recover from.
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

    /// Claim this request's one credential recovery for `connection`.
    ///
    /// The dispatcher retries a retryable failure on the same candidate, so without this the
    /// same `401` would refresh twice in one request and spend the rotated refresh token —
    /// the very way a connection is lost. Distinct accounts keep distinct entries: a second
    /// account rejected in the same request is a different credential and is recovered.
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

    /// Non-streaming attempt.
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
        let bytes = resp.bytes().await.map_err(transport_error)?;
        let value: Value = serde_json::from_slice(&bytes)?;
        rrouter_translate::parse_response(dialect, &value)
    }

    /// Streaming attempt. A non-2xx upstream fails before any byte is committed, so the
    /// dispatcher can still fall back to the next candidate.
    async fn open_stream(&self, candidate: Candidate) -> Result<ByteStream> {
        self.trace
            .time(self.state, candidate, |c, trace| {
                self.open_stream_inner(c, trace)
            })
            .await
    }

    async fn open_stream_inner(
        &self,
        candidate: Candidate,
        trace: std::sync::Arc<AttemptTrace>,
    ) -> Result<ByteStream> {
        let (resp, dialect) = self.attempt_response(&candidate, &trace).await?;
        if dialect == Dialect::QoderAgent {
            return qoder_stream(resp).await;
        }
        let content_type = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        // Some OpenAI-compatible providers ignore `stream: true` and answer with one JSON
        // body. Forwarding those bytes to the SSE decoder produces an empty, successful
        // stream; convert the body to chat-completion chunks instead. CCA gets the same
        // treatment by wrapping its JSON as one `data:` frame for its own decoder.
        if content_type.starts_with("application/json")
            && matches!(dialect, Dialect::OpenAiChat | Dialect::GoogleCodeAssist)
        {
            let body: Value = resp.json().await.map_err(transport_error)?;
            if dialect == Dialect::OpenAiChat {
                let frames = json_chat_as_sse(&body, &candidate.model);
                return Ok(Box::pin(OpenStream {
                    bytes: Box::pin(futures_util::stream::once(async move { Ok(frames) })),
                }));
            }
            let frame = format!(
                "data: {}\n\n",
                serde_json::to_string(&body).unwrap_or_else(|_| "{}".into())
            );
            return Ok(Box::pin(OpenStream {
                bytes: Box::pin(futures_util::stream::once(
                    async move { Ok(Bytes::from(frame)) },
                )),
            }));
        }
        Ok(Box::pin(OpenStream {
            bytes: Box::pin(resp.bytes_stream().map(|c| c.map_err(transport_error))),
        }))
    }
}

/// A non-streaming OpenAI chat body as the SSE frames a streaming client expects: one
/// content chunk, one finish chunk, `[DONE]`.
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

/// Stable canary seed for one request: the conversation's affinity when the caller has
/// one (a chat turn keeps its side of an A/B), otherwise a hash of the request id, which
/// is fixed for the life of the request.
fn canary_seed_for(trace: &RequestTrace, affinity: Option<u64>) -> u64 {
    affinity.unwrap_or_else(|| rrouter_router::canary_seed(trace.request_id.as_bytes()))
}

/// Records an attempt that was cancelled before it produced a verdict.
///
/// Dropped when the send future is dropped — a hedged loser, or a client disconnect
/// during the headers phase. Status `499` means "sent, no verdict"; the number and start
/// time are the ones the attempt was dispatched with, so attempt numbering stays
/// contiguous even though the send never finished.
struct AttemptAbort<'a> {
    trace: &'a RequestTrace,
    state: &'a Arc<AppState>,
    candidate: Candidate,
    /// The attempt's child context, so the aborted row names the span that was forwarded.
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

/// Per-request bookkeeping: the id the client sees, the attempt counter that numbers
/// the attempt log, and the labels the request-level metrics need.
///
/// One trace is shared by every fallback attempt of one client request, so the rows it
/// writes can be read back in dispatch order under a single id. A final failure also
/// writes one terminal usage row, so the dashboard can show the client-facing reason.
/// One attempt's trace data, as forwarded upstream: the child span plus the inbound
/// `tracestate` when (and only when) the traceparent was accepted. Owned so the send
/// future can hold it across await points.
#[derive(Clone)]
struct AttemptTrace {
    context: crate::telemetry::TraceContext,
    tracestate: Option<String>,
}

/// Inject this attempt's W3C headers into provider headers.
///
/// `insert` semantics on purpose: a provider's static header cannot be duplicated, and an
/// inbound client `traceparent` is never copied — the value is always our child span. The
/// `tracestate` is forwarded only when the inbound traceparent was accepted.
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
    /// Dialect the client spoke, for the dialect-specific rate-limit header names.
    inbound: Dialect,
    /// W3C trace context: the inbound trace continued, or a fresh one. Shared by every
    /// attempt of this request; each attempt mints a child span.
    trace: crate::telemetry::TraceContext,
    /// Inbound `tracestate`, kept only when the traceparent was accepted. Forwarded
    /// verbatim with every attempt's child; absent when the context was generated.
    tracestate: Option<String>,
    /// The request span: one per client request, the parent of every attempt span. It
    /// exists even without the `otel` feature (an inactive span costs almost nothing),
    /// so enabling export needs no request-path change.
    span: tracing::Span,
    /// Next attempt number; also gives the label of the last one.
    attempts: AtomicU32,
    /// Whether this request got past `authenticate`. A failure raised before that point
    /// has no caller to attribute a usage row to, and is the one failure an unauthenticated
    /// client can produce at will, so [`RequestTrace::fail_at`] writes no row for it.
    authenticated: AtomicBool,
    /// Milliseconds from sending the upstream request to its response headers. Set by
    /// every dispatch attempt and read once the winner is known.
    upstream_ms: AtomicU32,
    /// Budget locks for this request. Taken by admission, moved into the response/record
    /// path so the lock outlives the handler; a request that fails early drops it here.
    budget_hold: Mutex<Option<Arc<crate::state::BudgetHold>>>,
    inner: Mutex<TraceLabels>,
}

#[derive(Default)]
struct TraceLabels {
    /// Model the client asked for, empty until the body is parsed.
    model: String,
    /// Model the client named before key mapping, alias or combo resolution.
    requested_model: Option<String>,
    /// Effort the client asked the model to think with, when it asked.
    reasoning_effort: Option<String>,
    /// Conversation id the client sent, when it sent one.
    session_id: Option<String>,
    /// Reason this request fell back to the free pool (`"quota"`, `"rate_limit"`,
    /// `"payment_required"`), or `None` for direct routing.
    fallback_reason: Option<String>,
    /// The ref routing dispatched on after alias and combo resolution, once a plan was
    /// built. `None` while the request has not planned (and forever, if it never did).
    resolved_ref: Option<String>,
    /// Resolution steps, one line each (`combo main (fallback): …`, `alias a -> b`).
    route_trail: Vec<String>,
    /// Provider of the most recent attempt, empty before any dispatch.
    provider: String,
    /// Account the most recent attempt went through. A request that fails after dispatch
    /// belongs to the account that answered it, not to an unattributed bucket.
    connection: Option<Uuid>,
    /// Gateway key that paid for the request.
    key: Option<Uuid>,
    /// What the key may still spend, once admission succeeded. `None` before admission
    /// (and for anonymous traffic), so an error raised earlier carries no rate headers.
    limits: Option<RateLimits>,
}

impl RequestTrace {
    /// Start the request's span from the client's headers.
    ///
    /// A valid `traceparent` continues that trace with the inbound span as parent; an
    /// absent or invalid one starts a fresh trace (the fallback is counted in
    /// `telemetry`). Never fails: a broken header must not fail a request.
    fn new(request_id: Uuid, inbound: Dialect, headers: Option<&HeaderMap>) -> Self {
        let traceparent = headers
            .and_then(|headers| headers.get("traceparent"))
            .and_then(|value| value.to_str().ok());
        let tracestate = headers
            .and_then(|headers| headers.get("tracestate"))
            .and_then(|value| value.to_str().ok());
        let started = crate::telemetry::start(traceparent, tracestate);
        let labels = TraceLabels {
            session_id: session_id_of(headers),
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
            upstream_ms: AtomicU32::new(0),
            budget_hold: Mutex::new(None),
            inner: Mutex::new(labels),
        }
    }

    /// The request-scoped labels a usage row records: what the client asked for, and
    /// which conversation it belonged to.
    fn meta(&self) -> RequestMeta {
        let labels = self.labels();
        RequestMeta {
            requested_model: labels.requested_model.clone(),
            reasoning_effort: labels.reasoning_effort.clone(),
            session_id: labels.session_id.clone(),
            fallback_reason: labels.fallback_reason.clone(),
        }
    }

    fn set_fallback_reason(&self, reason: Option<&str>) {
        self.labels().fallback_reason = reason.map(str::to_string);
    }

    /// Record how this request reached its targets: the steps (combo, alias) and the ref
    /// routing dispatched on. Together with `requested_model` this is the whole answer to
    /// "asked X, resolved through Y, tried Z" that the inspector shows.
    fn label_plan(&self, plan: &Plan) {
        let mut labels = self.labels();
        labels.resolved_ref = Some(plan.model.clone());
        labels.route_trail = plan.route.iter().map(|step| step.summary()).collect();
    }

    fn resolved_ref(&self) -> Option<String> {
        self.labels().resolved_ref.clone()
    }

    /// The resolution steps as one newline-separated text, or `None` when there were none
    /// (a bare id or `provider/model` that needed no lookup).
    fn route_trail(&self) -> Option<String> {
        let trail = self.labels().route_trail.join("\n");
        (!trail.is_empty()).then_some(trail)
    }

    /// The 32-hex trace id the client sees as `x-trace-id`.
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
        // A poisoned lock only means another task panicked; the labels are still whole.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_key(&self, key: Option<Uuid>) {
        self.labels().key = key;
    }

    /// Authenticate the request and mark the trace as identified.
    ///
    /// The mark is what lets [`Self::fail_at`] tell a refusal it may record from one it
    /// must not: a request that never authenticated has no caller to attribute a usage
    /// row to, and a rejected attempt is the one write anyone who can reach a `/v1` route
    /// can drive without a credential.
    async fn authenticate(&self, state: &AppState, headers: &HeaderMap) -> Result<Caller> {
        let caller = state.authenticate(headers).await?;
        self.set_key(caller.key_id());
        self.authenticated.store(true, Ordering::Relaxed);
        Ok(caller)
    }

    /// Remember what the key may still spend. Called once, right after admission.
    fn set_rate_limits(&self, limits: RateLimits) {
        self.labels().limits = Some(limits);
    }

    /// Attach the rate-limit headers admission produced.
    ///
    /// Two vocabularies, one source: OpenAI-style `x-ratelimit-*` for every inbound
    /// dialect, and Anthropic's `anthropic-ratelimit-*` as well when the client speaks
    /// Messages (its SDK reads only those). A limit the key does not have is omitted
    /// rather than reported as zero. Budgets use `x-rrouter-budget-remaining-*` because
    /// they are durable spend, not a per-minute window.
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
        // 0 means "not measured"; a sub-millisecond local answer still happened.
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

    /// Remember the model the client itself named, before key mapping or aliasing. The
    /// pair `requested_model` / `model` is what lets the log say "asked X, served Y".
    fn set_requested_model(&self, model: &str) {
        self.labels().requested_model = Some(model.to_string());
    }

    /// Remember the thinking effort the body asked for, when it named one.
    fn set_reasoning_effort(&self, body: &Value) {
        self.labels().reasoning_effort = reasoning_effort_of(body);
    }

    /// Label the request with the provider that would have served it. A cache hit has
    /// no attempt, so this is the only provider signal its counters would otherwise
    /// lose.
    fn set_provider(&self, provider: &str) {
        self.labels().provider = provider.to_string();
    }

    /// Number this attempt (1-based, dispatch order) and start its stopwatch.
    fn next_attempt(&self) -> (u32, Instant) {
        (
            self.attempts.fetch_add(1, Ordering::Relaxed) + 1,
            Instant::now(),
        )
    }

    /// Record one finished attempt: its row, its counter, and the last-tried provider.
    // The identity of the attempt (target, child span, number, start) plus its outcome is
    // deliberately one call: splitting it would let a caller log a row with a different
    // span than the one forwarded.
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
        // The ids make one request's fallbacks joinable, and they match the traceparent
        // forwarded to the provider for this attempt.
        tracing::info!(
            trace_id = %self.trace.trace_id,
            span_id = %child.span_id,
            parent_span_id = %child.parent_span_id.as_deref().unwrap_or(""),
            provider = %candidate.provider,
            model = %candidate.model,
            auth_mode,
            status,
            latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            "attempt"
        );
        // Every successful attempt feeds `least_latency`. Fire and forget: a routing
        // hint must never delay or fail the response. Anonymous sends have no stored
        // connection row, so skip latency recording for them.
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

    /// Run one attempt under the trace: number it, time it, log it, hand back its result.
    ///
    /// The candidate is owned so the send can consume it while the row still knows
    /// which provider and model it belonged to.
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
        // One child context per attempt: the header forwarded upstream and the attempt
        // log below name the same span, and hedged/retried attempts each get a new one.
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
        // One span per attempt, parented on the request span. The send runs inside it so
        // the exported duration is the upstream call; the outcome is recorded before the
        // span closes.
        let span =
            crate::telemetry::attempt_span(&self.span, &target.provider, &target.model, number);
        let result = send(candidate, std::sync::Arc::clone(&attempt_trace))
            .instrument(span.clone())
            .await;
        // The send produced a verdict: the guard must not report a second outcome.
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
        // An account refusal is recorded on the connection row: a permanent one takes it out
        // of rotation (the credential is dead at the provider, so leaving it routable pays for
        // the same refusal on every later request and hides the cause from the operator), and
        // a recoverable one — verification required — only records why it is cooling down, so
        // the reason survives a restart. Fire and forget, like every other bookkeeping write
        // on this path: neither may delay the failover that is already in progress.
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

    /// Attach the request id to a response and count the request once.
    ///
    /// Every response carries the id — success, stream, or error — because it is the
    /// only handle a client has for `GET /api/usage/{id}`.
    fn respond(&self, started: Instant, mut resp: Response) -> Response {
        self.finish(started, resp.status().as_u16());
        if let Ok(value) = HeaderValue::from_str(&self.request_id.to_string()) {
            resp.headers_mut().insert("x-request-id", value);
        }
        // The trace id joins this response to the access line and to every consumer that
        // continues the trace.
        if let Ok(value) = HeaderValue::from_str(self.trace_id()) {
            resp.headers_mut().insert("x-trace-id", value);
        }
        self.apply_rate_headers(resp.headers_mut());
        resp
    }

    /// Log a failed request once, under its id, then answer with the error response.
    ///
    /// A failure writes one terminal usage row with zero tokens so the dashboard can
    /// show *why* a request never arrived; per-candidate detail lives in `attempts`.
    fn fail(
        &self,
        state: &Arc<AppState>,
        started: Instant,
        inbound: Dialect,
        err: &Error,
    ) -> Response {
        self.fail_at(state, started, inbound, endpoint_of(inbound), err)
    }

    /// [`Self::fail`] for endpoints that are not a canonical dialect endpoint
    /// (`count_tokens`, `compact`, passthroughs).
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
        // A request refused before it authenticated has no caller to attribute the row to,
        // and it is the one failure anyone who can reach a `/v1` route can produce per
        // request without a credential. Recording it would let an anonymous client grow
        // the usage table (and the access log) without bound, so it is answered and left
        // out of usage accounting. Nothing is lost: the refusal is in the log line above
        // and in `rrouter_requests_total`.
        if !self.authenticated.load(Ordering::Relaxed) {
            return self.respond(started, error_response(inbound, err));
        }
        let meta = self.meta();
        // A request that failed before any provider was dispatched leaves `provider`
        // empty; record the stable reason so the dashboard can bucket these instead of
        // showing one undifferentiated "unrouted" pile.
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
        let (provider, model) = {
            let labels = self.labels();
            (labels.provider.clone(), labels.model.clone())
        };
        crate::metrics::request_finished(&provider, &model, status, started.elapsed());
    }
}

/// Upstream HTTP status of a failed attempt; `0` when nobody answered.
fn attempt_status(e: &Error) -> u16 {
    match e {
        Error::Upstream { status, .. } => *status,
        // A refusal carries the provider's own status (403) and the attempt row is how an
        // operator finds which account answered it, so it must not record 0 the way a
        // translation failure does.
        Error::AccountRefused { .. } => e.upstream_status(),
        _ => 0,
    }
}

/// Stable machine-readable reason a request failed before any provider was dispatched.
///
/// The codes are a contract for the dashboard's per-reason breakdown, not a translation
/// of [`Error::code`] (which only a few variants carry). `NoRoute` has no code, so its
/// `detail` sentence is classified here: the wording is produced by the planner and is
/// stable enough to key on, and any unrecognized phrasing falls back to `unknown_model`
/// rather than inventing a bucket that hides the real cause.
fn classify_unrouted(err: &Error) -> &'static str {
    match err {
        // A missing or invalid credential — the key is bad, not merely out of scope.
        Error::Unauthorized(_) => "auth",
        Error::Forbidden { code, .. } => match *code {
            "api_key_inactive" | "api_key_expired" => "auth",
            // `key_scope` (admin key on /v1, playground key outside the playground) is a
            // valid key used in the wrong place — a governance refusal, not a bad key.
            _ => "governance",
        },
        Error::Limited { code, .. } => match *code {
            // Every candidate is cooling down in the breaker (or a free-mode cooldown):
            // nothing was healthy, which is the no_healthy_candidate situation.
            "all_candidates_cooling_down" => "no_healthy_candidate",
            // Per-key/team/account spend ceilings, distinct from a throttle.
            "budget_exhausted" | "team_budget_exhausted" | "quota_exhausted" => "budget",
            "rate_limited" => "rate_limited",
            _ => "governance",
        },
        Error::NoRoute { detail, .. } => {
            // Order matters: "request policy excluded every provider" is the planner's
            // wrapper for two different endings. With a non-empty exclusion summary it is
            // a real policy refusal; with "(no candidate was declared)" the model simply
            // resolved to zero targets, which is the unknown-model case.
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

/// Fold one successful attempt into the connection's EWMA, off the request path.
fn spawn_latency(state: &AppState, connection: Uuid, latency_ms: u32) {
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store
            .record_connection_latency(connection, latency_ms)
            .await
        {
            tracing::warn!(error = %e, "latency sample failed");
        }
    });
}

/// Record an upstream refusal of an account on its row — the single write both refusal
/// classes go through.
///
/// The classes need opposite persistence, so the branch lives here rather than at each
/// carrier (the HTTP answer and the terminal error frame of a stream), where one of them
/// could be forgotten:
///
/// * **permanent** ([`Refusal::is_permanent`]) — the credential is dead at the provider, so
///   the row is retired: `is_active = 0` plus `connections.refusal` carrying the class
///   token. No later request changes that verdict; an operator re-enabling the row is the
///   only way back, which is why the token must not be inferred from `is_active` alone.
/// * **recoverable** ([`Refusal::Verification`]) — the account is healthy and only a human
///   can clear the provider's prompt, so routing state stays exactly as it was
///   (`is_active = 1`, `refusal` NULL) and the breaker alone owns the cooldown. Only the
///   *reason* is persisted, because the breaker is in memory: without the row's
///   `last_error`/`last_error_code`/`last_error_at` a restart leaves an operator staring at
///   a healthy-looking account with no idea it needs a browser round-trip, or at an
///   unexplained cooldown it cannot tell from a flake.
/// * **our defect** ([`Refusal::ClientOutdated`]) — nothing about the account is wrong, so
///   nothing is written; blaming the row for a stale client identity would hide a build
///   problem behind an account problem.
///
/// The stored status is the class's own, never the wire's (see
/// [`Refusal::upstream_status`]).
///
/// # Why this runs off the request path, with retries
///
/// The stream carrier calls this from `Stream::poll_next` and from the body's `Drop`:
/// neither has an async context to await a store write in, and blocking a runtime worker on
/// SQLite to retire an account would stall every other request that worker serves. Awaiting
/// would also change what the buffered carrier does — it calls this from inside the
/// dispatcher's failover loop, where the next candidate is already being chosen — so the
/// write stays off both request paths and the row means the same thing whichever carrier
/// the refusal arrived on.
///
/// One best-effort attempt is not enough, though. A busy or locked store would silently
/// leave a suspended account routable, which is precisely the state this exists to prevent,
/// and the next request would pay for the same refusal. The task therefore retries a
/// bounded number of times and logs at `error` with the connection and class when it gives
/// up, so a lost retirement is visible in the log instead of being inferred from traffic
/// the provider keeps refusing. Recording the recoverable class is idempotent in the store,
/// so a retry costs one index probe and no write.
///
/// What this does *not* cover is a process death inside the retry window, which no
/// fire-and-forget write can: closing that needs the verdict committed before the client
/// sees the terminal frame, i.e. a durable marker the next boot replays.
fn record_account_refusal(state: &AppState, connection: Uuid, refusal: Refusal, detail: &str) {
    let store = Arc::clone(&state.store);
    let detail = detail.to_owned();
    // The class's own status, never the wire's (see [`Refusal::upstream_status`]).
    let code = refusal.upstream_status();
    tokio::spawn(async move {
        /// Attempts before the write is reported as lost. A SQLite `UPDATE` either lands on
        /// the first try or fails on a transient lock, so a short window is enough.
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
                // Nothing about the account is wrong: this build's client identity is stale.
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
    // Attempt traces are a debugging aid with their own switch; the console line and the
    // counters above stay, so routing stays observable while the row is off.
    if !crate::settings::record_attempts() {
        return;
    }
    let store = Arc::clone(&state.store);
    // The audit trail must never fail a request or delay the response.
    tokio::spawn(async move {
        if let Err(e) = store.record_attempt(&rec).await {
            tracing::warn!(error = %e, "attempt record failed");
        }
    });
}

///
/// Polling is strictly one-chunk-at-a-time, so a client frame is produced as soon as
/// the upstream chunk that carries it arrives. A decode error emits one terminal
/// error frame in the inbound wire shape and ends the stream.
struct Wire {
    incoming: ByteStream,
    decoder: rrouter_translate::StreamDecoder,
    encoder: rrouter_translate::StreamEncoder,
    inbound: Dialect,
    pending: std::collections::VecDeque<StreamEvent>,
    usage: Option<Usage>,
    /// The provider's terminal reason, from the same `Done` event as `usage`.
    finish: Option<rrouter_core::FinishReason>,
    finished: bool,
    failed: bool,
    /// When the first model output (not the envelope) was decoded: the honest end of
    /// "time to first token".
    first_output: Option<Instant>,
    /// The key's output policy, when the response text must be scanned.
    guardrails: Option<Guardrails>,
    /// The key opted into PII redaction: text deltas are transformed before encoding,
    /// with a bounded carry so matches split across deltas are still caught.
    stream_redactor: Option<crate::redaction::StreamRedactor>,
    /// The message the client was sent when a guardrail ended the stream. `Some` means
    /// nothing else was forwarded and the usage row says `403`.
    blocked: Option<String>,
    /// The terminal error sent after a decode/transport failure. Without this the usage
    /// row would say `200` even though the client received an error frame.
    terminal_error: Option<(u16, String)>,
    /// The refusal class behind [`Self::terminal_error`], when that failure was a refusal
    /// of the *account*. A stream already handed to the client cannot fail over, but the
    /// account can still leave rotation for every later request.
    terminal_refusal: Option<Refusal>,
    /// Longest blocked term, in characters; zero when output scanning is off.
    guard_max: usize,
    /// Trailing response text from the previous delta, per channel, so a term split
    /// across two SSE frames is still matched.
    guard_text_tail: String,
    guard_reasoning_tail: String,
}

impl Wire {
    fn new(
        inbound: Dialect,
        upstream: Dialect,
        client_model: &str,
        incoming: ByteStream,
        guardrails: Option<Guardrails>,
        redact_pii: bool,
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
        }
    }

    /// Judge one text delta against the output policy.
    ///
    /// The previous delta's tail is prepended to the current one, so a term split across
    /// two SSE frames is still matched. Bytes already written cannot be recalled, but the
    /// delta that completes the term is dropped and the stream stops before it is sent.
    /// The tail is per channel: mixing reasoning into answer text would invent matches.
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
        // Keep only the longest term minus one character: that is the largest prefix
        // that could still become a match when the next delta arrives.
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
            // Redact text before it is encoded. A delta may be entirely held (empty
            // output) until enough following text arrives to prove no match spans the
            // cut; tool-call arguments and other structured payloads are protocol data
            // and are deliberately not rewritten.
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
                // A guardrail hit discards the carry on purpose: the held tail may be the
                // beginning of the blocked term, and a policy refusal never emits it.
                crate::metrics::guardrail_blocked(Stage::Output);
                self.blocked = Some(message.clone());
                self.guard_text_tail.clear();
                self.guard_reasoning_tail.clear();
                self.stream_redactor = None;
                self.pending.clear();
                self.failed = true;
                let err = Error::Forbidden {
                    code: "output_blocked",
                    message,
                };
                return Some(join(out, Bytes::from(error_frame(self.inbound, &err))));
            }
            if let StreamEvent::Done { reason, usage } = &ev {
                self.finish = Some(*reason);
                // Flush the redaction carry before the terminal frame so the client gets
                // the redacted tail in the same event order as the provider sent it.
                match self.flush_stream_tail() {
                    Ok(Some(bytes)) => out = Some(join(out, bytes)),
                    Ok(None) => {}
                    Err(e) => {
                        self.failed = true;
                        self.pending.clear();
                        return Some(join(out, Bytes::from(error_frame(self.inbound, &e))));
                    }
                }
                self.usage = Some(usage.unwrap_or_default());
                self.finished = true;
            }
            match self.encoder.encode(&ev) {
                Ok(bytes) if bytes.is_empty() => continue,
                Ok(bytes) => out = Some(join(out, bytes)),
                Err(e) => {
                    self.failed = true;
                    self.stream_redactor = None;
                    self.pending.clear();
                    return Some(join(out, Bytes::from(error_frame(self.inbound, &e))));
                }
            }
        }
        out
    }
    /// Encode whatever the redactor still holds, as a normal text delta. Called before a
    /// terminal `Done`, and before an error frame, so buffered text is neither leaked nor
    /// silently dropped when a stream ends early.
    fn flush_stream_tail(&mut self) -> rrouter_core::Result<Option<Bytes>> {
        self.flush_stream_tail_mode(false)
    }

    /// `interrupted` drops an unterminated PII-looking tail instead of emitting it: after
    /// an error there is no complete match to replace, and a prefix must not leak.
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
        let bytes = self.encoder.encode(&StreamEvent::TextDelta(tail))?;
        Ok((!bytes.is_empty()).then_some(bytes))
    }

    /// Flush the redaction tail, then build one terminal error frame.
    ///
    /// The error is also kept, for two readers that only exist after the client already
    /// has this frame: the usage row ([`Self::terminal_error`]) and the account's
    /// lifecycle ([`Self::terminal_refusal`]). A refusal that arrives here is the
    /// mid-stream carrier of the same verdict a `403` body carries on the buffered path —
    /// the provider opened a `200` and reported the account's state inside the body — so
    /// it must leave rotation through exactly the same store call, even though there is
    /// no failover left to attempt.
    fn close_with_error(&mut self, err: Error) -> Bytes {
        self.terminal_error = Some((err.status(), err.to_string()));
        self.terminal_refusal = err.refusal();
        let tail = match self.flush_stream_tail_mode(true) {
            Ok(tail) => tail,
            Err(e) => return Bytes::from(error_frame(self.inbound, &e)),
        };
        let frame = Bytes::from(error_frame(self.inbound, &err));
        tail.map_or(frame.clone(), |bytes| join(Some(bytes), frame))
    }

    /// Drop the upstream body while this response is still in the gateway's hands.
    ///
    /// The dispatcher wraps every streamed body in its own stream, and that wrapper settles
    /// breaker accounting when it is dropped: "dropped without an error" is a successful
    /// call. A mid-stream refusal is exactly that shape — a `200` whose error arrived in a
    /// frame, not as a transport failure — so the wrapper would otherwise book the refused
    /// account as healthy *after* the refusal was recorded. Hanging up here fixes the order
    /// rather than the accounting: the wrapper settles first, then
    /// [`ResponseStream::commit`] records the refusal, so the refusal is the last word.
    fn hang_up(&mut self) {
        self.incoming = Box::pin(futures_util::stream::empty());
    }
}

/// Count one streaming redaction and log the class breakdown, never the text.
fn record_stream_redaction(report: &crate::redaction::RedactionReport) {
    if report.redacted {
        crate::metrics::pii_redacted(crate::metrics::RedactStage::Stream, report);
        tracing::debug!(stage = "stream", %report, "pii redacted from stream delta");
    }
}

/// Last `n` characters of `text`, preserving UTF-8 boundaries.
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
        // Rare: one upstream chunk carrying several frames destined for this client.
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
                        Ok(events) => Poll::Ready(this.drain_events(events)),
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

/// Everything the usage row for one in-flight response needs, captured before the
/// body starts streaming.
struct PendingRecord {
    state: Arc<AppState>,
    candidate: Candidate,
    model: String,
    /// The ref routing dispatched on after alias/combo resolution.
    resolved_ref: Option<String>,
    /// The resolution steps, one line each, newline-separated.
    route_trail: Option<String>,
    started: Instant,
    /// Time to the winning attempt's response headers.
    upstream_ms: u32,
    /// Gateway key that paid for the request; `None` for anonymous traffic.
    key: Option<Uuid>,
    /// Id already echoed to the client, so the usage row joins the attempt log.
    request_id: Uuid,
    /// W3C trace id, captured while the request is still in scope.
    trace_id: String,
    /// What the client asked for, and which conversation it belonged to.
    meta: RequestMeta,
    /// This request's concurrency slot. `ResponseStream` owns it until the body ends or
    /// is dropped, which is the whole release protocol.
    _permit: Option<OwnedSemaphorePermit>,
    /// Budget locks held until this stream's usage row is written.
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
}

/// The `Wire` plus the bookkeeping needed to record one usage row when it ends,
/// whether normally or because the client disconnected.
struct ResponseStream {
    inner: Wire,
    pending: Option<PendingRecord>,
}

impl ResponseStream {
    /// Record the one usage row. Called exactly once: a normal end takes `pending`, and
    /// the `Drop` that follows finds `None`.
    fn commit(&mut self, completed: bool) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        // Counts are known only once the upstream's terminal usage frame decoded. `None`
        // means the client left (or the upstream stopped) before any cost could be
        // attributed; `Some` is what the row must report.
        let usage = self.inner.usage;
        let tokens = usage.unwrap_or_default();
        let ttft = self
            .inner
            .first_output
            .map(|at| at.saturating_duration_since(pending.started));
        // A refusal that arrived as an `event: error` frame cannot fail over — the stream is
        // already the client's answer — but the account must still be recorded for every
        // later request, exactly like one refused before the stream opened: retired when the
        // class is permanent, its reason noted when it is a recoverable verification, and
        // left alone when the defect is this build's client identity.
        if let Some(refusal) = self.inner.terminal_refusal {
            // Bench first, for *every* class: the dispatcher's own bookkeeping only sees
            // the raw upstream bytes, and for it this body ended without an error — its
            // `Committed` wrapper settles a success when the stream is dropped. A refusal
            // must never be booked as a success, so hang up on the upstream body (that is
            // where the wrapper settles) and record the class, with the status the
            // provider answered with rather than the one the client sees. This mirrors the
            // buffered path, where the dispatcher records the same number from
            // `status_of`.
            self.inner.hang_up();
            pending.state.dispatcher.breaker().record_failure_for(
                pending.candidate.connection,
                &pending.candidate.model,
                refusal.upstream_status(),
                None,
            );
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
        // A stream a guardrail stopped is a refusal that happens to have a body: the row
        // says 403 with the reason the client read in the terminal error frame.
        let (status, error) = match self.inner.blocked.as_deref() {
            Some(message) => (403, Some(message)),
            None => match self.inner.terminal_error.as_ref() {
                Some((status, message)) => (*status, Some(message.as_str())),
                None => (200, None),
            },
        };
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
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(bytes))),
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
        // Dropping the body aborts the upstream request: reqwest drops its connection.
        self.commit(false);
    }
}

fn stream_response(
    inbound: Dialect,
    pending: PendingRecord,
    open: StreamRoute,
    bytes: ByteStream,
    guardrails: Option<Guardrails>,
    redact_pii: bool,
) -> Response {
    let wire = Wire::new(
        inbound,
        open.upstream,
        &open.client_model,
        bytes,
        guardrails,
        redact_pii,
    );
    let stream = ResponseStream {
        inner: wire,
        pending: Some(pending),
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

/// The client endpoint that a dialect is served from. Usage rows record it so the
/// request log can say which protocol a call used without guessing from the model.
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

/// Request-scoped labels the client supplied, copied out of the trace so a record can
/// outlive the request (the streamed path commits after the handler returned).
#[derive(Clone, Default)]
struct RequestMeta {
    /// Model the client named, before key mapping, alias or combo resolution.
    requested_model: Option<String>,
    /// Effort the client asked for, when the body carried one.
    reasoning_effort: Option<String>,
    /// Conversation id the client sent, when it sent one.
    session_id: Option<String>,
    /// Reason this request fell back to the free pool, if any.
    fallback_reason: Option<String>,
}

/// One finished request, ready to turn into a usage row.
#[derive(Clone)]
struct Recorded<'a> {
    candidate: &'a Candidate,
    model: &'a str,
    /// The ref routing dispatched on after alias/combo resolution, for the usage row's
    /// chain. Copied out of the trace because a streamed request records after the
    /// handler returned.
    resolved_ref: Option<String>,
    /// The resolution steps, one line each, newline-separated.
    route_trail: Option<String>,
    endpoint: &'static str,
    usage: Usage,
    /// Gateway key that paid the request; `None` for anonymous traffic.
    key: Option<Uuid>,
    /// Id already echoed to the client, so the row can be found from its header.
    request_id: Uuid,
    /// W3C trace id of the request, so the access line joins the trace.
    trace_id: &'a str,
    /// What the client asked for, and which conversation it belonged to.
    meta: RequestMeta,
    /// Provider terminal reason; `None` for a failed or unfinished request.
    finish_reason: Option<&'static str>,
    started: Instant,
    /// Time to the winning attempt's upstream response headers.
    upstream_ms: u32,
    /// Time to the first model output; `None` when the client got one JSON body.
    ttft: Option<std::time::Duration>,
    streamed: bool,
    /// `200` for a served request, `403` when a guardrail refused the response.
    status: u16,
    /// What the client was told, when the request failed. Prompt text never goes here.
    error: Option<&'a str>,
    /// Budget locks released after this row is durable.
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
}

fn record_once(state: &AppState, r: Recorded<'_>) {
    let candidate = r.candidate;
    let usage = r.usage;
    // The per-minute token window is fed the same numbers the usage row stores, so
    // `tpm` and `spent_tokens` can never disagree about what a request consumed.
    let spent = u64::from(usage.input_tokens)
        + u64::from(usage.output_tokens)
        + u64::from(usage.cache_read_tokens)
        + u64::from(usage.cache_write_tokens);
    state.record_tokens(r.key, spent);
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
        // Priced in `spawn_record`: the registry read happens off the response path.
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
        fallback_reason: r.meta.fallback_reason,
        unrouted_reason: None,
        resolved_ref: r.resolved_ref,
        route_trail: r.route_trail,
    };
    spawn_record(state, rec, r.budget_hold);
}

/// Output side of a key's guardrails, for the non-streaming paths.
///
/// `text` is what the client would read (see [`response_text`]). On a hit the request is
/// refused and the row says `403` with the reason; the caller returns the error before
/// any response is built, so the offending text is never serialized nor cached.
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

/// The text a client actually reads from a canonical response: every text and reasoning
/// part. Tool calls are protocol payloads, not prose, and are never scanned.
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

/// Write one usage row off the response path, priced first.
///
/// The row carries its own `trace_id`, so the access line and the stored row cannot
/// disagree about which trace the request belonged to.
fn spawn_record(
    state: &AppState,
    mut rec: UsageRecord,
    budget_hold: Option<Arc<crate::state::BudgetHold>>,
) {
    let store = Arc::clone(&state.store);
    let access_log = state.config.load().access_log;
    // Usage accounting must never fail a request or delay the response — and the same
    // applies to pricing it. The price is read here rather than on the response path,
    // which is why no memo cache (and no invalidation hook in `routes/models.rs`) is
    // needed: one indexed registry read per completed request, always current.
    tokio::spawn(async move {
        // Keep the budget lock until the usage row is durable; the next request for this
        // key/team then sees the spend it just made.
        let _budget_hold = budget_hold;
        let usage = rrouter_core::Usage {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cache_read_tokens: rec.cache_read_tokens,
            cache_write_tokens: rec.cache_write_tokens,
            reasoning_tokens: rec.reasoning_tokens,
        };
        rec.cost_micros =
            crate::models_registry::cost_micros(&store, &rec.provider, &rec.model, usage).await;
        match store.record_usage(&rec).await {
            Err(e) => tracing::warn!(error = %e, "usage record failed"),
            Ok(()) if access_log => access_line(&rec),
            Ok(()) => {}
        }
    });
}

/// The per-request access line, emitted by the usage writer so it joins the usage row
/// and attempt log on `request_id`. Carries no prompt, response or token material.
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

/// Embed one text with the operator's configured embedding model.
///
/// This is an *internal* call: it goes through the planner and dispatcher directly, so it
/// can never re-enter the response cache (no recursion), and it records no usage row or
/// attempt row of its own — the semantic cache's embedding spend is operational, not the
/// client's tokens. Failures go back to the caller, which treats them as a plain miss.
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
    // Exactly one send, no retries: the cache is an optimisation, and a retry storm
    // behind a degraded embedding provider would spend money for a request that can
    // simply miss. The breaker is shared, so an unhealthy embedding account is still
    // skipped for the attempts that follow.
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

/// One embeddings POST, parsed down to its vector.
///
/// The provider's own `/embeddings` surface is used (the manifest's chat URL rewritten),
/// exactly as `/v1/embeddings` does; a provider without an embeddings dialect fails
/// cleanly so the caller can fall back to a miss.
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
    let bytes = resp.bytes().await.map_err(transport_error)?;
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
) -> Result<Response> {
    let caller = trace.authenticate(state, headers).await?;
    let mut body: Value = serde_json::from_slice(raw)?;
    // The dashboard's embeddings page sends only the text: fill in the operator's stored
    // default. The body is otherwise relayed verbatim, so only a rewritten body replaces
    // the original bytes.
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
    // The upstream body is relayed verbatim, status included, so the attempt is logged
    // around the send itself and its status is the upstream's own.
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
    let bytes = resp.bytes().await.map_err(transport_error)?;
    // One parse of the body, used only for accounting: an embeddings call otherwise
    // leaves no usage row, so it would be invisible in Activity and free against a
    // key's budget. A body that does not parse is still relayed byte for byte.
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

/// Tokens an embeddings response reports. Output is always 0: an embedding is one
/// vector, not a completion, so there are no generated tokens to bill.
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

/// `/v1/chat/completions` → `/v1/embeddings` for [OI]-shaped base URLs.
fn embeddings_url(base_url: &str) -> String {
    base_url
        .strip_suffix("/chat/completions")
        .map(|prefix| format!("{prefix}/embeddings"))
        .unwrap_or_else(|| format!("{base_url}/embeddings"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A provider whose manifest declares a transport query parameter (`api-version`),
    /// which the built-in registry has no instance of today.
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
        drop_unsupported_sampling("claude", &mut body);
        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());

        let mut disabled = serde_json::json!({
            "thinking": {"type": "disabled"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", &mut disabled);
        assert_eq!(disabled["temperature"], 0.2);

        let mut effort = serde_json::json!({
            "output_config": {"effort": "high"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", &mut effort);
        assert!(effort.get("temperature").is_none());
    }

    /// A terminal stream failure must be visible to the usage row, not recorded as a
    /// successful `200` response.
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
        );
        let frame = wire.close_with_error(Error::Translation("bad stream".into()));
        assert!(String::from_utf8_lossy(&frame).contains("bad stream"));
        let (status, message) = wire.terminal_error.as_ref().expect("terminal error");
        assert_eq!(*status, 400);
        assert!(message.contains("bad stream"));
    }

    /// Manifest-declared query parameters are part of the transport contract.
    #[test]
    fn endpoint_appends_a_manifest_declared_query_parameter() {
        let (url, dialect) = endpoint(&spec_with_api_version(), None, Dialect::OpenAiChat);
        assert_eq!(dialect, Dialect::OpenAiChat);
        assert!(
            url.ends_with("chat/completions?api-version=2024-10-21"),
            "{url}"
        );
    }

    /// A tenant that pins a version in its connection URL wins, and the parameter is
    /// never sent twice.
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

    /// Azure's v1 GA surface declares no `api-version`, so none may be invented.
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

    /// Captures what the subscriber writes, so the access line is checked as emitted.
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
        }
    }

    /// The access line carries the join keys and the timings, and no token material.
    /// With no key the `key_id` field is absent rather than failing the line.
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

    /// The gateway interprets `provider` itself, so the upstream body must not carry it:
    /// a strict provider schema would reject the field, and no provider could act on it.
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

    /// The gateway interprets `provider` itself, so the upstream body must not carry it:
    /// a strict provider schema would reject the field, and no provider could act on it.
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
        // Only the routing field is removed.
        assert_eq!(stripped["model"], "gpt-4.1");
        assert_eq!(stripped["messages"][0]["content"], "hi");
        // The client's body is never mutated in place: attempts clone it.
        assert!(raw.get("provider").is_some());
    }

    /// The passthrough allowlist is what keeps a client's credentials home: only the
    /// names a provider declares are read, and the gateway's own flags are unioned.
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

    /// A body under the cap is stored whole and reports no truncation.
    #[test]
    fn capture_text_keeps_a_short_body_whole() {
        let (text, truncated) = capture_text(b"{\"prompt\":\"hi\"}", 14);
        assert_eq!(text, "{\"prompt\":\"hi\"}");
        assert!(!truncated);
    }

    /// A body over the cap is a prefix plus a marker naming both sizes, and the marker
    /// never lands mid-character.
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
        // The stored prefix is valid UTF-8 by construction.
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
    }

    /// Credential-bearing headers keep their names but never their values; everything
    /// else survives as sent.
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

    /// A single SSE frame is stored verbatim, so the viewer can show the wire shape.
    #[test]
    fn capture_text_keeps_sse_frames_verbatim() {
        let frame = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let (text, truncated) = capture_text(frame, frame.len());
        assert_eq!(text.as_bytes(), frame);
        assert!(!truncated);
    }

    /// A binary upload is counted but never turned into lossy text.
    #[test]
    fn capture_text_marks_binary_bodies_instead_of_storing_them() {
        let audio = [0xff, 0xfb, 0x90, 0x00, 0x80];
        let (text, truncated) = capture_text(&audio, audio.len());
        assert_eq!(text, "[binary body: 5 bytes not stored]");
        assert!(!truncated);
    }

    /// Automatic fallback fires for exactly the paid failures the contract names
    /// (budget/quota, upstream 429, upstream 402) and never for auth/400/5xx.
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

        // Everything else is surfaced untouched: no fallback, no reason.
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

    /// The relay rejects RRouter's own bearer, exactly like a stale PROXY_KEY does.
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

    /// A relay whose `/health` is open succeeds the probe but rejects the send. The
    /// refusal must quarantine the member and be replayed from the account's own address,
    /// never returned as an upstream 401 the dispatcher would charge to the account.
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
            planner: rrouter_router::Planner::new(),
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
        // The open /health passes: a probe says nothing about the bearer.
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
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        };

        // The account's own client (its proxy, in production) carries a marker so the
        // replay's egress can be told apart from the gateway's direct client.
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
        // Go through the production rewrite so the saved DirectLeg is what a real
        // attempt saves (urls, headers and the account's proxy client).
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
            .post_with_fallback(&candidate, &prepared, &wire)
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
}
