use crate::state::AppState;
use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::response::Response;
use bytes::Bytes;
use futures_util::Stream;
use futures_util::StreamExt;
use rrouter_core::{Error, Result, StreamEvent, Usage};
use rrouter_router::Candidate;
use serde_json::Value;
use std::pin::Pin;
use std::time::Duration;

pub(super) const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

pub(super) const MAX_UPLOAD_BODY_BYTES: usize = 64 * 1024 * 1024;

const MAX_ERROR_BODY: usize = 4096;

pub(super) type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

pub(super) const CLIENT_CLOSED: u16 = 499;

pub(super) const MAX_INTERNAL_REPLY_BODY: usize = 64 * 1024;

pub(super) fn reported_usage(value: &Value) -> Option<Usage> {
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

pub(super) fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn body_caps(state: &AppState) -> (usize, usize) {
    let config = state.config.load();
    (config.max_response_bytes, config.max_error_body_bytes)
}

pub(super) fn stream_timeouts(state: &AppState) -> (Duration, Duration) {
    let config = state.config.load();
    (
        Duration::from_secs(config.stream_first_byte_timeout_secs),
        Duration::from_secs(config.stream_idle_timeout_secs),
    )
}

pub(super) fn first_frame_commits(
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

pub(super) fn settle_verdict(
    verdict: &rrouter_router::StreamVerdict,
    result: &Result<rrouter_core::ChatResponse>,
) {
    match result {
        Ok(_) => verdict.ok(),
        Err(err) => verdict.fail_error(err),
    }
}

fn oversize(cap: usize) -> Error {
    Error::Transport(format!("upstream response exceeds {cap} bytes"))
}

pub(super) async fn read_capped(resp: reqwest::Response, cap: usize) -> Result<Bytes> {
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

pub(super) async fn read_truncated(resp: reqwest::Response, cap: usize) -> Result<Bytes> {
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

pub(super) fn transport_error(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout(e.to_string())
    } else {
        Error::Transport(e.to_string())
    }
}

pub(super) fn upstream_error(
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

pub(super) fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

pub(super) fn json_text_response(body: String) -> Response {
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

pub(super) fn suffix_chars(text: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let mut chars: Vec<char> = text.chars().rev().take(n).collect();
    chars.reverse();
    chars.into_iter().collect()
}

pub(super) fn join(acc: Option<Bytes>, next: Bytes) -> Bytes {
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
