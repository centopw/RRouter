use std::collections::BTreeMap;

use rrouter_core::Dialect;
use serde_json::{json, Map, Value};

const CHARS_PER_TOKEN: u64 = 4;
const TOP_TOOLS: usize = 5;
const BUILTIN: &str = "builtin";
const UNKNOWN: &str = "unknown";

#[derive(Debug, Default, Clone)]
struct Size {
    bytes: u64,
    chars: u64,
    count: u64,
}

impl Size {
    fn add(&mut self, value: &Value) {
        self.bytes += wire_bytes(value);
        self.chars += chars_in(value);
        self.count += 1;
    }

    fn blob(&mut self, value: &Value) {
        self.bytes += wire_bytes(value);
        self.count += 1;
    }

    fn merge(&mut self, bytes: u64, chars: u64) {
        self.bytes += bytes;
        self.chars += chars;
        self.count += 1;
    }

    fn to_json(&self) -> Value {
        json!({
            "bytes": self.bytes,
            "tokens": self.chars / CHARS_PER_TOKEN,
            "count": self.count,
        })
    }
}

#[derive(Debug, Clone)]
struct ToolEntry {
    name: String,
    bytes: u64,
    chars: u64,
}

#[derive(Debug, Default)]
struct Group {
    size: Size,
    tools: Vec<ToolEntry>,
}

#[derive(Debug, Default)]
struct Anatomy {
    total: Size,
    system: Size,
    tools: Size,
    messages: Size,
    user: Size,
    assistant: Size,
    tool_role: Size,
    calls: Size,
    results: Size,
    images: Size,
    files: Size,
    tool_groups: BTreeMap<String, Group>,
    result_groups: BTreeMap<String, Size>,
    names: BTreeMap<String, String>,
}

impl Anatomy {
    fn note(&mut self, value: &Value) {
        self.merge_total(chars_in(value));
    }

    fn merge_total(&mut self, chars: u64) {
        self.total.chars += chars;
        self.total.count += 1;
    }

    fn system_item(&mut self, value: &Value) {
        self.system.add(value);
        self.note(value);
    }

    fn message(&mut self, role: &str, value: &Value) {
        self.messages.add(value);
        match role {
            "user" => self.user.add(value),
            "assistant" => self.assistant.add(value),
            "tool" | "function" => self.tool_role.add(value),
            _ => {}
        }
        self.note(value);
    }

    fn tool(&mut self, namespace: Option<&str>, tool: &Value) {
        if tool.get("type").and_then(Value::as_str) == Some("namespace") {
            if let (Some(name), Some(children)) = (
                tool.get("name").and_then(Value::as_str),
                tool.get("tools").and_then(Value::as_array),
            ) {
                for child in children {
                    self.tool(Some(name), child);
                }
                return;
            }
        }
        let name = tool_name(tool);
        let group = namespace
            .map(str::to_string)
            .or_else(|| {
                tool.get("namespace")
                    .and_then(Value::as_str)
                    .filter(|ns| !ns.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| mcp_server(&name).unwrap_or_else(|| BUILTIN.to_string()));
        let bytes = wire_bytes(tool);
        let chars = chars_in(tool);
        self.tools.merge(bytes, chars);
        self.merge_total(chars);
        let entry = self.tool_groups.entry(group).or_default();
        entry.size.merge(bytes, chars);
        entry.tools.push(ToolEntry { name, bytes, chars });
    }

    fn call(&mut self, value: &Value) {
        self.calls.add(value);
    }

    fn learn_call(&mut self, id: Option<&str>, name: Option<&str>) {
        if let (Some(id), Some(name)) = (id, name) {
            self.names.insert(id.to_string(), name.to_string());
        }
    }

    fn result(&mut self, name: Option<&str>, value: &Value) {
        let bytes = wire_bytes(value);
        let chars = chars_in(value);
        self.results.merge(bytes, chars);
        let key = name
            .map(result_group)
            .unwrap_or_else(|| UNKNOWN.to_string());
        self.result_groups
            .entry(key)
            .or_default()
            .merge(bytes, chars);
    }

    fn blobs(&mut self, content: Option<&Value>) {
        let Some(parts) = content.and_then(Value::as_array) else {
            return;
        };
        for part in parts {
            match part.get("type").and_then(Value::as_str) {
                Some("image") | Some("image_url") | Some("input_image") => self.images.blob(part),
                Some("file") | Some("input_file") | Some("document") => self.files.blob(part),
                _ => {}
            }
        }
    }
}

pub fn request_anatomy(dialect: Dialect, body: &Value) -> Value {
    let mut anatomy = Anatomy::default();
    match dialect {
        Dialect::OpenAiChat => chat(body, &mut anatomy),
        Dialect::OpenAiResponses => responses(body, &mut anatomy),
        Dialect::AnthropicMessages => anthropic(body, &mut anatomy),
        _ => {}
    }
    let mut out = Map::new();
    out.insert(
        "dialect".into(),
        Value::String(dialect.as_str().to_string()),
    );
    out.insert(
        "total".into(),
        json!({
            "bytes": wire_bytes(body),
            "tokens": anatomy.total.chars / CHARS_PER_TOKEN,
            "count": anatomy.total.count,
        }),
    );
    out.insert("system".into(), anatomy.system.to_json());
    out.insert("tools".into(), tools_json(&anatomy));
    out.insert("messages".into(), messages_json(&anatomy));
    out.insert("tool_calls".into(), anatomy.calls.to_json());
    out.insert("tool_results".into(), results_json(&anatomy));
    out.insert("images".into(), anatomy.images.to_json());
    out.insert("files".into(), anatomy.files.to_json());
    Value::Object(out)
}

fn chat(body: &Value, anatomy: &mut Anatomy) {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("");
            if role == "system" || role == "developer" {
                anatomy.system_item(message);
                continue;
            }
            anatomy.message(role, message);
            if role == "assistant" {
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        anatomy.call(call);
                        anatomy.learn_call(
                            call.get("id").and_then(Value::as_str),
                            call_tool_name(call).as_deref(),
                        );
                    }
                }
                if let Some(call) = message.get("function_call") {
                    anatomy.call(call);
                }
            }
            if role == "tool" || role == "function" {
                let name = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .and_then(|id| anatomy.names.get(id).cloned())
                    .or_else(|| {
                        message
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    });
                anatomy.result(name.as_deref(), message);
            }
            anatomy.blobs(message.get("content"));
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for tool in tools {
            anatomy.tool(None, tool);
        }
    }
}

fn anthropic(body: &Value, anatomy: &mut Anatomy) {
    if let Some(system) = body.get("system") {
        match system {
            Value::String(_) => anatomy.system_item(system),
            Value::Array(blocks) => {
                for block in blocks {
                    anatomy.system_item(block);
                }
            }
            _ => {}
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for tool in tools {
            anatomy.tool(None, tool);
        }
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("");
            anatomy.message(role, message);
            anatomy.blobs(message.get("content"));
            let Some(blocks) = message.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        anatomy.call(block);
                        anatomy.learn_call(
                            block.get("id").and_then(Value::as_str),
                            block.get("name").and_then(Value::as_str),
                        );
                    }
                    Some("tool_result") => {
                        let name = block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .and_then(|id| anatomy.names.get(id).cloned());
                        anatomy.result(name.as_deref(), block);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn responses(body: &Value, anatomy: &mut Anatomy) {
    if let Some(instructions) = body.get("instructions") {
        if instructions.is_string() {
            anatomy.system_item(instructions);
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for tool in tools {
            anatomy.tool(None, tool);
        }
    }
    match body.get("input") {
        Some(Value::String(_)) => {
            if let Some(input) = body.get("input") {
                anatomy.message("user", input);
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("message");
                match kind {
                    "message" => {
                        let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                        if role == "system" || role == "developer" {
                            anatomy.system_item(item);
                        } else {
                            anatomy.message(role, item);
                        }
                        anatomy.blobs(item.get("content"));
                    }
                    "function_call" | "custom_tool_call" | "mcp_call" => {
                        anatomy.note(item);
                        anatomy.call(item);
                        anatomy.learn_call(
                            call_id(item),
                            item.get("name").and_then(Value::as_str),
                        );
                    }
                    "function_call_output" | "custom_tool_call_output" | "mcp_call_output" => {
                        anatomy.note(item);
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| {
                                call_id(item)
                                    .and_then(|id| anatomy.names.get(id).cloned())
                            });
                        anatomy.result(name.as_deref(), item);
                    }
                    "additional_tools" => match item.get("tools").and_then(Value::as_array) {
                        Some(tools) => {
                            for tool in tools {
                                anatomy.tool(None, tool);
                            }
                        }
                        None => anatomy.note(item),
                    },
                    _ => anatomy.note(item),
                }
            }
        }
        _ => {}
    }
}

fn tools_json(anatomy: &Anatomy) -> Value {
    let mut groups: Vec<(&String, &Group)> = anatomy.tool_groups.iter().collect();
    groups.sort_by(|(a_name, a), (b_name, b)| {
        b.size
            .bytes
            .cmp(&a.size.bytes)
            .then_with(|| a_name.cmp(b_name))
    });
    let groups: Vec<Value> = groups
        .into_iter()
        .map(|(name, group)| {
            let mut top = group.tools.clone();
            top.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
            top.truncate(TOP_TOOLS);
            let top: Vec<Value> = top
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "bytes": tool.bytes,
                        "tokens": tool.chars / CHARS_PER_TOKEN,
                    })
                })
                .collect();
            json!({
                "name": name,
                "bytes": group.size.bytes,
                "tokens": group.size.chars / CHARS_PER_TOKEN,
                "count": group.size.count,
                "top": top,
            })
        })
        .collect();
    with_groups(anatomy.tools.to_json(), groups)
}

fn results_json(anatomy: &Anatomy) -> Value {
    let mut groups: Vec<(&String, &Size)> = anatomy.result_groups.iter().collect();
    groups.sort_by(|(a_name, a), (b_name, b)| {
        b.bytes.cmp(&a.bytes).then_with(|| a_name.cmp(b_name))
    });
    let groups: Vec<Value> = groups
        .into_iter()
        .map(|(name, size)| {
            json!({
                "name": name,
                "bytes": size.bytes,
                "tokens": size.chars / CHARS_PER_TOKEN,
                "count": size.count,
            })
        })
        .collect();
    with_groups(anatomy.results.to_json(), groups)
}

fn messages_json(anatomy: &Anatomy) -> Value {
    let mut out = anatomy.messages.to_json();
    if let Value::Object(map) = &mut out {
        map.insert(
            "by_role".into(),
            json!({
                "user": anatomy.user.to_json(),
                "assistant": anatomy.assistant.to_json(),
                "tool": anatomy.tool_role.to_json(),
            }),
        );
    }
    out
}

fn with_groups(mut section: Value, groups: Vec<Value>) -> Value {
    if let Value::Object(map) = &mut section {
        map.insert("groups".into(), Value::Array(groups));
    }
    section
}

fn call_id(item: &Value) -> Option<&str> {
    item.get("call_id")
        .and_then(Value::as_str)
        .or_else(|| item.get("id").and_then(Value::as_str))
}

fn call_tool_name(call: &Value) -> Option<String> {
    for path in ["/function/name", "/custom/name", "/name"] {
        if let Some(name) = call.pointer(path).and_then(Value::as_str) {
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn tool_name(tool: &Value) -> String {
    call_tool_name(tool).unwrap_or_else(|| {
        tool.get("type")
            .and_then(Value::as_str)
            .unwrap_or(UNKNOWN)
            .to_string()
    })
}

fn mcp_server(name: &str) -> Option<String> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, _) = rest.split_once("__")?;
    if server.is_empty() {
        return None;
    }
    Some(server.to_string())
}

fn result_group(name: &str) -> String {
    if let Some(server) = mcp_server(name) {
        return server;
    }
    if name.is_empty() {
        return UNKNOWN.to_string();
    }
    name.to_string()
}

fn wire_bytes(value: &Value) -> u64 {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len() as u64)
}

fn chars_in(value: &Value) -> u64 {
    match value {
        Value::String(text) => char_count(text),
        Value::Array(items) => items.iter().map(chars_in).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| char_count(key) + chars_in(value))
            .sum(),
        Value::Null => 0,
        other => other.to_string().chars().count() as u64,
    }
}

fn char_count(text: &str) -> u64 {
    text.chars().count() as u64
}

#[cfg(test)]
mod tests {
    use super::request_anatomy;
    use rrouter_core::Dialect;
    use serde_json::{json, Value};

    fn chat_body() -> Value {
        json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "sys prompt"},
                {"role": "developer", "content": "dev prompt"},
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "hi"},
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
                    ]
                },
                {
                    "role": "assistant",
                    "content": "ok",
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": {"name": "mcp__github__search", "arguments": "{}"}
                    }]
                },
                {"role": "tool", "tool_call_id": "c1", "content": "result text"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "mcp__github__search", "description": "d", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "bash", "description": "d", "parameters": {"type": "object"}}},
                {"type": "web_search"}
            ]
        })
    }

    #[test]
    fn chat_sections_cover_roles_tools_and_results() {
        let body = chat_body();
        let anatomy = request_anatomy(Dialect::OpenAiChat, &body);
        assert_eq!(anatomy["dialect"], "openai_chat");
        assert_eq!(anatomy["system"]["count"], 2);
        assert_eq!(anatomy["messages"]["count"], 3);
        assert_eq!(anatomy["messages"]["by_role"]["user"]["count"], 1);
        assert_eq!(anatomy["messages"]["by_role"]["assistant"]["count"], 1);
        assert_eq!(anatomy["messages"]["by_role"]["tool"]["count"], 1);
        assert_eq!(anatomy["tool_calls"]["count"], 1);
        assert_eq!(anatomy["tool_results"]["count"], 1);
        assert_eq!(anatomy["images"]["count"], 1);
        assert_eq!(anatomy["files"]["count"], 0);
        assert_eq!(anatomy["tools"]["count"], 3);

        let groups = anatomy["tools"]["groups"].as_array().expect("groups");
        let github = groups
            .iter()
            .find(|group| group["name"] == "github")
            .expect("github group");
        assert_eq!(github["count"], 1);
        assert_eq!(github["top"][0]["name"], "mcp__github__search");
        let builtin = groups
            .iter()
            .find(|group| group["name"] == "builtin")
            .expect("builtin group");
        assert_eq!(builtin["count"], 2);

        let results = anatomy["tool_results"]["groups"]
            .as_array()
            .expect("result groups");
        let github = results
            .iter()
            .find(|group| group["name"] == "github")
            .expect("github results");
        assert_eq!(github["count"], 1);

        assert_eq!(
            anatomy["total"]["bytes"].as_u64().unwrap(),
            serde_json::to_vec(&body).unwrap().len() as u64
        );
        let rendered = anatomy.to_string();
        assert!(!rendered.contains("sys prompt"), "{rendered}");
        assert!(!rendered.contains("dev prompt"), "{rendered}");
        assert!(!rendered.contains("result text"), "{rendered}");
    }

    fn anthropic_body() -> Value {
        json!({
            "model": "m",
            "system": [
                {"type": "text", "text": "you are"},
                {"type": "text", "text": "be brief"}
            ],
            "tools": [
                {"name": "mcp__linear__create", "description": "d", "input_schema": {}},
                {"name": "bash", "description": "d", "input_schema": {}}
            ],
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "hi"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
                    ]
                },
                {
                    "role": "assistant",
                    "content": [
                        {"type": "tool_use", "id": "t1", "name": "mcp__linear__create", "input": {}}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "t1", "content": "done"},
                        {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "AAAA"}}
                    ]
                }
            ]
        })
    }

    #[test]
    fn anthropic_sections_follow_blocks() {
        let body = anthropic_body();
        let anatomy = request_anatomy(Dialect::AnthropicMessages, &body);
        assert_eq!(anatomy["dialect"], "anthropic_messages");
        assert_eq!(anatomy["system"]["count"], 2);
        assert_eq!(anatomy["messages"]["count"], 3);
        assert_eq!(anatomy["messages"]["by_role"]["user"]["count"], 2);
        assert_eq!(anatomy["messages"]["by_role"]["assistant"]["count"], 1);
        assert_eq!(anatomy["messages"]["by_role"]["tool"]["count"], 0);
        assert_eq!(anatomy["tool_calls"]["count"], 1);
        assert_eq!(anatomy["tool_results"]["count"], 1);
        assert_eq!(anatomy["images"]["count"], 1);
        assert_eq!(anatomy["files"]["count"], 1);

        let groups = anatomy["tools"]["groups"].as_array().expect("groups");
        assert!(groups.iter().any(|g| g["name"] == "linear"));
        let results = anatomy["tool_results"]["groups"]
            .as_array()
            .expect("result groups");
        let linear = results
            .iter()
            .find(|g| g["name"] == "linear")
            .expect("linear results");
        assert_eq!(linear["count"], 1);
        assert_eq!(
            anatomy["total"]["bytes"].as_u64().unwrap(),
            serde_json::to_vec(&body).unwrap().len() as u64
        );
        let rendered = anatomy.to_string();
        assert!(!rendered.contains("you are"), "{rendered}");
        assert!(!rendered.contains("done"), "{rendered}");
    }

    fn responses_body() -> Value {
        let mut tools = Vec::new();
        for index in 0..7 {
            tools.push(json!({
                "type": "function",
                "name": format!("mcp__filesystem__op{index}"),
                "description": "d",
                "parameters": {"type": "object"}
            }));
        }
        tools.push(json!({
            "type": "function",
            "name": "mcp__browser__open",
            "description": "d",
            "parameters": {"type": "object"}
        }));
        tools.push(json!({
            "type": "function",
            "name": "shell",
            "description": "d",
            "parameters": {"type": "object"}
        }));
        let namespace = json!([{
            "type": "namespace",
            "name": "functions",
            "tools": [
                {"type": "custom", "name": "exec", "format": {}},
                {"type": "custom", "name": "apply_patch", "format": {}}
            ]
        }]);
        json!({
            "model": "m",
            "instructions": "system prompt",
            "tools": tools,
            "input": [
                {"type": "additional_tools", "id": "at_1", "role": "developer", "tools": namespace},
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "dev prompt"}]},
                {
                    "type": "message",
                    "role": "user",
                    "content": [
                        {"type": "input_text", "text": "hi"},
                        {"type": "input_image", "image_url": "data:image/png;base64,AAAA"}
                    ]
                },
                {"type": "function_call", "name": "mcp__filesystem__op0", "call_id": "c1", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "file body"},
                {"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": "ls"},
                {"type": "custom_tool_call_output", "call_id": "c2", "output": "out"}
            ]
        })
    }

    #[test]
    fn responses_namespaces_and_mcp_tools_group_by_source() {
        let body = responses_body();
        let anatomy = request_anatomy(Dialect::OpenAiResponses, &body);
        assert_eq!(anatomy["dialect"], "openai_responses");
        assert_eq!(anatomy["system"]["count"], 2);
        assert_eq!(anatomy["messages"]["count"], 1);
        assert_eq!(anatomy["messages"]["by_role"]["user"]["count"], 1);
        assert_eq!(anatomy["tool_calls"]["count"], 2);
        assert_eq!(anatomy["tool_results"]["count"], 2);
        assert_eq!(anatomy["images"]["count"], 1);
        assert_eq!(anatomy["tools"]["count"], 11);

        let groups = anatomy["tools"]["groups"].as_array().expect("groups");
        let filesystem = groups
            .iter()
            .find(|g| g["name"] == "filesystem")
            .expect("filesystem group");
        assert_eq!(filesystem["count"], 7);
        assert_eq!(filesystem["top"].as_array().unwrap().len(), 5);
        let functions = groups
            .iter()
            .find(|g| g["name"] == "functions")
            .expect("namespace group");
        assert_eq!(functions["count"], 2);
        assert!(groups.iter().any(|g| g["name"] == "browser"));
        assert!(groups.iter().any(|g| g["name"] == "builtin"));

        let results = anatomy["tool_results"]["groups"]
            .as_array()
            .expect("result groups");
        assert!(results.iter().any(|g| g["name"] == "filesystem"));
        assert!(results.iter().any(|g| g["name"] == "exec"));
        assert_eq!(
            anatomy["total"]["bytes"].as_u64().unwrap(),
            serde_json::to_vec(&body).unwrap().len() as u64
        );
        let rendered = anatomy.to_string();
        assert!(!rendered.contains("system prompt"), "{rendered}");
        assert!(!rendered.contains("file body"), "{rendered}");
        assert!(!rendered.contains("dev prompt"), "{rendered}");
    }

    #[test]
    fn unsupported_dialect_reports_total_only() {
        let body = json!({"input": ["a", "b"]});
        let anatomy = request_anatomy(Dialect::OpenAiEmbeddings, &body);
        assert_eq!(anatomy["dialect"], "openai_embeddings");
        assert_eq!(
            anatomy["total"]["bytes"].as_u64().unwrap(),
            serde_json::to_vec(&body).unwrap().len() as u64
        );
        assert_eq!(anatomy["tools"]["count"], 0);
        assert_eq!(anatomy["messages"]["count"], 0);
    }
}
