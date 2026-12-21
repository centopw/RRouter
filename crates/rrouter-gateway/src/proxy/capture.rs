use crate::state::AppState;
use axum::body::Body;
use axum::http::HeaderMap;
use axum::response::Response;
use bytes::Bytes;
use futures_util::Stream;
use rrouter_core::{Dialect, Result};
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use uuid::Uuid;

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

pub(super) fn capture_request(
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

pub(super) fn capture_response(
    state: &Arc<AppState>,
    request_id: Uuid,
    resp: Response,
) -> Response {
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

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::{header, HeaderMap, HeaderValue};
    use serde_json::Value;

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
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(super) struct Capture(pub(super) Arc<std::sync::Mutex<Vec<u8>>>);

#[cfg(test)]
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
