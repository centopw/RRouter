use std::time::Duration;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::metrics::{ExternalOutcome, Stage};

pub const DEFAULT_TIMEOUT_MS: u64 = 1500;
pub const MIN_TIMEOUT_MS: u64 = 50;
pub const MAX_TIMEOUT_MS: u64 = 30_000;
pub const MAX_SECRET_CHARS: usize = 512;
pub const MAX_URL_CHARS: usize = 2048;
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_REASON_CHARS: usize = 500;
pub const SECRET_HEADER: &str = "x-guardrail-secret";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Pre,
    Post,
    Both,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Pre, Mode::Post, Mode::Both];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Post => "post",
            Self::Both => "both",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pre" => Some(Self::Pre),
            "post" => Some(Self::Post),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub const fn runs_pre(self) -> bool {
        matches!(self, Self::Pre | Self::Both)
    }

    pub const fn runs_post(self) -> bool {
        matches!(self, Self::Post | Self::Both)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub url: String,
    pub mode: Mode,
    pub timeout: Duration,
    pub fail_open: bool,
    pub secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    Block { reason: String },
    Redact { payload: Value },
    Unavailable { detail: String },
}

#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub model: &'a str,
    pub key_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub request_id: Uuid,
}

pub async fn pre(http: &reqwest::Client, cfg: &Config, call: Call<'_>, body: &Value) -> Verdict {
    let mut payload = json!({
        "stage": "pre",
        "model": call.model,
        "key_id": call.key_id.map(|id| id.to_string()),
        "team_id": call.team_id.map(|id| id.to_string()),
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(messages) = body.get("messages") {
            object.insert("messages".to_string(), messages.clone());
        } else if let Some(input) = body.get("input") {
            object.insert("input".to_string(), input.clone());
        }
    }
    match exchange(http, cfg, call, Stage::Input, payload).await {
        Verdict::Redact { payload } if !payload.is_array() => failed(
            cfg,
            call,
            Stage::Input,
            "redact action requires a messages array",
        ),
        verdict => verdict,
    }
}

pub async fn post(
    http: &reqwest::Client,
    cfg: &Config,
    call: Call<'_>,
    completion: &str,
) -> Verdict {
    let payload = json!({
        "stage": "post",
        "model": call.model,
        "completion": completion,
        "key_id": call.key_id.map(|id| id.to_string()),
        "team_id": call.team_id.map(|id| id.to_string()),
    });
    match exchange(http, cfg, call, Stage::Output, payload).await {
        Verdict::Redact { payload } => match redacted_text(&payload) {
            Some(text) => Verdict::Redact {
                payload: Value::String(text),
            },
            None => failed(
                cfg,
                call,
                Stage::Output,
                "redact action carries no text or message content",
            ),
        },
        verdict => verdict,
    }
}

async fn exchange(
    http: &reqwest::Client,
    cfg: &Config,
    call: Call<'_>,
    stage: Stage,
    payload: Value,
) -> Verdict {
    let verdict = match send(http, cfg, call, stage, &payload).await {
        Ok(value) => parse(&value),
        Err(detail) => Err(detail),
    };
    match verdict {
        Ok(Verdict::Allow) => {
            crate::metrics::external_decision(stage, ExternalOutcome::Allow);
            tracing::info!(
                request_id = %call.request_id,
                stage = stage.as_str(),
                decision = "allow",
                "external guardrail decision"
            );
            Verdict::Allow
        }
        Ok(Verdict::Block { reason }) => {
            crate::metrics::external_decision(stage, ExternalOutcome::Block);
            tracing::info!(
                request_id = %call.request_id,
                stage = stage.as_str(),
                decision = "block",
                reason = %reason,
                "external guardrail decision"
            );
            Verdict::Block { reason }
        }
        Ok(Verdict::Redact { payload }) => {
            crate::metrics::external_decision(stage, ExternalOutcome::Redact);
            tracing::info!(
                request_id = %call.request_id,
                stage = stage.as_str(),
                decision = "redact",
                "external guardrail decision"
            );
            Verdict::Redact { payload }
        }
        Ok(Verdict::Unavailable { detail }) => Verdict::Unavailable { detail },
        Err(detail) => failed(cfg, call, stage, &detail),
    }
}

async fn send(
    http: &reqwest::Client,
    cfg: &Config,
    call: Call<'_>,
    stage: Stage,
    payload: &Value,
) -> Result<Value, String> {
    let mut request = http
        .post(&cfg.url)
        .header("content-type", "application/json")
        .header("x-guardrail-stage", stage_header(stage))
        .header("x-rrouter-request-id", call.request_id.to_string())
        .json(payload);
    if let Some(secret) = &cfg.secret {
        request = request.header(SECRET_HEADER, secret);
    }

    let bounded = tokio::time::timeout(cfg.timeout, async move {
        let response = request
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = response.status();
        let bytes = read_bounded(response).await?;
        Ok::<(u16, Vec<u8>), String>((status.as_u16(), bytes))
    })
    .await
    .map_err(|_| format!("no answer within {} ms", cfg.timeout.as_millis()))?;

    let (status, bytes) = bounded?;
    if !(200..300).contains(&status) {
        return Err(format!("hook returned HTTP {status}"));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("hook returned invalid JSON: {e}"))
}

fn stage_header(stage: Stage) -> &'static str {
    match stage {
        Stage::Input => "pre",
        Stage::Output => "post",
    }
}

async fn read_bounded(response: reqwest::Response) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt as _;

    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("reading hook answer failed: {e}"))?;
        if out.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(format!("hook answer exceeds {MAX_RESPONSE_BYTES} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn parse(value: &Value) -> Result<Verdict, String> {
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "hook answer has no action".to_string())?;
    match action {
        "allow" => Ok(Verdict::Allow),
        "block" => {
            let reason = value
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("blocked by the external guardrail");
            Ok(Verdict::Block {
                reason: truncate(reason),
            })
        }
        "redact" => {
            let payload = value
                .get("messages")
                .or_else(|| value.get("text"))
                .cloned()
                .ok_or_else(|| "redact action carries no messages or text".to_string())?;
            Ok(Verdict::Redact { payload })
        }
        other => Err(format!("hook returned an unknown action {other:?}")),
    }
}

fn truncate(text: &str) -> String {
    text.chars().take(MAX_REASON_CHARS).collect()
}

fn redacted_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let mut segments: Vec<&str> = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => segments.push(text.as_str()),
                    Value::Object(object) => {
                        if let Some(text) = object.get("content").and_then(Value::as_str) {
                            segments.push(text);
                        }
                    }
                    _ => {}
                }
            }
            (!segments.is_empty()).then(|| segments.join("\n"))
        }
        _ => None,
    }
}

fn failed(cfg: &Config, call: Call<'_>, stage: Stage, detail: &str) -> Verdict {
    if cfg.fail_open {
        crate::metrics::external_decision(stage, ExternalOutcome::ErrorOpen);
        tracing::warn!(
            request_id = %call.request_id,
            stage = stage.as_str(),
            error = %detail,
            "external guardrail unavailable; failing open"
        );
        Verdict::Allow
    } else {
        crate::metrics::external_decision(stage, ExternalOutcome::ErrorClosed);
        tracing::warn!(
            request_id = %call.request_id,
            stage = stage.as_str(),
            error = %detail,
            "external guardrail unavailable; failing closed"
        );
        Verdict::Unavailable {
            detail: detail.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_carry_the_expected_stages() {
        assert!(Mode::Pre.runs_pre() && !Mode::Pre.runs_post());
        assert!(Mode::Post.runs_post() && !Mode::Post.runs_pre());
        assert!(Mode::Both.runs_pre() && Mode::Both.runs_post());
        for mode in Mode::ALL {
            assert_eq!(Mode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(Mode::parse("stream"), None);
    }

    #[test]
    fn answers_parse_into_verdicts() {
        assert_eq!(parse(&json!({"action": "allow"})), Ok(Verdict::Allow));
        assert_eq!(
            parse(&json!({"action": "block", "reason": "no pii"})),
            Ok(Verdict::Block {
                reason: "no pii".into()
            })
        );
        assert_eq!(
            parse(&json!({"action": "block"})),
            Ok(Verdict::Block {
                reason: "blocked by the external guardrail".into()
            })
        );
        assert_eq!(
            parse(&json!({"action": "redact", "messages": [{"role": "user", "content": "x"}]})),
            Ok(Verdict::Redact {
                payload: json!([{"role": "user", "content": "x"}])
            })
        );
        assert!(parse(&json!({"action": "redact"})).is_err());
        assert!(parse(&json!({"action": "rewrite"})).is_err());
        assert!(parse(&json!({})).is_err());
    }

    #[test]
    fn post_redaction_reads_text_or_message_content() {
        assert_eq!(
            redacted_text(&json!("clean answer")),
            Some("clean answer".into())
        );
        assert_eq!(
            redacted_text(&json!([{"role": "assistant", "content": "a"}, "b"])),
            Some("a\nb".into())
        );
        assert_eq!(redacted_text(&json!({"role": "assistant"})), None);
        assert_eq!(redacted_text(&json!(7)), None);
    }

    #[test]
    fn long_reasons_are_bounded() {
        let long = "x".repeat(MAX_REASON_CHARS + 50);
        let Ok(Verdict::Block { reason }) = parse(&json!({"action": "block", "reason": long}))
        else {
            panic!("block expected");
        };
        assert_eq!(reason.chars().count(), MAX_REASON_CHARS);
    }
}
