use std::collections::{BTreeMap, BTreeSet};

use rrouter_core::Dialect;
use serde_json::{json, Map, Value};

const CHARS_PER_TOKEN: u64 = 4;
const TOP_TOOLS: usize = 5;
const OVERSIZED_RESULT_BYTES: u64 = 8192;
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
struct CallGroup {
    count: u64,
    tools: BTreeMap<String, u64>,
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
    tool_groups_by_name: BTreeMap<String, String>,
    result_groups: BTreeMap<String, Size>,
    names: BTreeMap<String, String>,
    call_entries: Vec<(Option<String>, Option<String>)>,
    oversized: Size,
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
        self.tool_groups_by_name.insert(name.clone(), group.clone());
        let entry = self.tool_groups.entry(group).or_default();
        entry.size.merge(bytes, chars);
        entry.tools.push(ToolEntry { name, bytes, chars });
    }

    fn call(&mut self, value: &Value) {
        self.calls.add(value);
        self.call_entries
            .push((call_id(value).map(str::to_string), call_tool_name(value)));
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
        self.oversized_result(value);
    }

    fn oversized_result(&mut self, value: &Value) {
        if value.get("is_error").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let Some(content) = value.get("output").or_else(|| value.get("content")) else {
            return;
        };
        let (bytes, chars) = text_size(content);
        if bytes > OVERSIZED_RESULT_BYTES {
            self.oversized.bytes += bytes;
            self.oversized.chars += chars;
            self.oversized.count += 1;
        }
    }

    fn call_group(&self, name: &str) -> String {
        self.tool_groups_by_name
            .get(name)
            .cloned()
            .or_else(|| mcp_server(name))
            .unwrap_or_else(|| BUILTIN.to_string())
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

    fn chat(&mut self, body: &Value) {
        if let Some(messages) = body.get("messages").and_then(Value::as_array) {
            for message in messages {
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "system" || role == "developer" {
                    self.system_item(message);
                    continue;
                }
                self.message(role, message);
                if role == "assistant" {
                    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                        for call in calls {
                            self.call(call);
                            self.learn_call(
                                call.get("id").and_then(Value::as_str),
                                call_tool_name(call).as_deref(),
                            );
                        }
                    }
                    if let Some(call) = message.get("function_call") {
                        self.call(call);
                    }
                }
                if role == "tool" || role == "function" {
                    let name = message
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .and_then(|id| self.names.get(id).cloned())
                        .or_else(|| {
                            message
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        });
                    self.result(name.as_deref(), message);
                }
                self.blobs(message.get("content"));
            }
        }
        if let Some(tools) = body.get("tools").and_then(Value::as_array) {
            for tool in tools {
                self.tool(None, tool);
            }
        }
    }

    fn anthropic(&mut self, body: &Value) {
        if let Some(system) = body.get("system") {
            match system {
                Value::String(_) => self.system_item(system),
                Value::Array(blocks) => {
                    for block in blocks {
                        self.system_item(block);
                    }
                }
                _ => {}
            }
        }
        if let Some(tools) = body.get("tools").and_then(Value::as_array) {
            for tool in tools {
                self.tool(None, tool);
            }
        }
        if let Some(messages) = body.get("messages").and_then(Value::as_array) {
            for message in messages {
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                self.message(role, message);
                self.blobs(message.get("content"));
                let Some(blocks) = message.get("content").and_then(Value::as_array) else {
                    continue;
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_use") => {
                            self.call(block);
                            self.learn_call(
                                block.get("id").and_then(Value::as_str),
                                block.get("name").and_then(Value::as_str),
                            );
                        }
                        Some("tool_result") => {
                            let name = block
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .and_then(|id| self.names.get(id).cloned());
                            self.result(name.as_deref(), block);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn responses(&mut self, body: &Value) {
        if let Some(instructions) = body.get("instructions") {
            if instructions.is_string() {
                self.system_item(instructions);
            }
        }
        if let Some(tools) = body.get("tools").and_then(Value::as_array) {
            for tool in tools {
                self.tool(None, tool);
            }
        }
        match body.get("input") {
            Some(Value::String(_)) => {
                if let Some(input) = body.get("input") {
                    self.message("user", input);
                }
            }
            Some(Value::Array(items)) => {
                for item in items {
                    let kind = item
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("message");
                    match kind {
                        "message" => {
                            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                            if role == "system" || role == "developer" {
                                self.system_item(item);
                            } else {
                                self.message(role, item);
                            }
                            self.blobs(item.get("content"));
                        }
                        "function_call" | "custom_tool_call" | "mcp_call" => {
                            self.note(item);
                            self.call(item);
                            self.learn_call(
                                call_id(item),
                                item.get("name").and_then(Value::as_str),
                            );
                        }
                        "function_call_output" | "custom_tool_call_output" | "mcp_call_output" => {
                            self.note(item);
                            let name = item
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .or_else(|| {
                                    call_id(item).and_then(|id| self.names.get(id).cloned())
                                });
                            self.result(name.as_deref(), item);
                        }
                        "additional_tools" => match item.get("tools").and_then(Value::as_array) {
                            Some(tools) => {
                                for tool in tools {
                                    self.tool(None, tool);
                                }
                            }
                            None => self.note(item),
                        },
                        _ => self.note(item),
                    }
                }
            }
            _ => {}
        }
    }

    fn tools_json(&self) -> Value {
        let mut groups: Vec<(&String, &Group)> = self.tool_groups.iter().collect();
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
        with_groups(self.tools.to_json(), groups)
    }

    fn call_groups_json(&self) -> Vec<Value> {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut groups: BTreeMap<String, CallGroup> = BTreeMap::new();
        for (index, (id, name)) in self.call_entries.iter().enumerate() {
            let key = id.clone().unwrap_or_else(|| format!("#{index}"));
            if !seen.insert(key) {
                continue;
            }
            let tool = name.clone().unwrap_or_else(|| UNKNOWN.to_string());
            let entry = groups.entry(self.call_group(&tool)).or_default();
            entry.count += 1;
            *entry.tools.entry(tool).or_default() += 1;
        }
        let mut list: Vec<(&String, &CallGroup)> = groups.iter().collect();
        list.sort_by(|(a_name, a), (b_name, b)| {
            b.count.cmp(&a.count).then_with(|| a_name.cmp(b_name))
        });
        list.into_iter()
            .map(|(name, group)| {
                let mut tools: Vec<(&String, &u64)> = group.tools.iter().collect();
                tools.sort_by(|(a_name, a), (b_name, b)| b.cmp(a).then_with(|| a_name.cmp(b_name)));
                tools.truncate(TOP_TOOLS);
                let tools: Vec<Value> = tools
                    .into_iter()
                    .map(|(name, count)| json!({"name": name, "count": count}))
                    .collect();
                json!({
                    "name": name,
                    "count": group.count,
                    "tools": tools,
                })
            })
            .collect()
    }

    fn results_json(&self) -> Value {
        let mut groups: Vec<(&String, &Size)> = self.result_groups.iter().collect();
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
        with_groups(self.results.to_json(), groups)
    }

    fn messages_json(&self) -> Value {
        let mut out = self.messages.to_json();
        if let Value::Object(map) = &mut out {
            map.insert(
                "by_role".into(),
                json!({
                    "user": self.user.to_json(),
                    "assistant": self.assistant.to_json(),
                    "tool": self.tool_role.to_json(),
                }),
            );
        }
        out
    }

    fn report(&self, dialect: Dialect, body: &Value) -> Value {
        let mut out = Map::new();
        out.insert(
            "dialect".into(),
            Value::String(dialect.as_str().to_string()),
        );
        out.insert(
            "total".into(),
            json!({
                "bytes": wire_bytes(body),
                "tokens": self.total.chars / CHARS_PER_TOKEN,
                "count": self.total.count,
            }),
        );
        out.insert("system".into(), self.system.to_json());
        out.insert("tools".into(), self.tools_json());
        out.insert("messages".into(), self.messages_json());
        out.insert(
            "tool_calls".into(),
            with_groups(self.calls.to_json(), self.call_groups_json()),
        );
        out.insert("tool_results".into(), self.results_json());
        out.insert("oversized_results".into(), self.oversized.to_json());
        out.insert("images".into(), self.images.to_json());
        out.insert("files".into(), self.files.to_json());
        Value::Object(out)
    }
}

pub fn request_anatomy(dialect: Dialect, body: &Value) -> Value {
    let mut anatomy = Anatomy::default();
    match dialect {
        Dialect::OpenAiChat => anatomy.chat(body),
        Dialect::OpenAiResponses => anatomy.responses(body),
        Dialect::AnthropicMessages => anatomy.anthropic(body),
        _ => {}
    }
    anatomy.report(dialect, body)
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
        .filter(|id| !id.is_empty())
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

fn text_size(value: &Value) -> (u64, u64) {
    match value {
        Value::String(text) => (text.len() as u64, char_count(text)),
        Value::Array(items) => items.iter().fold((0, 0), |(bytes, chars), item| {
            let (item_bytes, item_chars) = text_size(item);
            (bytes + item_bytes, chars + item_chars)
        }),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .map_or((0, 0), |text| (text.len() as u64, char_count(text))),
        _ => (0, 0),
    }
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
    fn chat_call_groups_match_tool_groups_and_flag_oversized_results() {
        let body = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "hi"},
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        {"id": "c1", "type": "function", "function": {"name": "mcp__github__search", "arguments": "{}"}},
                        {"id": "c2", "type": "function", "function": {"name": "mcp__github__create", "arguments": "{}"}},
                        {"id": "c1", "type": "function", "function": {"name": "mcp__github__search", "arguments": "{}"}},
                        {"id": "c3", "type": "function", "function": {"name": "bash", "arguments": "{}"}}
                    ]
                },
                {"role": "tool", "tool_call_id": "c3", "content": "z".repeat(8193)},
                {"role": "tool", "tool_call_id": "c1", "content": "short"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "mcp__github__search", "description": "d", "parameters": {}}},
                {"type": "function", "function": {"name": "mcp__github__create", "description": "d", "parameters": {}}},
                {"type": "function", "function": {"name": "bash", "description": "d", "parameters": {}}}
            ]
        });
        let anatomy = request_anatomy(Dialect::OpenAiChat, &body);
        let declared: Vec<&str> = anatomy["tools"]["groups"]
            .as_array()
            .expect("tools groups")
            .iter()
            .filter_map(|group| group["name"].as_str())
            .collect();
        let calls = anatomy["tool_calls"]["groups"]
            .as_array()
            .expect("call groups");
        assert_eq!(calls.len(), 2);
        let github = calls
            .iter()
            .find(|group| group["name"] == "github")
            .expect("github calls");
        assert_eq!(github["count"], 2);
        let tools = github["tools"].as_array().expect("tools");
        assert_eq!(tools.len(), 2);
        assert!(tools
            .iter()
            .any(|tool| tool["name"] == "mcp__github__search" && tool["count"] == 1));
        assert!(tools
            .iter()
            .any(|tool| tool["name"] == "mcp__github__create" && tool["count"] == 1));
        let builtin = calls
            .iter()
            .find(|group| group["name"] == "builtin")
            .expect("builtin calls");
        assert_eq!(builtin["count"], 1);
        for group in calls {
            let name = group["name"].as_str().expect("name");
            assert!(declared.contains(&name), "{name} must match tools.groups");
        }
        assert_eq!(anatomy["oversized_results"]["count"], 1);
        assert_eq!(anatomy["oversized_results"]["bytes"], 8193);
        assert_eq!(anatomy["oversized_results"]["tokens"], 2048);
        assert!(!anatomy.to_string().contains("zzzz"));
    }

    #[test]
    fn anthropic_call_groups_match_tool_groups_and_skip_error_results() {
        let long = "y".repeat(9000);
        let error = "e".repeat(9000);
        let body = json!({
            "model": "m",
            "tools": [
                {"name": "mcp__linear__create", "description": "d", "input_schema": {}},
                {"name": "bash", "description": "d", "input_schema": {}}
            ],
            "messages": [
                {"role": "user", "content": "hi"},
                {
                    "role": "assistant",
                    "content": [
                        {"type": "tool_use", "id": "t1", "name": "mcp__linear__create", "input": {}},
                        {"type": "tool_use", "id": "t2", "name": "bash", "input": {}}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "t1", "content": long},
                        {"type": "tool_result", "tool_use_id": "t2", "content": error, "is_error": true}
                    ]
                }
            ]
        });
        let anatomy = request_anatomy(Dialect::AnthropicMessages, &body);
        let declared: Vec<&str> = anatomy["tools"]["groups"]
            .as_array()
            .expect("tools groups")
            .iter()
            .filter_map(|group| group["name"].as_str())
            .collect();
        let calls = anatomy["tool_calls"]["groups"]
            .as_array()
            .expect("call groups");
        assert_eq!(calls.len(), 2);
        let linear = calls
            .iter()
            .find(|group| group["name"] == "linear")
            .expect("linear");
        assert_eq!(linear["count"], 1);
        assert_eq!(linear["tools"][0]["name"], "mcp__linear__create");
        let builtin = calls
            .iter()
            .find(|group| group["name"] == "builtin")
            .expect("builtin");
        assert_eq!(builtin["tools"][0]["name"], "bash");
        for group in calls {
            let name = group["name"].as_str().expect("name");
            assert!(declared.contains(&name), "{name} must match tools.groups");
        }
        assert_eq!(anatomy["oversized_results"]["count"], 1);
        assert_eq!(anatomy["oversized_results"]["bytes"], 9000);
        assert_eq!(anatomy["oversized_results"]["tokens"], 2250);
        assert!(!anatomy.to_string().contains("yyyy"));
    }

    #[test]
    fn responses_namespace_and_mcp_call_groups_match_tool_groups() {
        let body = json!({
            "model": "m",
            "instructions": "system prompt",
            "tools": [
                {
                    "type": "namespace",
                    "name": "functions",
                    "tools": [
                        {"type": "custom", "name": "exec", "format": {}},
                        {"type": "custom", "name": "apply_patch", "format": {}}
                    ]
                },
                {"type": "function", "name": "mcp__filesystem__op0", "description": "d", "parameters": {}}
            ],
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "function_call", "name": "mcp__filesystem__op0", "call_id": "c1", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "small"},
                {"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": "ls"},
                {"type": "custom_tool_call_output", "call_id": "c2", "output": "w".repeat(8200)}
            ]
        });
        let anatomy = request_anatomy(Dialect::OpenAiResponses, &body);
        let declared: Vec<&str> = anatomy["tools"]["groups"]
            .as_array()
            .expect("tools groups")
            .iter()
            .filter_map(|group| group["name"].as_str())
            .collect();
        let calls = anatomy["tool_calls"]["groups"]
            .as_array()
            .expect("call groups");
        assert_eq!(calls.len(), 2);
        let filesystem = calls
            .iter()
            .find(|group| group["name"] == "filesystem")
            .expect("filesystem");
        assert_eq!(filesystem["count"], 1);
        assert_eq!(filesystem["tools"][0]["name"], "mcp__filesystem__op0");
        let functions = calls
            .iter()
            .find(|group| group["name"] == "functions")
            .expect("functions");
        assert_eq!(functions["count"], 1);
        assert_eq!(functions["tools"][0]["name"], "exec");
        for group in calls {
            let name = group["name"].as_str().expect("name");
            assert!(declared.contains(&name), "{name} must match tools.groups");
        }
        assert_eq!(anatomy["oversized_results"]["count"], 1);
        assert_eq!(anatomy["oversized_results"]["bytes"], 8200);
        assert_eq!(anatomy["oversized_results"]["tokens"], 2050);
        assert!(!anatomy.to_string().contains("wwww"));
    }

    #[test]
    fn empty_call_ids_do_not_collapse_distinct_tool_calls() {
        let body = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "hi"},
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        {"id": "", "type": "function", "function": {"name": "mcp__alpha__x", "arguments": "{}"}},
                        {"id": "", "type": "function", "function": {"name": "mcp__beta__y", "arguments": "{}"}}
                    ]
                }
            ]
        });
        let anatomy = request_anatomy(Dialect::OpenAiChat, &body);
        let groups = anatomy["tool_calls"]["groups"]
            .as_array()
            .expect("call groups");
        assert_eq!(groups.len(), 2);
        let total: u64 = groups
            .iter()
            .map(|group| group["count"].as_u64().unwrap_or(0))
            .sum();
        assert_eq!(total, 2);
        assert!(groups.iter().any(|group| group["name"] == "alpha"));
        assert!(groups.iter().any(|group| group["name"] == "beta"));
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
