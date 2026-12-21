use super::guard::{guard_output, reply_text};
use super::trace::{endpoint_of, spawn_record, Recorded, RequestMeta, RequestTrace};
use super::upstream::embed_text_with_timeout;
use super::wire::json_text_response;
use crate::config::CacheMode;
use crate::state::{AppState, Caller};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use bytes::Bytes;
use rrouter_core::{ChatResponse, Dialect, Error, Part, Result, StreamEvent, Usage};
use rrouter_router::Candidate;
use rrouter_store::UsageRecord;
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

pub(super) const SEMANTIC_SCAN_LIMIT: usize = 512;

const CACHE_HEADER: &str = "x-rrouter-cache";

const CACHE_ENVELOPE_VERSION: u8 = 1;

pub(super) const DEFAULT_STREAM_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;

pub(super) enum SemanticLookup {
    Skipped,
    Embedded {
        vector: Vec<f32>,
        prompt_hash: String,
    },
    Failed,
}

pub(super) fn cache_scope(caller: &Caller) -> String {
    caller.key_id().map(|id| id.to_string()).unwrap_or_default()
}

pub(super) fn cache_bypassed(headers: &HeaderMap) -> bool {
    headers
        .get(CACHE_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("bypass"))
}

pub(super) fn insert_cache_header(resp: &mut Response, state: &'static str) {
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

pub(super) fn decode_cached_response(raw: &str) -> Option<ChatResponse> {
    let envelope: CachedEnvelope = serde_json::from_str(raw).ok()?;
    (envelope.rrouter_cache_version == CACHE_ENVELOPE_VERSION).then_some(envelope.response)
}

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
pub(super) async fn serve_cache_hit(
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
        guard_output(state, policy, &reply_text(&response), &recorded)?;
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

pub(super) struct PendingExactCacheWrite {
    pub(super) mode: CacheMode,
    pub(super) hash: String,
    pub(super) ttl_secs: u64,
    pub(super) max_entries: usize,
}

pub(super) enum PendingSemanticEmbedding {
    Ready(Vec<u8>),
    Compute {
        team_id: Option<Uuid>,
        prompt: String,
        timeout_ms: u64,
    },
}

pub(super) struct PendingSemanticCacheWrite {
    pub(super) mode: CacheMode,
    pub(super) prompt_hash: String,
    pub(super) embedding_model: String,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) scope_key: String,
    pub(super) constraint_hash: String,
    pub(super) embedding: PendingSemanticEmbedding,
    pub(super) ttl_secs: u64,
    pub(super) max_entries: usize,
}

pub(super) struct PendingCacheWrite {
    pub(super) exact: Option<PendingExactCacheWrite>,
    pub(super) semantic: Option<PendingSemanticCacheWrite>,
}

pub(super) fn spawn_cache_write(
    state: Arc<AppState>,
    cache_write: PendingCacheWrite,
    response: ChatResponse,
) {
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

pub(super) struct PendingRecord {
    pub(super) recorded: Arc<AtomicBool>,
    pub(super) state: Arc<AppState>,
    pub(super) candidate: Candidate,
    pub(super) model: String,
    pub(super) resolved_ref: Option<String>,
    pub(super) route_trail: Option<String>,
    pub(super) started: Instant,
    pub(super) upstream_ms: u32,
    pub(super) key: Option<Uuid>,
    pub(super) track_tpm: bool,
    pub(super) request_id: Uuid,
    pub(super) trace_id: String,
    pub(super) meta: RequestMeta,
    pub(super) _permit: Option<crate::state::SlotGuard>,
    pub(super) budget_hold: Option<Arc<crate::state::BudgetHold>>,
    pub(super) cache_write: Option<PendingCacheWrite>,
}
