use super::trace::{record_once, Recorded};
use crate::guardrail::Verdict;
use crate::metrics::Stage;
use crate::state::AppState;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use rrouter_core::{ChatResponse, Dialect, Error, Part, Result};
use rrouter_store::Guardrails;
use serde_json::Value;

#[derive(Debug, Clone)]
pub(super) enum PostStop {
    Blocked(String),
    Unavailable(String),
}

impl PostStop {
    pub(super) fn status(&self) -> u16 {
        match self {
            Self::Blocked(_) => 400,
            Self::Unavailable(_) => 503,
        }
    }

    pub(super) fn note(&self) -> &'static str {
        match self {
            Self::Blocked(_) => "guardrail blocked the completion",
            Self::Unavailable(_) => "the external guardrail was unavailable",
        }
    }

    pub(super) fn response(&self, inbound: Dialect) -> Response {
        match self {
            Self::Blocked(reason) => guardrail_blocked_response(inbound, reason),
            Self::Unavailable(detail) => guardrail_unavailable_response(inbound, detail),
        }
    }
}

pub(super) async fn external_post_check(
    http: &reqwest::Client,
    cfg: &crate::guardrail::Config,
    response: &mut ChatResponse,
    call: crate::guardrail::Call<'_>,
) -> Option<PostStop> {
    match crate::guardrail::post(http, cfg, call, &reply_text(response)).await {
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

pub(super) fn replace_messages(body: &mut Value, messages: Value) {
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

pub(super) fn guardrail_blocked_response(inbound: Dialect, reason: &str) -> Response {
    guardrail_error_response(
        inbound,
        StatusCode::BAD_REQUEST,
        reason,
        "guardrail_blocked",
    )
}

pub(super) fn guardrail_unavailable_response(inbound: Dialect, detail: &str) -> Response {
    let message = format!("the external guardrail could not be reached: {detail}");
    guardrail_error_response(
        inbound,
        StatusCode::SERVICE_UNAVAILABLE,
        &message,
        "guardrail_unavailable",
    )
}

pub(super) fn guard_output(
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

pub(super) fn reply_text(response: &ChatResponse) -> String {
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
