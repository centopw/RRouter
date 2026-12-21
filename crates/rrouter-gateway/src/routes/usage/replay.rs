use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::CaptureRecord;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::routes::{admin_error, body_json};
use crate::state::AppState;

const REPLAY_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REPLAY_BODY: usize = 1024 * 1024;
const BINARY_MARKER: &str = "[binary body:";
const REDACTION_MARKERS: [&str; 5] = ["[redacted]", "[email]", "[phone]", "[card]", "[secret]"];
const REPLAYABLE_PATHS: [&str; 3] = ["/v1/chat/completions", "/v1/messages", "/v1/responses"];

struct Plan {
    path: &'static str,
    body: Value,
    original_model: Option<String>,
}

fn conflict(code: &'static str, message: String) -> Response {
    (
        StatusCode::CONFLICT,
        axum::Json(json!({
            "error": crate::error::error_object_with(409, &message, Some(code)),
        })),
    )
        .into_response()
}

fn bad_request(code: &'static str, message: String) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({
            "error": crate::error::error_object_with(400, &message, Some(code)),
        })),
    )
        .into_response()
}

fn route_path(endpoint: Option<&str>) -> Result<&'static str, Box<Response>> {
    let endpoint = endpoint.unwrap_or("").trim();
    if endpoint.is_empty() || endpoint == "/v1/chat/completions" {
        return Ok("/v1/chat/completions");
    }
    REPLAYABLE_PATHS
        .iter()
        .copied()
        .find(|path| *path == endpoint)
        .ok_or_else(|| {
            Box::new(conflict(
                "capture_unreplayable",
                format!("{endpoint} requests cannot be replayed; only chat, messages and responses captures can"),
            ))
        })
}

fn plan_for(
    capture: &CaptureRecord,
    model: &str,
    endpoint: Option<&str>,
) -> Result<Plan, Box<Response>> {
    let path = route_path(endpoint)?;
    if capture.request_truncated {
        return Err(Box::new(conflict(
            "capture_truncated",
            format!(
                "the captured request body holds {} of {} bytes and was truncated; it cannot be replayed faithfully",
                capture.request_body.len(),
                capture.request_bytes
            ),
        )));
    }
    let raw = capture.request_body.trim();
    if raw.is_empty() {
        return Err(Box::new(conflict(
            "capture_missing",
            "no request body was stored for this request, so there is nothing to replay".into(),
        )));
    }
    if raw.starts_with(BINARY_MARKER) {
        return Err(Box::new(conflict(
            "capture_unreplayable",
            "the captured request body was binary and its bytes were not stored; it cannot be replayed".into(),
        )));
    }
    if let Some(marker) = REDACTION_MARKERS
        .iter()
        .copied()
        .find(|marker| raw.contains(*marker))
    {
        return Err(Box::new(conflict(
            "capture_redacted",
            format!(
                "the captured request body contains redaction placeholders ({marker}); replaying it would send placeholders to the provider"
            ),
        )));
    }
    let mut body: Value = serde_json::from_str(raw).map_err(|_| {
        Box::new(conflict(
            "capture_unreplayable",
            "the captured request body is not JSON, so it cannot be replayed".into(),
        ))
    })?;
    let Value::Object(map) = &mut body else {
        return Err(Box::new(conflict(
            "capture_unreplayable",
            "the captured request body is not a JSON object, so it cannot be replayed".into(),
        )));
    };
    let original_model = map.get("model").and_then(Value::as_str).map(str::to_string);
    map.insert("model".into(), Value::String(model.to_string()));
    if map.get("stream").and_then(Value::as_bool) == Some(true) {
        map.insert("stream".into(), Value::Bool(false));
        map.remove("stream_options");
    }
    Ok(Plan {
        path,
        body,
        original_model,
    })
}

pub(super) async fn replay(
    State(state): State<Arc<AppState>>,
    Path(request_id): Path<String>,
    body: Body,
) -> Response {
    let Ok(id) = Uuid::parse_str(&request_id) else {
        return admin_error(&Error::NotFound(format!("unknown request {request_id}")));
    };
    let payload = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or("");
    if model.is_empty() {
        return bad_request(
            "model_required",
            "model is required: name the model to replay this request against".into(),
        );
    }
    if payload.get("stream").and_then(Value::as_bool) == Some(true) {
        return bad_request(
            "stream_not_supported",
            "replay is buffered so both responses can be compared; stream must be false".into(),
        );
    }
    let capture = match state.store.capture_by_request(id).await {
        Ok(Some(capture)) => capture,
        Ok(None) => {
            return conflict(
                "capture_missing",
                format!(
                    "no bodies were captured for request {id}; capture_bodies was off when it was made, and enabling it now cannot backfill it"
                ),
            )
        }
        Err(e) => return admin_error(&e),
    };
    let endpoint = match state.store.usage_by_request(id).await {
        Ok(Some(row)) => row.endpoint,
        Ok(None) => None,
        Err(e) => return admin_error(&e),
    };
    let plan = match plan_for(&capture, model, endpoint.as_deref()) {
        Ok(plan) => plan,
        Err(response) => return *response,
    };
    let mut request = match Request::builder()
        .method("POST")
        .uri(plan.path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-rrouter-tag", format!("replay_of={id}"))
        .body(Body::from(plan.body.to_string()))
    {
        Ok(request) => request,
        Err(_) => {
            return admin_error(&Error::BadRequest(
                "the replay request could not be built".into(),
            ))
        }
    };
    request.extensions_mut().insert(crate::state::InternalCall);
    let response = match tokio::time::timeout(
        REPLAY_TIMEOUT,
        crate::proxy::proxy(State(Arc::clone(&state)), request),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                axum::Json(json!({
                    "error": crate::error::error_object_with(
                        504,
                        "the replayed request timed out before the gateway answered",
                        Some("replay_timeout"),
                    ),
                    "replay_of": id.to_string(),
                    "model": model,
                })),
            )
                .into_response()
        }
    };
    let status = response.status();
    let replay_id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok());
    let bytes = axum::body::to_bytes(response.into_body(), MAX_REPLAY_BODY)
        .await
        .unwrap_or_default();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let original_response = capture
        .response_body
        .as_deref()
        .map(|raw| serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string())))
        .unwrap_or(Value::Null);
    axum::Json(json!({
        "request_id": replay_id.map(|id| id.to_string()),
        "replay_of": id.to_string(),
        "model": model,
        "original_model": plan.original_model,
        "status": status.as_u16(),
        "response": value,
        "original_response": original_response,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(body: &str) -> CaptureRecord {
        CaptureRecord {
            request_id: Uuid::nil(),
            ts: 0,
            request_headers: None,
            request_body: body.to_string(),
            response_body: None,
            request_bytes: body.len() as u64,
            response_bytes: 0,
            request_truncated: false,
            response_truncated: false,
            request_anatomy: None,
        }
    }

    #[test]
    fn plan_swaps_the_model_and_forces_a_buffered_replay() {
        let Ok(plan) = plan_for(
            &capture(
                r#"{"model":"gpt-4.1","stream":true,"stream_options":{"include_usage":true},"messages":[]}"#,
            ),
            "claude-sonnet-4",
            Some("/v1/chat/completions"),
        ) else {
            panic!("a chat capture must be replayable");
        };
        assert_eq!(plan.path, "/v1/chat/completions");
        assert_eq!(plan.original_model.as_deref(), Some("gpt-4.1"));
        assert_eq!(plan.body["model"], "claude-sonnet-4");
        assert_eq!(plan.body["stream"], false);
        assert!(plan.body.get("stream_options").is_none());
    }

    #[test]
    fn truncated_redacted_and_non_json_captures_are_refused() {
        let mut truncated = capture(r#"{"model":"a","messages":[]}"#);
        truncated.request_truncated = true;
        assert!(plan_for(&truncated, "b", None).is_err());
        assert!(plan_for(&capture(""), "b", None).is_err());
        assert!(plan_for(&capture("[binary body: 12 bytes not stored]"), "b", None).is_err());
        assert!(plan_for(
            &capture(r#"{"model":"a","messages":[{"role":"user","content":"[email]"}]}"#),
            "b",
            None,
        )
        .is_err());
        assert!(plan_for(&capture("not json"), "b", None).is_err());
        assert!(plan_for(&capture("[1,2]"), "b", None).is_err());
    }

    #[test]
    fn non_chat_endpoints_are_refused_and_old_rows_default_to_chat() {
        assert!(route_path(Some("/v1/embeddings")).is_err());
        assert_eq!(route_path(None).ok(), Some("/v1/chat/completions"));
        assert_eq!(route_path(Some("/v1/messages")).ok(), Some("/v1/messages"));
    }
}
