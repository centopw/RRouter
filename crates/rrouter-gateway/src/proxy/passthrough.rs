use super::admission::{
    admit_or_explain, authenticate_headers, provider_policy, read_body, take_slot,
};
use super::capture::{capture_request, capture_response};
use super::policy::{drop_unsupported_sampling, supported};
use super::trace::{inject_trace_headers, record_once, AttemptTrace, Recorded, RequestTrace};
use super::upstream::{custom_base_present, outbound_headers};
use super::wire::{
    body_caps, find_bytes, json_response, read_capped, read_truncated, reported_usage,
    transport_error, upstream_error, ByteStream, MAX_BODY_BYTES, MAX_UPLOAD_BODY_BYTES,
};
use super::Pass;
use crate::error::not_implemented;
use crate::overloaded_response;
use crate::state::{check_prompt, prompt_text, AppState, Caller};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::Stream;
use futures_util::StreamExt;
use rrouter_auth::ProviderSpec;
use rrouter_core::{Dialect, Error, Result, Usage};
use rrouter_router::{Candidate, Plan, PlanRequest};
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;
use uuid::Uuid;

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
        Err(_) => return trace.respond(started.elapsed(), overloaded_response(kind.dialect())),
    };
    trace.note_inbound_body(&raw);
    capture_request(
        state,
        trace.request_id,
        kind.dialect(),
        &parts.headers,
        &raw,
        None,
    );
    match special_inner(state, &parts.headers, &raw, kind, &trace, caller).await {
        Ok(resp) => capture_response(
            state,
            trace.request_id,
            trace.respond(started.elapsed(), resp),
        ),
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
    let body: Value = crate::error::parse_request_body(raw)?;
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(Error::missing_model)?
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
    let canary_seed = trace.canary_seed(None);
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
        Some(base) => crate::provider_catalog::rewrite_base(&kind.url(native), base),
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
        Err(_) => return trace.respond(started.elapsed(), overloaded_response(kind.dialect())),
    };
    trace.note_inbound_body(&raw);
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
            trace.respond(started.elapsed(), hold_slot(resp, permit)),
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
            let body: Value = crate::error::parse_request_body(raw)?;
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
        .ok_or_else(Error::missing_model)?
        .to_string();
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    admit_or_explain(state, caller, &model, trace).await?;
    let policy = provider_policy(body, headers)?;
    let config = state.config.load();
    let canary_seed = trace.canary_seed(None);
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
        Some(base) => crate::provider_catalog::rewrite_base(native, base),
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
    let content_type = headers.get(header::CONTENT_TYPE).ok_or_else(|| {
        Error::BadRequest("missing content-type: send multipart/form-data with a boundary".into())
    })?;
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
            let canary_seed = trace.canary_seed(None);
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
                    "the request names no model and no connected provider serves \
                     /v1/audio/transcriptions; connect one in the dashboard, or send a \
                     \"model\" field naming a transcription model"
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
