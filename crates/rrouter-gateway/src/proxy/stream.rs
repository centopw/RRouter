use super::cache::{spawn_cache_write, PendingRecord};
use super::outbound::StreamRoute;
use super::trace::{endpoint_of, record_account_refusal, record_once, Recorded};
use super::upstream::cache_exempt;
use super::wire::{join, settle_verdict, suffix_chars, ByteStream, CLIENT_CLOSED};
use crate::error::error_frame;
use crate::metrics::Stage;
use axum::body::Body;
use axum::http::{header, HeaderValue};
use axum::response::Response;
use bytes::Bytes;
use futures_util::Stream;
use rrouter_core::{ChatResponse, Dialect, Error, Part, Refusal, Result, StreamEvent, Usage};
use rrouter_store::Guardrails;
use serde_json::Value;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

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

pub(super) async fn reassemble(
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
                        self.verdict.fail_error(&e);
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
                    self.verdict.fail_error(&e);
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
        self.verdict.fail_error(&err);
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

struct ResponseStream {
    inner: Wire,
    pending: Option<PendingRecord>,
    bytes_out: u64,
}

struct SettledStream {
    finish: Option<rrouter_core::FinishReason>,
    usage: Option<Usage>,
    tokens: Usage,
    ttft: Option<Duration>,
    status: u16,
    error: Option<String>,
    refusal: Option<(Refusal, String)>,
    accumulator: Option<StreamAccumulator>,
    cacheable: bool,
    inbound: Dialect,
}

impl ResponseStream {
    fn commit(&mut self, completed: bool) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        pending.recorded.store(true, Ordering::Release);
        let settled = self
            .inner
            .settle(completed, pending.started, self.bytes_out);
        if let Some((refusal, detail)) = settled.refusal {
            if let Some(conn_id) =
                rrouter_router::free_mode::logged_connection_id(pending.candidate.connection)
            {
                record_account_refusal(&pending.state, conn_id, refusal, &detail);
            }
        }
        let cache_write = pending.cache_write.take();
        if settled.cacheable && !cache_exempt(&pending.candidate.provider) {
            if let (Some(cache_write), Some(accumulator)) = (cache_write, settled.accumulator) {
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
                endpoint: endpoint_of(settled.inbound),
                usage: settled.tokens,
                key: pending.key,
                track_tpm: pending.track_tpm,
                request_id: pending.request_id,
                trace_id: &pending.trace_id,
                meta: pending.meta.clone(),
                finish_reason: settled.finish.map(|f| f.openai()),
                started: pending.started,
                upstream_ms: pending.upstream_ms,
                ttft: settled.ttft,
                streamed: true,
                status: settled.status,
                error: settled.error.as_deref(),
                budget_hold: pending.budget_hold,
            },
        );
        if !completed {
            tracing::debug!(
                provider = %pending.candidate.provider,
                usage_known = settled.usage.is_some(),
                "client disconnected mid-stream"
            );
        }
    }
}

impl Wire {
    fn settle(&mut self, completed: bool, started: Instant, bytes_out: u64) -> SettledStream {
        let usage = self.usage;
        let mut tokens = usage.unwrap_or_default();
        if usage.is_none() && !completed {
            tokens.output_tokens = (bytes_out / 4).min(u64::from(u32::MAX)) as u32;
        }
        let ttft = self
            .first_output
            .map(|at| at.saturating_duration_since(started));
        let refusal = match self.terminal_refusal {
            Some(refusal) => {
                self.hang_up();
                let detail = self
                    .terminal_error
                    .as_ref()
                    .map(|(_, message)| message.clone())
                    .unwrap_or_default();
                Some((refusal, detail))
            }
            None => None,
        };
        let (status, error) = match self.blocked.as_deref() {
            Some(message) => (403, Some(message.to_string())),
            None => match self.terminal_error.as_ref() {
                Some((status, message)) => (*status, Some(message.clone())),
                None if !completed => (
                    CLIENT_CLOSED,
                    Some("client closed the connection before the stream completed".to_string()),
                ),
                None => (200, None),
            },
        };
        let cacheable = completed
            && status == 200
            && self.blocked.is_none()
            && self.terminal_error.is_none()
            && !self.failed;
        SettledStream {
            finish: self.finish,
            usage,
            tokens,
            ttft,
            status,
            error,
            refusal,
            accumulator: self.accumulator.take(),
            cacheable,
            inbound: self.inbound,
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
pub(super) fn stream_response(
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

#[cfg(test)]
mod tests {
    use super::*;

    use rrouter_core::{Dialect, Error, Part};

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
}
