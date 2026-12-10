use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use rrouter_core::{ChatRequest, Error, Result, Role, StreamEvent};

use crate::openai_chat::{function_tools, messages_out, OpenAiChatDecoder};

pub const DEFAULT_BASE: &str = "https://api3.qoder.sh";

pub const ALT_BASE: &str = "https://api2.qoder.sh";

pub fn base_for(token: &str) -> &'static str {
    if token.starts_with("jt-") {
        ALT_BASE
    } else {
        DEFAULT_BASE
    }
}

pub const CHAT_SIG_PATH: &str = "/api/v2/service/pro/sse/agent_chat_generation";

pub const MODEL_LIST_SIG_PATH: &str = "/api/v2/model/list";

const CHAT_QUERY: &str = "?FetchKeys=llm_model_result&AgentId=agent_common&Encode=1";

const ALGO_PREFIX: &str = "/algo";

pub const DEFAULT_MAX_TOKENS: u32 = 32_768;

const BUSINESS_NAME_MAX: usize = 30;

pub const QUEUE_CODE: &str = "10605";
pub const QUOTA_CODES: [&str; 2] = ["110", "112"];
const DEFAULT_QUEUE_RETRY_SECS: f64 = 30.0;

pub fn models_url(base: &str) -> String {
    let mut url = String::with_capacity(base.len() + ALGO_PREFIX.len() + MODEL_LIST_SIG_PATH.len());
    url.push_str(base.trim_end_matches('/'));
    url.push_str(ALGO_PREFIX);
    url.push_str(MODEL_LIST_SIG_PATH);
    url
}

pub fn chat_url(base: &str) -> String {
    let mut url = String::with_capacity(base.len() + 96);
    url.push_str(base.trim_end_matches('/'));
    url.push_str(ALGO_PREFIX);
    url.push_str(CHAT_SIG_PATH);
    url.push_str(CHAT_QUERY);
    url
}

pub fn sig_path(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    let path = path.split(['?', '#']).next().unwrap_or(path);
    path.strip_prefix(ALGO_PREFIX).unwrap_or(path).to_string()
}

pub fn session_id(user_id: &str, model: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"qoder-session\0");
    hash.update(user_id.as_bytes());
    hash.update(b"\0");
    hash.update(model.as_bytes());
    hex16(&hash.finalize())
}

fn hex16(digest: &[u8]) -> String {
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

pub struct Envelope<'a> {
    pub model: &'a str,
    pub model_config: &'a Value,
    pub session_id: &'a str,
}

pub fn build_request(req: &ChatRequest, env: &Envelope<'_>) -> Result<Value> {
    let model = env.model.trim();
    if model.is_empty() {
        return Err(Error::BadRequest("a model id is required".into()));
    }
    if !env.model_config.is_object() {
        return Err(Error::Translation(format!(
            "qoder: no model_config for \"{model}\"; fetch the account catalog first"
        )));
    }

    let mut system_parts: Vec<String> = Vec::new();
    if let Some(system) = req.system.as_deref().filter(|s| !s.is_empty()) {
        system_parts.push(system.to_string());
    }
    let mut messages: Vec<Value> = Vec::with_capacity(req.messages.len());
    for msg in &req.messages {
        if msg.role == Role::System {
            let text = msg.joined_text();
            if !text.is_empty() {
                system_parts.push(text);
            }
            continue;
        }
        messages.extend(messages_out(msg)?);
    }

    let tools = function_tools(req);
    let max_tokens = max_tokens(req, env.model_config);
    let is_reasoning = env
        .model_config
        .get("is_reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let last_user = last_user_text(&messages);
    let record_id = record_id(model, &messages, &tools, max_tokens);

    Ok(json!({
        "request_id": Uuid::new_v4().to_string(),
        "request_set_id": record_id,
        "chat_record_id": record_id,
        "session_id": env.session_id,
        "stream": true,
        "chat_task": "FREE_INPUT",
        "is_reply": true,
        "is_retry": false,
        "source": 1,
        "version": "3",
        "session_type": "qodercli",
        "agent_id": "agent_common",
        "task_id": "common",
        "code_language": "",
        "chat_prompt": "",
        "image_urls": Value::Null,
        "aliyun_user_type": "",
        "system": system_parts.join("\n\n"),
        "messages": messages,
        "tools": tools,
        "parameters": {"max_tokens": max_tokens},
        "chat_context": {
            "chatPrompt": "",
            "imageUrls": Value::Null,
            "extra": {
                "context": [],
                "modelConfig": {"key": model, "is_reasoning": is_reasoning},
                "originalContent": last_user,
            },
            "features": [],
            "text": last_user,
        },
        "model_config": env.model_config,
        "business": {
            "product": "cli",
            "version": "1.0.0",
            "type": "agent",
            "stage": "start",
            "id": Uuid::new_v4().to_string(),
            "name": truncate(&last_user, BUSINESS_NAME_MAX),
            "begin_at": now_ms(),
        },
    }))
}

fn max_tokens(req: &ChatRequest, model_config: &Value) -> u32 {
    let catalog = model_config
        .get("max_output_tokens")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_TOKENS);
    match req.max_tokens {
        Some(n) if n > 0 && n < catalog => n,
        _ => catalog,
    }
}

fn last_user_text(messages: &[Value]) -> String {
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        return match message.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
    }
    String::new()
}

fn record_id(model: &str, messages: &[Value], tools: &[Value], max_tokens: u32) -> String {
    let mut hash = Sha256::new();
    hash.update(b"qoder-record\0");
    hash.update(model.as_bytes());
    for message in messages {
        hash.update(b"\0");
        hash.update(message.to_string().as_bytes());
    }
    if !tools.is_empty() {
        hash.update(b"\0");
        hash.update(Value::Array(tools.to_vec()).to_string().as_bytes());
    }
    hash.update(b"\0mt=");
    hash.update(max_tokens.to_string().as_bytes());
    hex16(&hash.finalize())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

#[derive(Debug)]
pub enum Frame {
    Empty,
    Done,
    Payload(Value),
    Failed(Error),
}

pub fn classify(data: &str) -> Frame {
    let data = data.trim();
    if data.is_empty() {
        return Frame::Empty;
    }
    if data == "[DONE]" {
        return Frame::Done;
    }
    let Ok(envelope) = serde_json::from_str::<Value>(data) else {
        return Frame::Empty;
    };
    let Some(status) = envelope.get("statusCodeValue") else {
        return if envelope.get("choices").is_some() {
            Frame::Payload(envelope)
        } else {
            Frame::Empty
        };
    };
    let status = status
        .as_u64()
        .or_else(|| status.as_str().and_then(|s| s.trim().parse().ok()))
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(200);
    let body = match envelope.get("body") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    if status != 200 {
        return Frame::Failed(inner_error(status, &body));
    }
    let body = body.trim();
    if body.is_empty() {
        return Frame::Empty;
    }
    if body == "[DONE]" {
        return Frame::Done;
    }
    match serde_json::from_str::<Value>(body) {
        Ok(payload) => Frame::Payload(payload),
        Err(_) => Frame::Empty,
    }
}

fn data_of(line: &[u8]) -> Option<&str> {
    let line = std::str::from_utf8(line).ok()?;
    let line = line.trim_end_matches(['\r', '\n']).trim();
    line.strip_prefix("data:").map(str::trim_start)
}

pub fn first_line(buf: &[u8]) -> Option<(Frame, usize)> {
    let end = buf.iter().position(|byte| *byte == b'\n')?;
    let frame = match data_of(&buf[..end]) {
        Some(data) => classify(data),
        None => Frame::Empty,
    };
    Some((frame, end + 1))
}

#[derive(Debug, Default)]
pub struct QoderAgentDecoder {
    buf: Vec<u8>,
    inner: OpenAiChatDecoder,
    done: bool,
}

impl QoderAgentDecoder {
    pub fn new(model: &str) -> Self {
        Self {
            inner: OpenAiChatDecoder::new(model),
            ..Self::default()
        }
    }

    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<StreamEvent>) -> Result<()> {
        if self.done {
            return Ok(());
        }
        self.buf.extend_from_slice(chunk);
        while let Some(end) = self.buf.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=end).collect();
            self.line(&line, out)?;
            if self.done {
                self.buf.clear();
                return Ok(());
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            self.line(&line, out)?;
        }
        if !self.done {
            self.done = true;
            self.inner.finish(out)?;
        }
        Ok(())
    }

    fn line(&mut self, line: &[u8], out: &mut Vec<StreamEvent>) -> Result<()> {
        let Some(data) = data_of(line) else {
            return Ok(());
        };
        match classify(data) {
            Frame::Empty => Ok(()),
            Frame::Payload(payload) => self.inner.push_value(&payload, out),
            Frame::Done => {
                self.done = true;
                self.inner.complete(out);
                Ok(())
            }
            Frame::Failed(error) => Err(error),
        }
    }
}

fn inner_error(status: u16, body: &str) -> Error {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let nodes = flatten(parsed.as_ref());
    let code = nodes.iter().find_map(|node| scalar_text(node.get("code")));
    let queued = code.as_deref() == Some(QUEUE_CODE)
        || nodes
            .iter()
            .any(|node| scalar_text(node.get("subCode")).as_deref() == Some("RESOURCE_LIMIT"))
        || nodes.iter().any(|node| {
            node.get("isQueued").and_then(Value::as_bool) == Some(true)
                || node.get("serviceAvailable").and_then(Value::as_bool) == Some(false)
        });
    let quota = code
        .as_deref()
        .is_some_and(|code| QUOTA_CODES.contains(&code))
        || body.to_ascii_lowercase().contains("pricingurl");

    if queued {
        let seconds = nodes
            .iter()
            .find_map(|node| scalar_number(node.get("retryAfterSeconds")))
            .or_else(|| {
                nodes
                    .iter()
                    .find_map(|node| scalar_number(node.get("waitTime")))
            })
            .unwrap_or(DEFAULT_QUEUE_RETRY_SECS)
            .clamp(1.0, 600.0);
        return Error::Upstream {
            provider: "qoder".into(),
            status: 503,
            body: body.to_string(),
            payload: Some(json!({
                "code": QUEUE_CODE,
                "type": "rate_limit_error",
                "retry_after": seconds,
                "message": format!(
                    "qoder model is queued; retry in {}s",
                    seconds.ceil() as u64
                ),
            })),
        };
    }

    if quota {
        return Error::Upstream {
            provider: "qoder".into(),
            status: 429,
            body: body.to_string(),
            payload: Some(json!({
                "code": code,
                "type": "insufficient_quota",
                "message": if body.trim().is_empty() {
                    "qoder account is out of quota".to_string()
                } else {
                    body.to_string()
                },
            })),
        };
    }

    let status = if (400..=599).contains(&status) {
        status
    } else {
        502
    };
    Error::Upstream {
        provider: "qoder".into(),
        status,
        body: body.to_string(),
        payload: parsed,
    }
}

fn flatten(root: Option<&Value>) -> Vec<Value> {
    const NESTED: [&str; 7] = [
        "error", "data", "body", "message", "cause", "result", "payload",
    ];
    const MAX_NODES: usize = 32;
    let mut out: Vec<Value> = Vec::new();
    let mut queue: Vec<Value> = root.cloned().into_iter().collect();
    while let Some(node) = queue.pop() {
        if out.len() >= MAX_NODES {
            break;
        }
        match &node {
            Value::Object(map) => {
                for key in NESTED {
                    let Some(value) = map.get(key) else { continue };
                    match value {
                        Value::Object(_) | Value::Array(_) => queue.push(value.clone()),
                        Value::String(text) => {
                            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                                if parsed.is_object() || parsed.is_array() {
                                    queue.push(parsed);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                out.push(node);
            }
            Value::Array(items) => queue.extend(items.iter().cloned()),
            _ => {}
        }
    }
    out
}

fn scalar_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.trim().to_string()).filter(|t| !t.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn scalar_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_token_uses_api2_for_chat_and_catalog_while_a_device_token_uses_api3() {
        assert_eq!(base_for("jt-job"), ALT_BASE);
        assert_eq!(base_for("dt-device"), DEFAULT_BASE);
        assert_eq!(base_for(""), DEFAULT_BASE);

        for (token, origin) in [("jt-job", ALT_BASE), ("dt-device", DEFAULT_BASE)] {
            let base = base_for(token);
            assert!(chat_url(base).starts_with(&format!("{origin}/algo/")));
            assert!(models_url(base).starts_with(&format!("{origin}/algo/")));
        }
    }
}
