use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{HeaderValue, CONTENT_LENGTH, CONTENT_TYPE, HOST, TRANSFER_ENCODING};
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::StreamExt;
use rrouter_core::Error;
use serde_json::{json, Map, Value};

use crate::proxy;
use crate::state::AppState;

const OLLAMA_API_VERSION: &str = "0.12.6";
const CHAT_PATH: &str = "/v1/chat/completions";
const REQUEST_LIMIT: usize = 16 * 1024 * 1024;
const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/version", get(version))
        .route("/api/tags", get(tags))
        .route("/api/show", post(show))
        .route("/api/chat", post(chat))
        .route("/api/generate", post(generate))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Chat,
    Generate,
}

fn failure(status: StatusCode, message: impl Into<String>) -> Response {
    (status, axum::Json(json!({ "error": message.into() }))).into_response()
}

fn from_error(err: &Error) -> Response {
    let status = StatusCode::from_u16(err.status()).unwrap_or(StatusCode::BAD_GATEWAY);
    failure(status, err.to_string())
}

fn upstream_failure(status: StatusCode, value: &Value) -> Response {
    let message = value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .map(str::to_string)
        .unwrap_or_else(|| {
            status
                .canonical_reason()
                .unwrap_or("upstream error")
                .to_string()
        });
    failure(status, message)
}

async fn read_json(body: Body) -> Result<Value, Box<Response>> {
    let bytes = axum::body::to_bytes(body, REQUEST_LIMIT)
        .await
        .map_err(|e| {
            Box::new(failure(
                StatusCode::BAD_REQUEST,
                crate::error::unreadable_body(&e, REQUEST_LIMIT).to_string(),
            ))
        })?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    crate::error::parse_request_body(&bytes)
        .map_err(|e| Box::new(failure(StatusCode::BAD_REQUEST, e.to_string())))
}

async fn read_response(response: Response) -> Result<(StatusCode, Value), Box<Response>> {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), RESPONSE_LIMIT)
        .await
        .map_err(|e| Box::new(failure(StatusCode::BAD_GATEWAY, format!("body: {e}"))))?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

async fn listed(state: &Arc<AppState>, headers: HeaderMap) -> Result<Vec<Value>, Box<Response>> {
    let response =
        crate::routes::catalog::models::list_models(State(Arc::clone(state)), headers.clone())
            .await;
    let (status, value) = read_response(response).await?;
    if !status.is_success() {
        return Err(Box::new(upstream_failure(status, &value)));
    }
    Ok(value
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn digest(name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

fn stamp(created: i64) -> String {
    jiff::Timestamp::from_second(created)
        .map(|stamp| stamp.to_string())
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

fn ollama_details(value: &Value) -> Value {
    let details = value.get("details").and_then(Value::as_object);
    let capabilities = value.get("capabilities").and_then(Value::as_object);
    let pick = |key: &str, alias: &str| {
        details
            .and_then(|details| details.get(key))
            .and_then(Value::as_str)
            .or_else(|| {
                capabilities
                    .and_then(|capabilities| capabilities.get(alias))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default()
            .to_string()
    };
    let pick_one = |key: &str| pick(key, key);
    let family = pick_one("family");
    json!({
        "parent_model": "",
        "format": if pick_one("format").is_empty() { "gguf".to_string() } else { pick_one("format") },
        "family": family.clone(),
        "families": if family.is_empty() { Vec::<String>::new() } else { vec![family] },
        "parameter_size": pick("parameter_size", "parameters"),
        "quantization_level": pick_one("quantization_level"),
    })
}

fn ollama_capabilities(value: &Value) -> Vec<String> {
    let caps = value.get("capabilities");
    let flag = |key: &str| {
        caps.and_then(|caps| caps.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let mut out = vec!["completion".to_string()];
    if flag("tools") {
        out.push("tools".to_string());
    }
    if flag("vision") {
        out.push("vision".to_string());
    }
    if flag("reasoning") {
        out.push("thinking".to_string());
    }
    out
}

fn tag_entry(value: &Value) -> Option<Value> {
    let name = value.get("id").and_then(Value::as_str)?;
    if name.is_empty() {
        return None;
    }
    let created = value.get("created").and_then(Value::as_i64).unwrap_or(0);
    Some(json!({
        "name": name,
        "model": name,
        "modified_at": stamp(created),
        "size": 0,
        "digest": digest(name),
        "details": ollama_details(value),
        "capabilities": ollama_capabilities(value),
    }))
}

async fn version(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(err) = state.authenticate(&headers).await {
        return from_error(&err);
    }
    axum::Json(json!({ "version": OLLAMA_API_VERSION })).into_response()
}

async fn tags(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let listed = match listed(&state, headers).await {
        Ok(listed) => listed,
        Err(response) => return *response,
    };
    let models: Vec<Value> = listed.iter().filter_map(tag_entry).collect();
    axum::Json(json!({ "models": models })).into_response()
}

async fn show(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Body) -> Response {
    let value = match read_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(model) = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    else {
        return failure(StatusCode::BAD_REQUEST, "model is required");
    };
    let entries = match listed(&state, headers).await {
        Ok(entries) => entries,
        Err(response) => return *response,
    };
    let Some(entry) = entries.iter().find(|entry| {
        entry.get("id").and_then(Value::as_str) == Some(model)
            || entry.get("model").and_then(Value::as_str) == Some(model)
    }) else {
        return failure(StatusCode::NOT_FOUND, format!("model {model:?} not found"));
    };
    let context = entry
        .get("context_length")
        .and_then(Value::as_u64)
        .or_else(|| entry.get("context_window").and_then(Value::as_u64))
        .unwrap_or(0);
    let max_output = entry
        .get("max_output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let details = ollama_details(entry);
    let family = details
        .get("family")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let architecture = if family.is_empty() {
        "unknown".to_string()
    } else {
        family.clone()
    };
    let mut model_info = Map::new();
    model_info.insert(
        "general.architecture".to_string(),
        Value::String(architecture.clone()),
    );
    model_info.insert("general.context_length".to_string(), json!(context));
    if architecture != "unknown" {
        model_info.insert(format!("{architecture}.context_length"), json!(context));
    }
    if max_output > 0 {
        model_info.insert("general.max_output_tokens".to_string(), json!(max_output));
    }
    axum::Json(json!({
        "name": model,
        "model": model,
        "parent_model": "",
        "details": details,
        "capabilities": ollama_capabilities(entry),
        "model_info": Value::Object(model_info),
        "modelfile": "",
        "parameters": "",
        "template": "",
        "system": "",
        "license": "",
    }))
    .into_response()
}

fn image_url(raw: &str) -> String {
    if raw.starts_with("data:") {
        raw.to_string()
    } else {
        format!("data:image/jpeg;base64,{raw}")
    }
}

fn ollama_messages(value: &Value) -> Result<Vec<Value>, String> {
    let Some(list) = value.get("messages").and_then(Value::as_array) else {
        return Err("messages is required".to_string());
    };
    let mut out = Vec::with_capacity(list.len());
    for message in list {
        let Some(object) = message.as_object() else {
            return Err("every message must be an object".to_string());
        };
        let role = object
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .to_string();
        let text = object.get("content").and_then(Value::as_str).unwrap_or("");
        let images: Vec<&str> = object
            .get("images")
            .and_then(Value::as_array)
            .map(|images| images.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut entry = Map::new();
        entry.insert("role".to_string(), Value::String(role));
        if images.is_empty() {
            entry.insert("content".to_string(), Value::String(text.to_string()));
        } else {
            let mut parts = vec![json!({ "type": "text", "text": text })];
            for image in images {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": image_url(image) },
                }));
            }
            entry.insert("content".to_string(), Value::Array(parts));
        }
        if let Some(calls) = object.get("tool_calls") {
            entry.insert("tool_calls".to_string(), calls.clone());
        }
        if let Some(name) = object.get("tool_name").and_then(Value::as_str) {
            entry.insert("name".to_string(), json!(name));
        }
        out.push(Value::Object(entry));
    }
    if out.is_empty() {
        return Err("messages must not be empty".to_string());
    }
    Ok(out)
}

fn apply_options(body: &mut Map<String, Value>, options: &Map<String, Value>) {
    for (from, to) in [
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("seed", "seed"),
        ("frequency_penalty", "frequency_penalty"),
        ("presence_penalty", "presence_penalty"),
        ("num_predict", "max_tokens"),
    ] {
        if let Some(value) = options.get(from).filter(|value| !value.is_null()) {
            body.insert(to.to_string(), value.clone());
        }
    }
    if let Some(stop) = options.get("stop").filter(|value| !value.is_null()) {
        let stops: Vec<Value> = match stop {
            Value::String(text) => vec![Value::String(text.clone())],
            Value::Array(items) => items.clone(),
            _ => Vec::new(),
        };
        if !stops.is_empty() {
            body.insert("stop".to_string(), Value::Array(stops));
        }
    }
}

fn passthrough(value: &Value, body: &mut Map<String, Value>) {
    for key in ["num_ctx", "keep_alive"] {
        if let Some(field) = value.get(key).filter(|field| !field.is_null()) {
            body.insert(key.to_string(), field.clone());
        }
    }
    if let Some(options) = value.get("options").and_then(Value::as_object) {
        for key in ["num_ctx", "keep_alive"] {
            if let Some(field) = options.get(key).filter(|field| !field.is_null()) {
                body.insert(key.to_string(), field.clone());
            }
        }
    }
    if let Some(policy) = value.get("provider").filter(|policy| policy.is_object()) {
        body.insert("provider".to_string(), policy.clone());
    }
}

fn chat_body(value: &Value, model: &str, stream: bool) -> Result<Value, String> {
    let messages = ollama_messages(value)?;
    let mut body = Map::new();
    body.insert("model".to_string(), json!(model));
    body.insert("messages".to_string(), Value::Array(messages));
    body.insert("stream".to_string(), json!(stream));
    if let Some(tools) = value
        .get("tools")
        .filter(|tools| tools.as_array().is_some_and(|items| !items.is_empty()))
    {
        body.insert("tools".to_string(), tools.clone());
    }
    match value.get("format") {
        Some(Value::String(format)) if format == "json" => {
            body.insert(
                "response_format".to_string(),
                json!({ "type": "json_object" }),
            );
        }
        Some(Value::Object(_)) => {
            body.insert(
                "response_format".to_string(),
                json!({ "type": "json_object" }),
            );
        }
        _ => {}
    }
    if let Some(options) = value.get("options").and_then(Value::as_object) {
        apply_options(&mut body, options);
    }
    passthrough(value, &mut body);
    Ok(Value::Object(body))
}

fn generate_body(value: &Value, model: &str, stream: bool) -> Result<Value, String> {
    let Some(prompt) = value.get("prompt").and_then(Value::as_str) else {
        return Err("prompt is required".to_string());
    };
    let mut messages = Vec::with_capacity(2);
    if let Some(system) = value
        .get("system")
        .and_then(Value::as_str)
        .filter(|system| !system.is_empty())
    {
        messages.push(json!({ "role": "system", "content": system }));
    }
    let images: Vec<&str> = value
        .get("images")
        .and_then(Value::as_array)
        .map(|images| images.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if images.is_empty() {
        messages.push(json!({ "role": "user", "content": prompt }));
    } else {
        let mut parts = vec![json!({ "type": "text", "text": prompt })];
        for image in images {
            parts.push(json!({
                "type": "image_url",
                "image_url": { "url": image_url(image) },
            }));
        }
        messages.push(json!({ "role": "user", "content": parts }));
    }
    let mut body = Map::new();
    body.insert("model".to_string(), json!(model));
    body.insert("messages".to_string(), Value::Array(messages));
    body.insert("stream".to_string(), json!(stream));
    match value.get("format") {
        Some(Value::String(format)) if format == "json" => {
            body.insert(
                "response_format".to_string(),
                json!({ "type": "json_object" }),
            );
        }
        Some(Value::Object(_)) => {
            body.insert(
                "response_format".to_string(),
                json!({ "type": "json_object" }),
            );
        }
        _ => {}
    }
    if let Some(options) = value.get("options").and_then(Value::as_object) {
        apply_options(&mut body, options);
    }
    passthrough(value, &mut body);
    Ok(Value::Object(body))
}

fn chat_request(headers: &HeaderMap, body: &Value) -> Result<Request<Body>, Box<Response>> {
    let uri: Uri = CHAT_PATH.parse().map_err(|_| {
        Box::new(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "bad internal path",
        ))
    })?;
    let mut request = Request::builder().method(Method::POST).uri(uri);
    let out = request.headers_mut().ok_or_else(|| {
        Box::new(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "bad internal request",
        ))
    })?;
    for (name, value) in headers {
        if matches!(*name, CONTENT_LENGTH | TRANSFER_ENCODING | HOST) {
            continue;
        }
        out.insert(name.clone(), value.clone());
    }
    out.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    request.body(Body::from(body.to_string())).map_err(|e| {
        Box::new(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("request: {e}"),
        ))
    })
}

fn tool_calls(message: &Value) -> Option<Value> {
    let calls = message.get("tool_calls")?.as_array()?;
    if calls.is_empty() {
        return None;
    }
    let mapped: Vec<Value> = calls
        .iter()
        .map(|call| {
            let function = call.get("function").cloned().unwrap_or(Value::Null);
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = match function.get("arguments") {
                Some(Value::String(raw)) => {
                    serde_json::from_str(raw).unwrap_or(Value::String(raw.clone()))
                }
                Some(other) => other.clone(),
                None => json!({}),
            };
            json!({ "function": { "name": name, "arguments": arguments } })
        })
        .collect();
    Some(Value::Array(mapped))
}

fn content_of(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

fn done_reason(reason: Option<&str>) -> &'static str {
    match reason {
        Some("length") | Some("max_tokens") => "length",
        Some("load") => "load",
        _ => "stop",
    }
}

fn counts(value: &Value) -> (u64, u64) {
    let usage = value.get("usage");
    let count = |key: &str| {
        usage
            .and_then(|usage| usage.get(key))
            .and_then(Value::as_u64)
            .or_else(|| {
                usage
                    .and_then(|usage| usage.get(key))
                    .and_then(Value::as_f64)
                    .map(|n| n as u64)
            })
            .unwrap_or(0)
    };
    (count("prompt_tokens"), count("completion_tokens"))
}

fn translated(value: &Value, model: &str, mode: Mode, elapsed: Duration) -> Value {
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .cloned()
        .unwrap_or(Value::Null);
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let texts = content_of(&message);
    let reason = choice.get("finish_reason").and_then(Value::as_str);
    let (prompt_eval_count, eval_count) = counts(value);
    let created_at = stamp(crate::now_unix());
    let total = elapsed.as_nanos().min(u64::MAX as u128) as u64;
    match mode {
        Mode::Chat => {
            let mut out = json!({
                "model": model,
                "created_at": created_at,
                "message": { "role": "assistant", "content": texts },
                "done": true,
                "done_reason": done_reason(reason),
                "total_duration": total,
                "load_duration": 0,
                "prompt_eval_count": prompt_eval_count,
                "prompt_eval_duration": 0,
                "eval_count": eval_count,
                "eval_duration": total,
            });
            if let Some(calls) = tool_calls(&message) {
                out["message"]["tool_calls"] = calls;
            }
            out
        }
        Mode::Generate => json!({
            "model": model,
            "created_at": created_at,
            "response": texts,
            "done": true,
            "done_reason": done_reason(reason),
            "context": [],
            "total_duration": total,
            "load_duration": 0,
            "prompt_eval_count": prompt_eval_count,
            "prompt_eval_duration": 0,
            "eval_count": eval_count,
            "eval_duration": total,
        }),
    }
}

fn chunk_line(
    model: &str,
    mode: Mode,
    text: &str,
    tool_calls: Option<&Value>,
    done: bool,
    reason: Option<&str>,
    elapsed: Duration,
) -> Bytes {
    let created_at = stamp(crate::now_unix());
    let total = elapsed.as_nanos().min(u64::MAX as u128) as u64;
    let value = match (mode, done) {
        (Mode::Chat, false) => {
            let mut message = json!({ "role": "assistant", "content": text });
            if let Some(calls) = tool_calls {
                message["tool_calls"] = calls.clone();
            }
            json!({
                "model": model,
                "created_at": created_at,
                "message": message,
                "done": false,
            })
        }
        (Mode::Chat, true) => {
            let mut message = json!({ "role": "assistant", "content": "" });
            if let Some(calls) = tool_calls {
                message["tool_calls"] = calls.clone();
            }
            json!({
                "model": model,
                "created_at": created_at,
                "message": message,
                "done": true,
                "done_reason": done_reason(reason),
                "total_duration": total,
                "load_duration": 0,
                "prompt_eval_count": 0,
                "prompt_eval_duration": 0,
                "eval_count": 0,
                "eval_duration": 0,
            })
        }
        (Mode::Generate, false) => json!({
            "model": model,
            "created_at": created_at,
            "response": text,
            "done": false,
        }),
        (Mode::Generate, true) => json!({
            "model": model,
            "created_at": created_at,
            "response": "",
            "done": true,
            "done_reason": done_reason(reason),
            "context": [],
            "total_duration": total,
            "load_duration": 0,
            "prompt_eval_count": 0,
            "prompt_eval_duration": 0,
            "eval_count": 0,
            "eval_duration": 0,
        }),
    };
    Bytes::from(format!("{value}\n"))
}

fn sse_payload(line: &str) -> Option<&str> {
    let line = line.trim_end_matches('\r');
    line.strip_prefix("data:")
        .map(str::trim)
        .filter(|payload| !payload.is_empty())
}

fn delta_of(chunk: &Value) -> (String, Option<Value>) {
    let delta = chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("delta"))
        .cloned()
        .unwrap_or(Value::Null);
    (content_of(&delta), tool_calls(&delta))
}

fn finish_of(chunk: &Value) -> Option<String> {
    chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

struct Pump {
    buffer: Vec<u8>,
    model: String,
    mode: Mode,
    reason: Option<String>,
    calls: Option<Value>,
}

impl Pump {
    fn feed(&mut self, chunk: &[u8], elapsed: Duration) -> Vec<Bytes> {
        self.buffer.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            if let Some(payload) = sse_payload(text) {
                if payload == "[DONE]" {
                    out.push(chunk_line(
                        &self.model,
                        self.mode,
                        "",
                        self.calls.as_ref(),
                        true,
                        self.reason.as_deref(),
                        elapsed,
                    ));
                    continue;
                }
                let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
                    continue;
                };
                if let Some(reason) = finish_of(&chunk) {
                    self.reason = Some(reason);
                }
                let (text, calls) = delta_of(&chunk);
                if let Some(calls) = calls {
                    self.calls = Some(calls);
                }
                if !text.is_empty() {
                    out.push(chunk_line(
                        &self.model,
                        self.mode,
                        &text,
                        None,
                        false,
                        None,
                        elapsed,
                    ));
                }
            }
        }
        out
    }

    fn finish(&mut self, elapsed: Duration) -> Vec<Bytes> {
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let remaining: Vec<u8> = std::mem::take(&mut self.buffer);
        let Ok(text) = std::str::from_utf8(&remaining) else {
            return Vec::new();
        };
        let Some(payload) = sse_payload(text) else {
            return Vec::new();
        };
        if payload == "[DONE]" {
            return vec![chunk_line(
                &self.model,
                self.mode,
                "",
                self.calls.as_ref(),
                true,
                self.reason.as_deref(),
                elapsed,
            )];
        }
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
            return Vec::new();
        };
        if let Some(reason) = finish_of(&chunk) {
            self.reason = Some(reason);
        }
        let (text, calls) = delta_of(&chunk);
        if calls.is_some() {
            self.calls = calls;
        }
        if text.is_empty() {
            return Vec::new();
        }
        vec![chunk_line(
            &self.model,
            self.mode,
            &text,
            None,
            false,
            None,
            elapsed,
        )]
    }
}

async fn pump(
    response: Response,
    model: String,
    mode: Mode,
    started: Instant,
    sender: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
) {
    let mut upstream = response.into_body().into_data_stream();
    let mut state = Pump {
        buffer: Vec::new(),
        model,
        mode,
        reason: None,
        calls: None,
    };
    while let Some(frame) = upstream.next().await {
        let frame = match frame {
            Ok(frame) => frame,
            Err(err) => {
                let _ = sender
                    .send(Err(std::io::Error::other(err.to_string())))
                    .await;
                return;
            }
        };
        for line in state.feed(&frame, started.elapsed()) {
            if sender.send(Ok(line)).await.is_err() {
                return;
            }
        }
    }
    for line in state.finish(started.elapsed()) {
        if sender.send(Ok(line)).await.is_err() {
            return;
        }
    }
}

fn streaming(response: Response, model: String, mode: Mode, started: Instant) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel(16);
    tokio::spawn(pump(response, model, mode, started, sender));
    let body = Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(receiver));
    let mut out = Response::new(body);
    out.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    out
}

async fn relay(
    state: Arc<AppState>,
    headers: HeaderMap,
    body: Value,
    model: String,
    mode: Mode,
    stream: bool,
    started: Instant,
) -> Response {
    let request = match chat_request(&headers, &body) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let response = proxy::proxy(State(state), request).await;
    let status = response.status();
    if !status.is_success() {
        let (_, value) = match read_response(response).await {
            Ok(pair) => pair,
            Err(response) => return *response,
        };
        return upstream_failure(status, &value);
    }
    if stream {
        return streaming(response, model, mode, started);
    }
    let (_, value) = match read_response(response).await {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    axum::Json(translated(&value, &model, mode, started.elapsed())).into_response()
}

async fn chat(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Body) -> Response {
    let started = Instant::now();
    let value = match read_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let stream = value.get("stream").and_then(Value::as_bool).unwrap_or(true);
    let Some(model) = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
    else {
        return failure(StatusCode::BAD_REQUEST, "model is required");
    };
    let request = match chat_body(&value, &model, stream) {
        Ok(request) => request,
        Err(message) => return failure(StatusCode::BAD_REQUEST, message),
    };
    relay(state, headers, request, model, Mode::Chat, stream, started).await
}

async fn generate(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Body) -> Response {
    let started = Instant::now();
    let value = match read_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let stream = value.get("stream").and_then(Value::as_bool).unwrap_or(true);
    let Some(model) = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
    else {
        return failure(StatusCode::BAD_REQUEST, "model is required");
    };
    let request = match generate_body(&value, &model, stream) {
        Ok(request) => request,
        Err(message) => return failure(StatusCode::BAD_REQUEST, message),
    };
    relay(
        state,
        headers,
        request,
        model,
        Mode::Generate,
        stream,
        started,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ollama_message_carries_text_and_inline_images() {
        let body = json!({
            "model": "m",
            "messages": [
                { "role": "system", "content": "be brief" },
                { "role": "user", "content": "what is this", "images": ["AAAA"] }
            ]
        });
        let messages = ollama_messages(&body).expect("messages");
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["content"][0]["text"], "what is this");
        assert_eq!(
            messages[1]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,AAAA"
        );
        assert!(ollama_messages(&json!({ "messages": [] })).is_err());
    }

    #[test]
    fn request_options_become_openai_fields() {
        let body = json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
            "stream": false,
            "options": { "temperature": 0.2, "num_predict": 64, "stop": "END", "num_ctx": 8192 },
            "keep_alive": "5m",
            "format": "json"
        });
        let out = chat_body(&body, "m", false).expect("body");
        assert_eq!(out["temperature"], 0.2);
        assert_eq!(out["max_tokens"], 64);
        assert_eq!(out["stop"], json!(["END"]));
        assert_eq!(out["response_format"]["type"], "json_object");
        assert_eq!(out["num_ctx"], 8192);
        assert_eq!(out["keep_alive"], "5m");
        assert_eq!(out["stream"], false);
    }

    #[test]
    fn a_generate_prompt_becomes_one_user_turn() {
        let body = json!({ "model": "m", "prompt": "hi", "system": "s", "stream": false });
        let out = generate_body(&body, "m", false).expect("body");
        assert_eq!(out["messages"][0]["role"], "system");
        assert_eq!(out["messages"][1]["content"], "hi");
        assert!(generate_body(&json!({ "model": "m" }), "m", false).is_err());
    }

    #[test]
    fn openai_tool_calls_gain_object_arguments() {
        let message = json!({
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": { "name": "read_file", "arguments": "{\"path\":\"/etc/hosts\"}" }
            }]
        });
        let calls = tool_calls(&message).expect("calls");
        assert_eq!(calls[0]["function"]["name"], "read_file");
        assert_eq!(calls[0]["function"]["arguments"]["path"], "/etc/hosts");
    }

    #[test]
    fn a_completion_is_translated_with_usage_and_reason() {
        let value = json!({
            "choices": [{ "message": { "content": "hello" }, "finish_reason": "length" }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 3 }
        });
        let out = translated(&value, "m", Mode::Chat, Duration::from_millis(2));
        assert_eq!(out["message"]["content"], "hello");
        assert_eq!(out["done"], true);
        assert_eq!(out["done_reason"], "length");
        assert_eq!(out["prompt_eval_count"], 7);
        assert_eq!(out["eval_count"], 3);
        let gen = translated(&value, "m", Mode::Generate, Duration::from_millis(2));
        assert_eq!(gen["response"], "hello");
    }

    #[test]
    fn an_sse_stream_becomes_ndjson_lines() {
        let mut pump = Pump {
            buffer: Vec::new(),
            model: "m".to_string(),
            mode: Mode::Chat,
            reason: None,
            calls: None,
        };
        let frames = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" there\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let mut lines = Vec::new();
        for frame in frames.as_bytes().chunks(17) {
            lines.extend(pump.feed(frame, Duration::from_secs(1)));
        }
        lines.extend(pump.finish(Duration::from_secs(2)));
        let text: String = lines
            .iter()
            .map(|line| String::from_utf8_lossy(line).to_string())
            .collect();
        let parsed: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("ndjson"))
            .collect();
        assert_eq!(parsed.len(), 3, "{text}");
        assert_eq!(parsed[0]["message"]["content"], "hi");
        assert_eq!(parsed[1]["message"]["content"], " there");
        assert_eq!(parsed[2]["done"], true);
        assert_eq!(parsed[2]["done_reason"], "stop");
    }

    #[test]
    fn a_tag_entry_is_shaped_like_ollama() {
        let entry = json!({
            "id": "oll:llama3.2",
            "created": 1_700_000_000,
            "context_length": 131_072,
            "capabilities": { "tools": true, "vision": false }
        });
        let tag = tag_entry(&entry).expect("tag");
        assert_eq!(tag["name"], "oll:llama3.2");
        assert_eq!(tag["model"], "oll:llama3.2");
        assert_eq!(tag["details"]["format"], "gguf");
        assert_eq!(tag["capabilities"], json!(["completion", "tools"]));
        assert!(tag["digest"]
            .as_str()
            .expect("digest")
            .starts_with("sha256:"));
        assert_eq!(tag["size"], 0);
    }
}
