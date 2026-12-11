use std::future::Future;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const HARD_MAX_TOKENS: u32 = 1_048_576;

pub const CONTEXT_LADDER: [u32; 8] = [
    8_192, 16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576,
];

pub const DEFAULT_CEILING: u32 = 131_072;

pub const DEFAULT_MAX_OUTPUT: u32 = 32_768;

pub const RECALL_FALLBACK_TOKENS: u32 = 16_384;

pub const CONTEXT_BINARY_SEARCH_CALLS: u32 = 4;

const BINARY_SEARCH_FLOOR: u32 = 1_024;

const CONTEXT_ANSWER_TOKENS: u32 = 16;

const CHARS_PER_TOKEN: u32 = 4;

const FILLER: &str = "The quick brown fox jumps over the lazy dog. ";

pub const RED_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mP4z8CAFTEMLQkAKP8/wc53yE8AAAAASUVORK5CYII=";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Context,
    Recall,
    MaxOutput,
    Vision,
    Tools,
    Reasoning,
    Structured,
}

impl ProbeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Recall => "recall",
            Self::MaxOutput => "max_output",
            Self::Vision => "vision",
            Self::Tools => "tools",
            Self::Reasoning => "reasoning",
            Self::Structured => "structured",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "context" => Some(Self::Context),
            "recall" => Some(Self::Recall),
            "max_output" => Some(Self::MaxOutput),
            "vision" => Some(Self::Vision),
            "tools" => Some(Self::Tools),
            "reasoning" => Some(Self::Reasoning),
            "structured" => Some(Self::Structured),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Pass,
    Fail,
    Error,
    Skipped,
}

impl ProbeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeRequest {
    pub model: String,
    pub kinds: Vec<ProbeKind>,

    pub ceiling: Option<u32>,
    pub known_context: Option<u32>,
    pub known_max_output: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub kind: ProbeKind,
    pub status: ProbeStatus,
    pub latency_ms: u64,
    pub detail: String,
    pub data: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detected {
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub vision: Option<bool>,
    pub tools: Option<bool>,
    pub reasoning: Option<bool>,
    pub structured: Option<bool>,
}

pub async fn run_probe<F, Fut>(
    req: &ProbeRequest,
    chat: F,
    mut on_result: impl FnMut(&ProbeResult),
) -> Vec<ProbeResult>
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut kinds: Vec<ProbeKind> = Vec::with_capacity(req.kinds.len());
    for kind in &req.kinds {
        if !kinds.contains(kind) {
            kinds.push(*kind);
        }
    }

    let mut results = Vec::with_capacity(kinds.len());

    let mut accepted_context = None;
    if kinds.contains(&ProbeKind::Context) {
        let result = probe_context(req, &chat).await;
        if result.status == ProbeStatus::Pass {
            accepted_context = result
                .data
                .get("accepted_tokens")
                .and_then(Value::as_u64)
                .map(|tokens| tokens as u32);
        }
        on_result(&result);
        results.push(result);
    }

    for kind in kinds {
        if kind == ProbeKind::Context {
            continue;
        }
        let result = match kind {
            ProbeKind::Context => unreachable!("context ran above"),
            ProbeKind::Recall => probe_recall(req, accepted_context, &chat).await,
            ProbeKind::MaxOutput => probe_max_output(req, &chat).await,
            ProbeKind::Vision => probe_vision(req, &chat).await,
            ProbeKind::Tools => probe_tools(req, &chat).await,
            ProbeKind::Reasoning => probe_reasoning(req, &chat).await,
            ProbeKind::Structured => probe_structured(req, &chat).await,
        };
        on_result(&result);
        results.push(result);
    }

    results
}

pub fn detected(results: &[ProbeResult]) -> Detected {
    let mut detected = Detected::default();
    for result in results {
        match result.kind {
            ProbeKind::Context => {
                if matches!(result.status, ProbeStatus::Pass | ProbeStatus::Error) {
                    detected.context = result
                        .data
                        .get("accepted_tokens")
                        .and_then(Value::as_u64)
                        .map(|tokens| tokens as u32);
                }
            }
            ProbeKind::MaxOutput => {
                if result.status != ProbeStatus::Error
                    && result.data.get("hit_limit").and_then(Value::as_bool) == Some(true)
                {
                    detected.max_output = result
                        .data
                        .get("completion_tokens")
                        .and_then(Value::as_u64)
                        .map(|tokens| tokens as u32)
                        .filter(|tokens| *tokens > 0);
                }
            }
            ProbeKind::Vision => detected.vision = flag(&result.data, "supported"),
            ProbeKind::Tools => detected.tools = flag(&result.data, "supported"),
            ProbeKind::Reasoning => detected.reasoning = flag(&result.data, "supported"),
            ProbeKind::Structured => detected.structured = flag(&result.data, "supported"),
            ProbeKind::Recall => {}
        }
    }
    detected
}

fn flag(data: &Value, field: &str) -> Option<bool> {
    data.get(field).and_then(Value::as_bool)
}

async fn probe_context<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let ceiling = req
        .ceiling
        .or(req.known_context)
        .unwrap_or(DEFAULT_CEILING)
        .clamp(1, HARD_MAX_TOKENS);

    let mut steps: Vec<u32> = CONTEXT_LADDER
        .iter()
        .copied()
        .filter(|step| *step <= ceiling)
        .collect();
    if steps.last().copied().unwrap_or(0) < ceiling {
        steps.push(ceiling);
    }

    let mut calls = 0u32;
    let mut accepted: Option<u32> = None;
    let mut rejected: Option<u32> = None;
    let mut error: Option<String> = None;
    let mut last_pass: Option<u32> = None;
    let mut first_fail: Option<u32> = None;

    let mut failed_otherwise = false;

    for step in steps {
        calls += 1;
        match context_attempt(req, step, chat).await {
            Ok(prompt_tokens) => {
                accepted = Some(prompt_tokens);
                last_pass = Some(prompt_tokens);
            }
            Err(message) => {
                error = Some(message.clone());
                if looks_context_length(&message) {
                    rejected = Some(step);
                    first_fail = Some(step);
                } else {
                    failed_otherwise = true;
                }
                break;
            }
        }
    }

    if let (Some(mut low), Some(mut high)) = (last_pass, first_fail) {
        let mut extra = 0u32;
        while extra < CONTEXT_BINARY_SEARCH_CALLS && high.saturating_sub(low) > BINARY_SEARCH_FLOOR
        {
            let mid = low + (high - low) / 2;
            extra += 1;
            calls += 1;
            match context_attempt(req, mid, chat).await {
                Ok(prompt_tokens) => {
                    low = prompt_tokens.max(mid);
                    accepted = accepted.max(Some(prompt_tokens));
                }
                Err(message) => {
                    high = mid;
                    rejected = rejected.min(Some(mid));
                    error = Some(message);
                }
            }
        }
    }

    let status = if failed_otherwise {
        ProbeStatus::Error
    } else if accepted.is_some() {
        ProbeStatus::Pass
    } else {
        ProbeStatus::Fail
    };
    let detail = match (status, accepted, rejected, failed_otherwise) {
        (_, Some(ok), Some(bad), _) => format!("accepted {ok} tokens, rejected {bad}"),
        (_, Some(ok), None, true) => {
            format!("accepted {ok} tokens before an unrelated failure")
        }
        (_, Some(ok), None, false) => format!("accepted {ok} tokens (ceiling reached)"),
        (_, None, Some(bad), _) => format!("rejected even {bad} tokens"),
        (_, None, None, true) => "the first attempt failed for an unrelated reason".to_string(),
        (_, None, None, false) => "no context sizes were tried".to_string(),
    };
    ProbeResult {
        kind: ProbeKind::Context,
        status,
        latency_ms: elapsed_ms(started),
        detail,
        data: json!({
            "accepted_tokens": accepted,
            "rejected_tokens": rejected,
            "error": error,
            "calls": calls,
        }),
    }
}

async fn context_attempt<F, Fut>(req: &ProbeRequest, tokens: u32, chat: &F) -> Result<u32, String>
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let prompt = format!(
        "{}\n\nReply with the single word OK.",
        filler(tokens.saturating_sub(CONTEXT_ANSWER_TOKENS))
    );
    let value = chat(json!({
        "model": req.model,
        "max_tokens": CONTEXT_ANSWER_TOKENS,
        "messages": [{ "role": "user", "content": prompt }],
    }))
    .await?;
    Ok(usage_u32(&value, "prompt_tokens").unwrap_or(tokens))
}

async fn probe_recall<F, Fut>(
    req: &ProbeRequest,
    accepted_context: Option<u32>,
    chat: &F,
) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let ceiling = req
        .ceiling
        .or(req.known_context)
        .unwrap_or(DEFAULT_CEILING)
        .clamp(1, HARD_MAX_TOKENS);
    let target = match accepted_context {
        Some(accepted) => ((accepted as f64) * 0.8) as u32,
        None => RECALL_FALLBACK_TOKENS,
    };
    let tokens = target.max(2_048).min(ceiling);

    let needle = needle_for(&req.model);
    let mut depths = Vec::with_capacity(3);
    let mut error: Option<String> = None;

    for depth in [0u32, 50, 100] {
        let text = haystack(tokens, &needle, depth);
        let body = json!({
            "model": req.model,
            "max_tokens": 32,
            "messages": [{
                "role": "user",
                "content": format!(
                    "{text}\n\nThe text above contains a probe code of the form PROBE-XXXX-XXXX. \
                     Reply with only that code."
                ),
            }],
        });
        match chat(body).await {
            Ok(value) => {
                let answer = response_text(&value).unwrap_or_default();
                depths.push(json!({ "depth": depth, "found": answer.contains(&needle) }));
            }
            Err(message) => {
                depths.push(json!({ "depth": depth, "found": false }));
                error = Some(message);
            }
        }
    }

    let found = depths
        .iter()
        .filter(|depth| depth.get("found").and_then(Value::as_bool) == Some(true))
        .count();
    let status = if error.is_some() {
        ProbeStatus::Error
    } else if found == 3 {
        ProbeStatus::Pass
    } else {
        ProbeStatus::Fail
    };
    let detail = match &error {
        Some(message) => format!("recall probe errored: {message}"),
        None => format!("needle found at {found}/3 depths"),
    };
    ProbeResult {
        kind: ProbeKind::Recall,
        status,
        latency_ms: elapsed_ms(started),
        detail,
        data: json!({ "depths": depths, "tokens": tokens, "error": error }),
    }
}

async fn probe_max_output<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let budget = req
        .known_max_output
        .unwrap_or(DEFAULT_MAX_OUTPUT)
        .clamp(1, HARD_MAX_TOKENS);
    let body = json!({
        "model": req.model,
        "max_tokens": budget,
        "messages": [{
            "role": "user",
            "content": "Count from 1 upward, one number per line, never stop.",
        }],
    });
    match chat(body).await {
        Ok(value) => {
            let completion = usage_u32(&value, "completion_tokens");
            let finish_reason = value
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                .map(str::to_string);
            let hit_limit = finish_reason.as_deref() == Some("length");
            ProbeResult {
                kind: ProbeKind::MaxOutput,
                status: ProbeStatus::Pass,
                latency_ms: elapsed_ms(started),
                detail: match completion {
                    Some(tokens) if hit_limit => {
                        format!("produced {tokens} tokens (limit reached)")
                    }
                    Some(tokens) => {
                        format!("model stopped at {tokens} tokens (limit not reached)")
                    }
                    None => "the response reported no completion_tokens".to_string(),
                },
                data: json!({
                    "completion_tokens": completion,
                    "finish_reason": finish_reason,
                    "hit_limit": hit_limit,
                }),
            }
        }
        Err(message) => ProbeResult {
            kind: ProbeKind::MaxOutput,
            status: ProbeStatus::Error,
            latency_ms: elapsed_ms(started),
            detail: format!("output probe errored: {message}"),
            data: json!({
                "completion_tokens": null,
                "finish_reason": null,
                "hit_limit": null,
                "error": message,
            }),
        },
    }
}

async fn probe_vision<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let body = json!({
        "model": req.model,
        "max_tokens": 16,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "What single color fills this image? One word." },
                {
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:image/png;base64,{RED_PNG_BASE64}")
                    }
                }
            ],
        }],
    });
    match chat(body).await {
        Ok(value) => {
            let answer = response_text(&value).unwrap_or_default();
            let passed = answer.to_ascii_lowercase().contains("red");
            ProbeResult {
                kind: ProbeKind::Vision,
                status: if passed {
                    ProbeStatus::Pass
                } else {
                    ProbeStatus::Fail
                },
                latency_ms: elapsed_ms(started),
                detail: if passed {
                    "answered red".to_string()
                } else {
                    format!("answered `{answer}`")
                },
                data: json!({ "supported": true, "passed": passed, "answer": answer }),
            }
        }
        Err(message) => {
            let unsupported = looks_unsupported(&message);
            ProbeResult {
                kind: ProbeKind::Vision,
                status: if unsupported {
                    ProbeStatus::Fail
                } else {
                    ProbeStatus::Error
                },
                latency_ms: elapsed_ms(started),
                detail: if unsupported {
                    format!("images rejected: {message}")
                } else {
                    format!("vision probe errored: {message}")
                },
                data: json!({

                    "supported": if unsupported { Value::Bool(false) } else { Value::Null },
                    "passed": false,
                    "answer": null,
                    "error": message,
                }),
            }
        }
    }
}

fn weather_tools() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Get the current weather for a city.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "city": { "type": "string", "description": "City name" },
                        "unit": { "type": "string", "enum": ["celsius", "fahrenheit"] }
                    },
                    "required": ["city"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_time",
                "description": "Get the current time for a city.",
                "parameters": {
                    "type": "object",
                    "properties": { "city": { "type": "string" } },
                    "required": ["city"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lookup_fact",
                "description": "Look up an encyclopedia fact.",
                "parameters": {
                    "type": "object",
                    "properties": { "topic": { "type": "string" } },
                    "required": ["topic"]
                }
            }
        }
    ])
}

async fn probe_tools<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let tools = weather_tools();
    let mut single = false;
    let mut no_call = false;
    let mut parallel = false;
    let mut errors: Vec<String> = Vec::new();
    let mut emitted = false;

    let ask = |prompt: &str| {
        json!({
            "model": req.model,
            "max_tokens": 256,
            "tools": tools,
            "messages": [{ "role": "user", "content": prompt }],
        })
    };

    match chat(ask("What is the weather in Tokyo?")).await {
        Ok(value) => {
            let calls = tool_calls(&value);
            emitted |= !calls.is_empty();
            single = calls
                .first()
                .map(|call| call.valid)
                .filter(|valid| *valid)
                .map(|_| calls.len() == 1)
                .unwrap_or(false);
        }
        Err(message) => errors.push(message),
    }

    match chat(ask(
        "What is 2+2? You do not need a tool for this; answer directly.",
    ))
    .await
    {
        Ok(value) => {
            no_call = tool_calls(&value).is_empty();
        }
        Err(message) => errors.push(message),
    }

    match chat(ask(
        "What is the weather in Tokyo and Paris? Use one tool call per city.",
    ))
    .await
    {
        Ok(value) => {
            let calls = tool_calls(&value);
            emitted |= !calls.is_empty();
            parallel = calls.len() >= 2;
        }
        Err(message) => errors.push(message),
    }

    let supported = if emitted {
        Some(true)
    } else if errors.is_empty() || errors.iter().all(|message| looks_unsupported(message)) {
        Some(false)
    } else {
        None
    };
    let status = if single && no_call && parallel {
        ProbeStatus::Pass
    } else if errors.len() == 3 {
        ProbeStatus::Error
    } else {
        ProbeStatus::Fail
    };
    let error = if errors.is_empty() {
        None
    } else {
        Some(errors.join("; "))
    };
    let detail = format!(
        "supported: {}, single: {}, no_call: {}, parallel: {}",
        supported.map_or("unknown", |flag| if flag { "true" } else { "false" }),
        single,
        no_call,
        parallel
    );
    ProbeResult {
        kind: ProbeKind::Tools,
        status,
        latency_ms: elapsed_ms(started),
        detail,
        data: json!({
            "supported": supported,
            "single": single,
            "no_call": no_call,
            "parallel": parallel,
            "error": error,
        }),
    }
}

struct ToolCall {
    valid: bool,
}

fn tool_calls(value: &Value) -> Vec<ToolCall> {
    let Some(calls) = value
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    calls
        .iter()
        .map(|call| {
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let arguments = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
            let valid = name == "get_weather"
                && match arguments {
                    Some(Value::Object(map)) => {
                        let city_ok = map
                            .get("city")
                            .and_then(Value::as_str)
                            .is_some_and(|city| !city.trim().is_empty());

                        let unit_ok = match map.get("unit") {
                            None => true,
                            Some(unit) => matches!(unit.as_str(), Some("celsius" | "fahrenheit")),
                        };
                        city_ok && unit_ok
                    }
                    _ => false,
                };
            ToolCall { valid }
        })
        .collect()
}

async fn probe_reasoning<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();

    let riddle = "In the town of Velmora, every Krell opens exactly two Doors and every Door \
                  is opened by exactly three Krells. If there are 18 Doors, how many Krells are \
                  there? Answer with the number only.";
    let body = json!({
        "model": req.model,
        "max_tokens": 1_024,
        "reasoning": { "effort": "medium" },
        "messages": [{ "role": "user", "content": riddle }],
    });
    match chat(body).await {
        Ok(value) => {
            let reasoning_tokens = value
                .pointer("/usage/completion_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64)
                .map(|tokens| tokens as u32);
            let has_field = value
                .pointer("/choices/0/message/reasoning")
                .or_else(|| value.pointer("/choices/0/message/reasoning_content"))
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty());
            let supported = reasoning_tokens.is_some_and(|tokens| tokens > 0) || has_field;
            let answer = response_text(&value).unwrap_or_default();

            let passed = answer.contains("54");
            let status = if supported && passed {
                ProbeStatus::Pass
            } else {
                ProbeStatus::Fail
            };
            ProbeResult {
                kind: ProbeKind::Reasoning,
                status,
                latency_ms: elapsed_ms(started),
                detail: format!(
                    "supported: {supported}, reasoning_tokens: {}, answer `{}`",
                    reasoning_tokens.map_or("none".to_string(), |t| t.to_string()),
                    answer.trim()
                ),
                data: json!({
                    "supported": supported,
                    "reasoning_tokens": reasoning_tokens,
                    "passed": passed,
                    "answer": answer,
                }),
            }
        }
        Err(message) => {
            let unsupported = looks_unsupported(&message);
            ProbeResult {
                kind: ProbeKind::Reasoning,
                status: if unsupported {
                    ProbeStatus::Fail
                } else {
                    ProbeStatus::Error
                },
                latency_ms: elapsed_ms(started),
                detail: if unsupported {
                    format!("reasoning rejected: {message}")
                } else {
                    format!("reasoning probe errored: {message}")
                },

                data: json!({
                    "supported": if unsupported { Value::Bool(false) } else { Value::Null },
                    "reasoning_tokens": null,
                    "passed": false,
                    "answer": null,
                    "error": message,
                }),
            }
        }
    }
}

fn structured_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "tags", "rating"],
        "properties": {
            "title": { "type": "string" },
            "tags": {
                "type": "array",
                "items": { "type": "string" }
            },
            "rating": { "type": ["integer", "null"] },
            "status": { "type": "string", "enum": ["draft", "published"] }
        }
    })
}

async fn probe_structured<F, Fut>(req: &ProbeRequest, chat: &F) -> ProbeResult
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let started = Instant::now();
    let body = json!({
        "model": req.model,
        "max_tokens": 256,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "probe_document",
                "strict": true,
                "schema": structured_schema()
            }
        },
        "messages": [{
            "role": "user",
            "content": "Return a JSON document with a title, tags and rating for a fictional article.",
        }],
    });
    match chat(body).await {
        Ok(value) => {
            let text = response_text(&value).unwrap_or_default();
            match parse_structured(&text) {
                Ok(()) => ProbeResult {
                    kind: ProbeKind::Structured,
                    status: ProbeStatus::Pass,
                    latency_ms: elapsed_ms(started),
                    detail: "returned a valid document".to_string(),
                    data: json!({ "supported": true, "passed": true, "error": null }),
                },
                Err(message) => ProbeResult {
                    kind: ProbeKind::Structured,
                    status: ProbeStatus::Fail,
                    latency_ms: elapsed_ms(started),
                    detail: format!("answered but invalid: {message}"),
                    data: json!({ "supported": true, "passed": false, "error": message }),
                },
            }
        }
        Err(message) => {
            let unsupported = looks_unsupported(&message);
            ProbeResult {
                kind: ProbeKind::Structured,
                status: if unsupported {
                    ProbeStatus::Fail
                } else {
                    ProbeStatus::Error
                },
                latency_ms: elapsed_ms(started),
                detail: if unsupported {
                    format!("structured output rejected: {message}")
                } else {
                    format!("structured probe errored: {message}")
                },
                data: json!({
                    "supported": if unsupported { Value::Bool(false) } else { Value::Null },
                    "passed": false,
                    "error": message,
                }),
            }
        }
    }
}

fn parse_structured(text: &str) -> Result<(), String> {
    let text = text.trim();
    let start = text
        .find('{')
        .ok_or_else(|| "no JSON object in the answer".to_string())?;
    let end = text
        .rfind('}')
        .ok_or_else(|| "no JSON object in the answer".to_string())?;
    if end < start {
        return Err("no JSON object in the answer".into());
    }
    let value: Value =
        serde_json::from_str(&text[start..=end]).map_err(|e| format!("invalid JSON: {e}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "the answer is not an object".to_string())?;
    if !object.get("title").is_some_and(Value::is_string) {
        return Err("missing string `title`".into());
    }
    let tags = object
        .get("tags")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing array `tags`".to_string())?;
    if !tags.iter().all(Value::is_string) {
        return Err("`tags` must hold strings".into());
    }
    let rating = object
        .get("rating")
        .ok_or_else(|| "missing `rating`".to_string())?;
    if !(rating.is_null() || rating.as_i64().is_some()) {
        return Err("`rating` must be an integer or null".into());
    }
    if let Some(status) = object.get("status") {
        if !matches!(status.as_str(), Some("draft" | "published")) {
            return Err("`status` must be draft or published".into());
        }
    }
    Ok(())
}

fn filler(tokens: u32) -> String {
    let chars = tokens.saturating_mul(CHARS_PER_TOKEN) as usize;
    let mut text = String::with_capacity(chars + FILLER.len());
    while text.len() < chars {
        text.push_str(FILLER);
    }
    text.truncate(chars);
    text
}

fn needle_for(model: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in model.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(
        "PROBE-{:04X}-{:04X}",
        (hash >> 32) as u16,
        (hash & 0xffff) as u16
    )
}

fn haystack(tokens: u32, needle: &str, depth: u32) -> String {
    let total = tokens.saturating_mul(CHARS_PER_TOKEN) as usize;
    let body = total.saturating_sub(needle.len());
    let before = body * (depth.min(100) as usize) / 100;
    let after = body - before;
    let mut text = filler_chars(before);
    text.push_str(needle);
    text.push_str(&filler_chars(after));
    format!("Document:\n{text}")
}

fn filler_chars(chars: usize) -> String {
    let mut text = String::with_capacity(chars + FILLER.len());
    while text.len() < chars {
        text.push_str(FILLER);
    }
    text.truncate(chars);
    text
}

fn usage_u32(value: &Value, field: &str) -> Option<u32> {
    value
        .pointer(&format!("/usage/{field}"))
        .and_then(Value::as_u64)
        .map(|tokens| tokens.min(u64::from(u32::MAX)) as u32)
}

fn response_text(value: &Value) -> Option<String> {
    let choice = value.get("choices")?.get(0)?;
    let content = choice
        .get("message")
        .and_then(|message| message.get("content"));
    match content {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(parts)) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => choice
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn looks_context_length(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("context")
        || lower.contains("too long")
        || (lower.contains("token") && (lower.contains("limit") || lower.contains("maximum")))
        || lower.contains("413")
}

fn looks_unsupported(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "unsupported",
        "not supported",
        "does not support",
        "invalid image",
        "image_url",
        "response_format",
        "json_schema",
        "invalid request",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

pub const LIVENESS_CONCURRENCY: usize = 4;

pub const LIVENESS_MAX_TOKENS: u32 = 8;

pub const LIVENESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

const LIVENESS_PING: &str = "ping";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LivenessReport {
    pub candidates: usize,
    pub sent: usize,
    pub ok: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PingOutcome {
    Ok,
    Failed {
        status: u16,
        retry_after: Option<std::time::Duration>,
    },
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DownEntry {
    since: Instant,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HealthTransition {
    Down {
        connection: uuid::Uuid,
        model: String,
        signal: rrouter_router::health::HealthSignal,
    },
    Up {
        connection: uuid::Uuid,
        model: String,
        down_for: std::time::Duration,
    },
}

impl HealthTransition {
    pub fn connection(&self) -> uuid::Uuid {
        match self {
            Self::Down { connection, .. } | Self::Up { connection, .. } => *connection,
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Self::Down { model, .. } | Self::Up { model, .. } => model,
        }
    }
}

#[derive(Debug, Default)]
pub struct HealthWatch {
    down: std::collections::HashMap<(uuid::Uuid, String), DownEntry>,
}

impl HealthWatch {
    pub fn is_down(&self, connection: uuid::Uuid, model: &str) -> bool {
        self.down.contains_key(&(connection, model.to_string()))
    }

    pub fn observe(
        &mut self,
        now: Instant,
        rows: &[(uuid::Uuid, String, rrouter_router::health::HealthSignal)],
        config: &rrouter_router::health::HealthConfig,
    ) -> Vec<HealthTransition> {
        let mut transitions = Vec::new();
        let mut seen: std::collections::HashSet<(uuid::Uuid, String)> =
            std::collections::HashSet::with_capacity(rows.len());
        for (connection, model, signal) in rows {
            let key = (*connection, model.clone());
            seen.insert(key.clone());
            let unhealthy = signal.is_benched() || config.is_degraded(signal);
            match (unhealthy, self.down.get(&key).copied()) {
                (true, None) => {
                    self.down.insert(key, DownEntry { since: now });
                    transitions.push(HealthTransition::Down {
                        connection: *connection,
                        model: model.clone(),
                        signal: *signal,
                    });
                }
                (false, Some(entry)) => {
                    self.down.remove(&key);
                    transitions.push(HealthTransition::Up {
                        connection: *connection,
                        model: model.clone(),
                        down_for: now.saturating_duration_since(entry.since),
                    });
                }
                _ => {}
            }
        }
        let vanished: Vec<((uuid::Uuid, String), DownEntry)> = self
            .down
            .iter()
            .filter(|(key, _)| !seen.contains(*key))
            .map(|(key, entry)| (key.clone(), *entry))
            .collect();
        for (key, entry) in vanished {
            self.down.remove(&key);
            transitions.push(HealthTransition::Up {
                connection: key.0,
                model: key.1,
                down_for: now.saturating_duration_since(entry.since),
            });
        }
        transitions
    }
}

#[derive(Debug, Default)]
pub struct LivenessWatch {
    health: HealthWatch,
}

impl LivenessWatch {
    pub fn health(&self) -> &HealthWatch {
        &self.health
    }
}

pub async fn liveness_round(
    state: &std::sync::Arc<crate::state::AppState>,
    watch: &mut LivenessWatch,
    now: Instant,
) -> LivenessReport {
    let breaker = state.dispatcher.breaker();
    let config = breaker.config();
    let rows = breaker.health().snapshot_at(now);
    let transitions = watch.health.observe(now, &rows, &config);
    emit_health_transitions(state, &transitions).await;

    let candidates: Vec<(uuid::Uuid, String)> = rows
        .iter()
        .filter(|(_, _, signal)| signal.is_benched() || config.is_degraded(signal))
        .map(|(connection, model, _)| (*connection, model.clone()))
        .collect();
    let mut report = LivenessReport {
        candidates: candidates.len(),
        ..LivenessReport::default()
    };
    if candidates.is_empty() {
        return report;
    }
    use futures_util::StreamExt as _;
    let outcomes = futures_util::stream::iter(candidates)
        .map(|(connection, model)| async move {
            probe_candidate(state, breaker, connection, model, now).await
        })
        .buffer_unordered(LIVENESS_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;
    for outcome in outcomes {
        match outcome {
            PingOutcome::Ok => {
                report.sent += 1;
                report.ok += 1;
            }
            PingOutcome::Failed { .. } => {
                report.sent += 1;
                report.failed += 1;
            }
            PingOutcome::Unsupported => report.skipped += 1,
        }
    }
    report
}

async fn probe_candidate(
    state: &std::sync::Arc<crate::state::AppState>,
    breaker: &rrouter_router::Breaker,
    connection: uuid::Uuid,
    model: String,
    now: Instant,
) -> PingOutcome {
    let ticket = match breaker.claim_candidate_at(connection, &model, now) {
        Ok(ticket) => ticket,
        Err(_) => return PingOutcome::Unsupported,
    };
    let conn = match state.store.get_connection(connection).await {
        Ok(Some(conn)) if conn.is_active => conn,
        _ => {
            breaker.release_probe(connection, ticket);
            return PingOutcome::Unsupported;
        }
    };
    let Some(spec) = state.provider_spec(&conn.provider) else {
        breaker.release_probe(connection, ticket);
        return PingOutcome::Unsupported;
    };
    let outcome = send_ping(state, spec, &conn, &model).await;
    let finished = Instant::now();
    match outcome {
        PingOutcome::Ok => {
            breaker.record_probe_ok_at(connection, &model, ticket, finished);
            PingOutcome::Ok
        }
        PingOutcome::Failed {
            status,
            retry_after,
        } => {
            breaker.record_probe_fail_at(connection, &model, status, retry_after, ticket, finished);
            PingOutcome::Failed {
                status,
                retry_after,
            }
        }
        PingOutcome::Unsupported => {
            breaker.release_probe(connection, ticket);
            PingOutcome::Unsupported
        }
    }
}

async fn send_ping(
    state: &std::sync::Arc<crate::state::AppState>,
    spec: &'static rrouter_auth::ProviderSpec,
    conn: &rrouter_store::Connection,
    model: &str,
) -> PingOutcome {
    use rrouter_core::{ChatRequest, Dialect, Message, Role};

    if spec.default_dialect == Dialect::QoderAgent {
        return PingOutcome::Unsupported;
    }
    let creds = match state
        .refresher
        .fresh_via(state.store.as_ref(), spec, conn.id, |creds| {
            state.http_for(creds)
        })
        .await
    {
        Ok(creds) => creds,
        Err(_) => {
            return PingOutcome::Failed {
                status: 401,
                retry_after: None,
            }
        }
    };
    let http = match state.http_for(&creds) {
        Ok(http) => http,
        Err(_) => {
            return PingOutcome::Failed {
                status: 0,
                retry_after: None,
            }
        }
    };
    let mut request = ChatRequest::new(model);
    request
        .messages
        .push(Message::text(Role::User, LIVENESS_PING));
    request.max_tokens = Some(LIVENESS_MAX_TOKENS);
    let project = if spec.default_dialect == Dialect::GoogleCodeAssist {
        match creds
            .extra
            .get("project_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|project| !project.is_empty())
        {
            Some(project) => Some(project.to_string()),
            None => return PingOutcome::Unsupported,
        }
    } else {
        None
    };
    let (url, dialect) = match &project {
        Some(_) => {
            let base = match creds.base_url_override.as_deref() {
                Some(base) => base.trim_end_matches('/').to_string(),
                None => rrouter_translate::google_cca::daily_host(spec.base_url),
            };
            (
                rrouter_translate::google_cca::endpoint(&base, spec.stream_only),
                Dialect::GoogleCodeAssist,
            )
        }
        None => crate::proxy::endpoint_for(
            spec,
            creds.base_url_override.as_deref(),
            spec.default_dialect,
        ),
    };
    let mut body = match &project {
        Some(project) => {
            match rrouter_translate::google_cca::build_request(&request, model, project) {
                Ok(body) => body,
                Err(_) => return PingOutcome::Unsupported,
            }
        }
        None => match rrouter_translate::build_request(dialect, &request, spec.stream_only) {
            Ok(body) => body,
            Err(_) => return PingOutcome::Unsupported,
        },
    };
    crate::claude_code::inject_identity(spec, &mut body);

    let mut headers = axum::http::HeaderMap::new();
    match rrouter_auth::build_headers(spec, &creds) {
        Ok(pairs) => {
            for (name, value) in pairs {
                if let (Ok(name), Ok(value)) = (
                    axum::http::header::HeaderName::from_bytes(name.as_bytes()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    headers.append(name, value);
                }
            }
        }
        Err(_) => {
            return PingOutcome::Failed {
                status: 401,
                retry_after: None,
            }
        }
    }
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    if project.is_some() {
        headers.insert(
            axum::http::header::USER_AGENT,
            axum::http::HeaderValue::from_static(rrouter_translate::google_cca::user_agent()),
        );
        headers.insert(
            "x-goog-api-client",
            axum::http::HeaderValue::from_static(rrouter_translate::google_cca::CLIENT_HEADER),
        );
    }
    if matches!(spec.id, "opencode" | "opencode-go") {
        let session = crate::proxy::opencode_session(None, conn.id.as_u128() as u64);
        if let Ok(value) = axum::http::HeaderValue::from_str(&session) {
            headers.insert("x-opencode-session", value);
        }
    }
    let timeout = state.request_timeout().min(LIVENESS_TIMEOUT);
    let response = match http
        .post(url)
        .headers(headers)
        .json(&body)
        .timeout(timeout)
        .send()
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return PingOutcome::Failed {
                status: 0,
                retry_after: None,
            }
        }
    };
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let retry_after = crate::free_mode::retry_after_header_secs(response.headers())
            .map(std::time::Duration::from_secs);
        return PingOutcome::Failed {
            status,
            retry_after,
        };
    }
    if spec.stream_only {
        use futures_util::StreamExt as _;
        let mut stream = response.bytes_stream();
        return match stream.next().await {
            Some(Ok(chunk)) if !chunk.is_empty() => PingOutcome::Ok,
            _ => PingOutcome::Failed {
                status,
                retry_after: None,
            },
        };
    }
    PingOutcome::Ok
}

async fn emit_health_transitions(
    state: &std::sync::Arc<crate::state::AppState>,
    transitions: &[HealthTransition],
) {
    for transition in transitions {
        let Ok(Some(conn)) = state.store.get_connection(transition.connection()).await else {
            continue;
        };
        let at = crate::now_unix();
        let (kind, data) = match transition {
            HealthTransition::Down { model, signal, .. } => {
                let reason = if signal.is_benched() {
                    "benched"
                } else {
                    "degraded"
                };
                (
                    crate::events::EventType::ProviderDown,
                    serde_json::json!({
                        "provider": conn.provider,
                        "connection_id": conn.id.to_string(),
                        "model": model,
                        "reason": reason,
                        "error_rate": (signal.error_rate * 10_000.0).round() / 10_000.0,
                        "samples": signal.samples,
                        "failures": signal.failures,
                        "benched_secs": signal.benched_for.map(|wait| wait.as_secs()),
                        "at": at,
                    }),
                )
            }
            HealthTransition::Up {
                model, down_for, ..
            } => (
                crate::events::EventType::ProviderUp,
                serde_json::json!({
                    "provider": conn.provider,
                    "connection_id": conn.id.to_string(),
                    "model": model,
                    "down_for_secs": down_for.as_secs(),
                    "at": at,
                }),
            ),
        };
        if let Err(e) = crate::webhooks::enqueue_event(&state.store, kind, data).await {
            tracing::warn!(error = %e, "could not enqueue a health transition event");
        }
    }
}

pub const LIVENESS_PAUSE_POLL: std::time::Duration = std::time::Duration::from_millis(250);

static LIVENESS_WAKE: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

pub fn nudge_liveness_probe() {
    LIVENESS_WAKE.notify_one();
}

pub fn spawn_liveness_probe(
    state: &std::sync::Arc<crate::state::AppState>,
    interval: impl Fn(&crate::state::AppState) -> std::time::Duration + Send + Sync + 'static,
) -> Option<tokio::task::JoinHandle<()>> {
    if tokio::runtime::Handle::try_current().is_err() {
        return None;
    }
    let state = std::sync::Arc::clone(state);
    Some(tokio::spawn(async move {
        let mut watch = LivenessWatch::default();
        loop {
            let period = interval(&state);
            if period.is_zero() {
                tokio::select! {
                    _ = tokio::time::sleep(LIVENESS_PAUSE_POLL) => {}
                    _ = LIVENESS_WAKE.notified() => {}
                }
                continue;
            }
            let started = Instant::now();
            let report = liveness_round(&state, &mut watch, Instant::now()).await;
            if report.sent > 0 {
                tracing::debug!(
                    candidates = report.candidates,
                    ok = report.ok,
                    failed = report.failed,
                    skipped = report.skipped,
                    "paid-path liveness probe"
                );
            }
            let wait = period.saturating_sub(started.elapsed());
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = LIVENESS_WAKE.notified() => {}
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    struct Fake {
        answers: RefCell<VecDeque<Result<Value, String>>>,
        bodies: RefCell<Vec<Value>>,
    }

    impl Fake {
        fn new(answers: Vec<Result<Value, String>>) -> Self {
            Self {
                answers: RefCell::new(answers.into()),
                bodies: RefCell::new(Vec::new()),
            }
        }

        async fn chat(&self, body: Value) -> Result<Value, String> {
            self.bodies.borrow_mut().push(body);
            self.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err("no scripted answer".into()))
        }
    }

    fn request(kinds: Vec<ProbeKind>) -> ProbeRequest {
        ProbeRequest {
            model: "test/model".into(),
            kinds,
            ceiling: Some(32_768),
            known_context: None,
            known_max_output: None,
        }
    }

    fn answer(content: &str) -> Result<Value, String> {
        Ok(json!({
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 5 },
        }))
    }

    fn completion_answer(content: &str, tokens: u64, finish: &str) -> Result<Value, String> {
        Ok(json!({
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": finish,
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": tokens },
        }))
    }

    #[tokio::test]
    async fn context_steps_up_then_bisects_the_gap() {
        let fake = Fake::new(vec![
            Ok(json!({ "usage": { "prompt_tokens": 8192 } })),
            Ok(json!({ "usage": { "prompt_tokens": 16384 } })),
            Err("context too large".into()),
            Ok(json!({ "usage": { "prompt_tokens": 24576 } })),
            Ok(json!({ "usage": { "prompt_tokens": 28672 } })),
            Ok(json!({ "usage": { "prompt_tokens": 30720 } })),
            Ok(json!({ "usage": { "prompt_tokens": 29696 } })),
        ]);
        let result =
            probe_context(&request(vec![ProbeKind::Context]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["accepted_tokens"], 30720);
        assert_eq!(result.data["rejected_tokens"], 32768);
        assert_eq!(result.data["calls"], 7);
        assert_eq!(fake.bodies.borrow().len(), 7);

        let prompt = fake.bodies.borrow()[0]["messages"][0]["content"]
            .as_str()
            .expect("prompt")
            .len();
        assert!(prompt >= 32_000, "prompt was {prompt} chars");
    }

    #[tokio::test]
    async fn context_error_at_the_first_rung_is_an_error_without_a_boundary() {
        let fake = Fake::new(vec![Err("invalid model".into())]);
        let result =
            probe_context(&request(vec![ProbeKind::Context]), &|body| fake.chat(body)).await;

        assert_eq!(result.status, ProbeStatus::Error);
        assert_eq!(result.data["accepted_tokens"], Value::Null);
        assert_eq!(result.data["rejected_tokens"], Value::Null);
        assert_eq!(result.data["calls"], 1);
        assert_eq!(result.data["error"], "invalid model");
    }

    #[tokio::test]
    async fn recall_runs_only_after_context_and_reports_each_depth() {
        let needle = needle_for("test/model");
        let reply = format!("The code is {needle}.");

        let mut answers = vec![
            Ok(json!({ "usage": { "prompt_tokens": 8192 } })),
            Ok(json!({ "usage": { "prompt_tokens": 16384 } })),
            Err("maximum context length is 20000 tokens".into()),
        ];
        for _ in 0..4 {
            answers.push(Ok(json!({ "usage": { "prompt_tokens": 20000 } })));
        }
        for _ in 0..3 {
            answers.push(answer(&reply));
        }
        let fake = Fake::new(answers);
        let results = run_probe(
            &request(vec![ProbeKind::Context, ProbeKind::Recall]),
            |body| fake.chat(body),
            |_| {},
        )
        .await;
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].kind, ProbeKind::Context);
        let recall = &results[1];
        assert_eq!(recall.kind, ProbeKind::Recall);
        assert_eq!(recall.status, ProbeStatus::Pass);

        assert_eq!(recall.data["tokens"], 16000);
        assert_eq!(recall.data["depths"].as_array().map(Vec::len), Some(3));
        for depth in recall.data["depths"].as_array().expect("depths") {
            assert_eq!(depth["found"], true);
        }
    }

    #[tokio::test]
    async fn max_output_reads_completion_tokens_and_finish_reason() {
        let fake = Fake::new(vec![completion_answer("1\n2\n3", 32768, "length")]);
        let result = probe_max_output(&request(vec![ProbeKind::MaxOutput]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["completion_tokens"], 32768);
        assert_eq!(result.data["finish_reason"], "length");
        assert_eq!(result.data["hit_limit"], true);

        let mut req = request(vec![ProbeKind::MaxOutput]);
        req.known_max_output = Some(8192);
        let fake = Fake::new(vec![completion_answer("1", 10, "stop")]);
        let _ = probe_max_output(&req, &|body| fake.chat(body)).await;
        assert_eq!(fake.bodies.borrow()[0]["max_tokens"], 8192);
    }

    #[tokio::test]
    async fn max_output_natural_stop_establishes_no_limit() {
        let fake = Fake::new(vec![completion_answer("1\n2\n3", 300, "stop")]);
        let results = run_probe(
            &request(vec![ProbeKind::MaxOutput]),
            |body| fake.chat(body),
            |_| {},
        )
        .await;
        assert_eq!(results[0].status, ProbeStatus::Pass);
        assert_eq!(results[0].data["hit_limit"], false);
        assert!(results[0].detail.contains("limit not reached"));
        assert_eq!(detected(&results).max_output, None);
    }

    #[tokio::test]
    async fn tools_and_reasoning_leave_support_unestablished_on_transport_errors() {
        let fake = Fake::new(vec![
            Err("upstream 503".into()),
            Err("upstream 503".into()),
            Err("upstream 503".into()),
        ]);
        let tools = probe_tools(&request(vec![ProbeKind::Tools]), &|body| fake.chat(body)).await;
        assert_eq!(tools.status, ProbeStatus::Error);
        assert_eq!(tools.data["supported"], Value::Null);

        let fake = Fake::new(vec![Err("upstream 503".into())]);
        let reasoning = probe_reasoning(&request(vec![ProbeKind::Reasoning]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(reasoning.status, ProbeStatus::Error);
        assert_eq!(reasoning.data["supported"], Value::Null);
        let folded = detected(&[tools, reasoning]);
        assert_eq!(folded.tools, None);
        assert_eq!(folded.reasoning, None);

        let fake = Fake::new(vec![Err("reasoning is not supported by this model".into())]);
        let reasoning = probe_reasoning(&request(vec![ProbeKind::Reasoning]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(reasoning.status, ProbeStatus::Fail);
        assert_eq!(reasoning.data["supported"], false);
        assert_eq!(detected(&[reasoning]).reasoning, Some(false));
    }

    #[tokio::test]
    async fn context_stops_on_an_unrelated_failure_instead_of_bisecting() {
        let fake = Fake::new(vec![
            Ok(json!({ "usage": { "prompt_tokens": 8192 } })),
            Err("upstream 503".into()),
        ]);
        let result =
            probe_context(&request(vec![ProbeKind::Context]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Error);
        assert_eq!(result.data["accepted_tokens"], 8192, "lower bound kept");
        assert_eq!(
            result.data["rejected_tokens"],
            Value::Null,
            "no fabricated bound"
        );
        assert_eq!(result.data["calls"], 2, "no bisection on a dead upstream");
        assert_eq!(fake.bodies.borrow().len(), 2);
        assert_eq!(detected(&[result]).context, Some(8192));
    }

    #[test]
    fn only_context_length_errors_count_as_size_rejections() {
        for message in [
            "maximum context length is 128000 tokens",
            "This model's maximum context length is 8192 tokens",
            "input is too long",
            "Request entity too large (413)",
        ] {
            assert!(looks_context_length(message), "{message}");
        }
        for message in [
            "upstream 503",
            "invalid api key",
            "rate limit exceeded",
            "invalid model",
        ] {
            assert!(!looks_context_length(message), "{message}");
        }
    }

    #[tokio::test]
    async fn vision_passes_on_red_and_reports_unsupported_rejections() {
        let fake = Fake::new(vec![answer("red")]);
        let result = probe_vision(&request(vec![ProbeKind::Vision]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["supported"], true);
        assert_eq!(result.data["passed"], true);

        let url = fake.bodies.borrow()[0]["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .expect("url")
            .to_string();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");

        let fake = Fake::new(vec![Err(
            "invalid image: this model does not support images".into(),
        )]);
        let result = probe_vision(&request(vec![ProbeKind::Vision]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Fail);
        assert_eq!(result.data["supported"], false);
        assert_eq!(result.data["passed"], false);
    }

    #[tokio::test]
    async fn tools_requires_all_three_behaviours() {
        let call = |name: &str, arguments: &str| json!([{ "function": { "name": name, "arguments": arguments } }]);
        let with_calls = |calls: Value| {
            Ok(json!({
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": null, "tool_calls": calls },
                    "finish_reason": "tool_calls",
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5 },
            }))
        };
        let fake = Fake::new(vec![
            with_calls(call("get_weather", r#"{"city":"Tokyo","unit":"celsius"}"#)),
            answer("4"),
            with_calls(json!([
                { "function": { "name": "get_weather", "arguments": r#"{"city":"Tokyo"}"# } },
                { "function": { "name": "get_weather", "arguments": r#"{"city":"Paris"}"# } },
            ])),
        ]);
        let result = probe_tools(&request(vec![ProbeKind::Tools]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["supported"], true);
        assert_eq!(result.data["single"], true);
        assert_eq!(result.data["no_call"], true);
        assert_eq!(result.data["parallel"], true);
    }

    #[tokio::test]
    async fn tools_fails_when_a_call_has_bad_arguments() {
        let fake = Fake::new(vec![
            Ok(json!({
                "choices": [{
                    "message": {
                        "tool_calls": [{
                            "function": { "name": "get_weather", "arguments": "{}" }
                        }]
                    }
                }],
            })),
            answer("4"),
            Ok(json!({ "choices": [{ "message": { "content": "no calls" } }] })),
        ]);
        let result = probe_tools(&request(vec![ProbeKind::Tools]), &|body| fake.chat(body)).await;
        assert_eq!(result.status, ProbeStatus::Fail);
        assert_eq!(result.data["single"], false);
        assert_eq!(result.data["supported"], true);
    }

    #[tokio::test]
    async fn reasoning_detects_reasoning_tokens_and_reports_the_answer() {
        let fake = Fake::new(vec![Ok(json!({
            "choices": [{
                "message": { "role": "assistant", "content": "54" },
                "finish_reason": "stop",
            }],
            "usage": {
                "prompt_tokens": 20,
                "completion_tokens": 30,
                "completion_tokens_details": { "reasoning_tokens": 24 },
            },
        }))]);
        let result = probe_reasoning(&request(vec![ProbeKind::Reasoning]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["supported"], true);
        assert_eq!(result.data["reasoning_tokens"], 24);
        assert_eq!(result.data["passed"], true);
    }

    #[tokio::test]
    async fn structured_accepts_a_valid_document_and_rejects_a_bad_one() {
        let good = r#"{"title":"A","tags":["x","y"],"rating":4,"status":"draft"}"#;
        let fake = Fake::new(vec![answer(good)]);
        let result = probe_structured(&request(vec![ProbeKind::Structured]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(result.status, ProbeStatus::Pass);
        assert_eq!(result.data["passed"], true);
        assert_eq!(
            fake.bodies.borrow()[0]["response_format"]["type"],
            "json_schema"
        );

        let fake = Fake::new(vec![answer(r#"{"title":"A","tags":[1],"rating":4}"#)]);
        let result = probe_structured(&request(vec![ProbeKind::Structured]), &|body| {
            fake.chat(body)
        })
        .await;
        assert_eq!(result.status, ProbeStatus::Fail);
        assert_eq!(result.data["supported"], true);
        assert_eq!(result.data["passed"], false);
    }

    #[tokio::test]
    async fn one_probe_erroring_does_not_stop_the_next() {
        let fake = Fake::new(vec![Err("boom".into()), Err("no vision".into())]);
        let results = run_probe(
            &request(vec![ProbeKind::MaxOutput, ProbeKind::Vision]),
            |body| fake.chat(body),
            |_| {},
        )
        .await;
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].status, ProbeStatus::Error);
        assert_eq!(results[1].kind, ProbeKind::Vision);
        assert_eq!(results[1].status, ProbeStatus::Error);
    }

    #[tokio::test]
    async fn repeated_kinds_run_once() {
        let fake = Fake::new(vec![completion_answer("1", 4, "stop")]);
        let results = run_probe(
            &request(vec![ProbeKind::MaxOutput, ProbeKind::MaxOutput]),
            |body| fake.chat(body),
            |_| {},
        )
        .await;
        assert_eq!(results.len(), 1);
        assert_eq!(fake.bodies.borrow().len(), 1);
    }

    #[tokio::test]
    async fn detected_folds_every_capability() {
        let results = vec![
            ProbeResult {
                kind: ProbeKind::Context,
                status: ProbeStatus::Pass,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "accepted_tokens": 65536 }),
            },
            ProbeResult {
                kind: ProbeKind::MaxOutput,
                status: ProbeStatus::Pass,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "completion_tokens": 4096, "hit_limit": true }),
            },
            ProbeResult {
                kind: ProbeKind::Vision,
                status: ProbeStatus::Pass,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "supported": true }),
            },
            ProbeResult {
                kind: ProbeKind::Tools,
                status: ProbeStatus::Fail,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "supported": false }),
            },
            ProbeResult {
                kind: ProbeKind::Reasoning,
                status: ProbeStatus::Pass,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "supported": true }),
            },
            ProbeResult {
                kind: ProbeKind::Structured,
                status: ProbeStatus::Error,
                latency_ms: 1,
                detail: String::new(),
                data: json!({ "supported": null }),
            },
        ];
        assert_eq!(
            detected(&results),
            Detected {
                context: Some(65_536),
                max_output: Some(4_096),
                vision: Some(true),
                tools: Some(false),
                reasoning: Some(true),
                structured: None,
            }
        );
    }

    #[tokio::test]
    async fn kind_names_round_trip() {
        for kind in [
            ProbeKind::Context,
            ProbeKind::Recall,
            ProbeKind::MaxOutput,
            ProbeKind::Vision,
            ProbeKind::Tools,
            ProbeKind::Reasoning,
            ProbeKind::Structured,
        ] {
            assert_eq!(ProbeKind::parse(kind.as_str()), Some(kind));
            let wire = serde_json::to_string(&kind).expect("serialize");
            assert_eq!(wire, format!("\"{}\"", kind.as_str()));
        }
        assert_eq!(ProbeKind::parse("nope"), None);
    }
}
