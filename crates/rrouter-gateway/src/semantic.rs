use rrouter_core::{ChatRequest, Part, Role, ToolChoice};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn canonical_prompt(request: &ChatRequest) -> String {
    let mut out = String::with_capacity(256);
    if let Some(system) = &request.system {
        out.push_str("system: ");
        out.push_str(system);
        out.push('\n');
    }
    for tool in &request.tools {
        out.push_str("tool: ");
        out.push_str(&tool.name);
        out.push(' ');
        out.push_str(&tool.parameters.to_string());
        out.push('\n');
    }
    for message in &request.messages {
        out.push_str(role_tag(message.role));
        out.push_str(": ");
        for part in &message.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Image { .. } => out.push_str("[image]"),
                Part::ToolUse { name, input, .. } => {
                    out.push_str("[tool_use ");
                    out.push_str(name);
                    out.push(' ');
                    out.push_str(&input.to_string());
                    out.push(']');
                }
                Part::ToolResult { content, .. } => {
                    out.push_str("[tool_result ");
                    out.push_str(content);
                    out.push(']');
                }
                Part::Reasoning { .. } => {}
                Part::Opaque(_) => {}
            }
        }
        out.push('\n');
    }
    out
}

fn role_tag(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

pub fn prompt_hash(text: &str) -> String {
    rrouter_store::cache_key(text)
}

pub(crate) fn write_canonical_json(value: &Value, out: &mut String) {
    write_canonical_json_skipping(value, &[], out);
}

pub(crate) fn write_canonical_json_skipping(
    value: &Value,
    skip_top_level: &[&str],
    out: &mut String,
) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|key| !skip_top_level.contains(&key.as_str()))
                .collect();
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("a JSON string always serializes"));
                out.push(':');
                write_canonical_json(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

fn hash_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn push_len_str(out: &mut String, s: &str) {
    use std::fmt::Write;
    let _ = write!(out, "{}:{};", s.len(), s);
}

fn push_opt_f64(out: &mut String, label: &str, value: Option<f64>) {
    use std::fmt::Write;
    out.push_str(label);
    out.push('=');
    match value {
        Some(v) => {
            let normalized = if v == 0.0 { 0.0 } else { v };
            let _ = write!(out, "S:{:016x}", normalized.to_bits());
        }
        None => out.push('N'),
    }
    out.push('\n');
}

fn push_opt_u32(out: &mut String, label: &str, value: Option<u32>) {
    use std::fmt::Write;
    out.push_str(label);
    out.push('=');
    match value {
        Some(v) => {
            let _ = write!(out, "S:{v}");
        }
        None => out.push('N'),
    }
    out.push('\n');
}

pub fn constraint_hash(request: &ChatRequest) -> String {
    use std::fmt::Write;
    let mut buf = String::with_capacity(256);

    push_opt_f64(&mut buf, "temperature", request.temperature);
    push_opt_f64(&mut buf, "top_p", request.top_p);
    push_opt_u32(&mut buf, "max_tokens", request.max_tokens);

    let _ = write!(buf, "stop={}:", request.stop.len());
    for s in &request.stop {
        push_len_str(&mut buf, s);
    }
    buf.push('\n');

    buf.push_str("tool_choice=");
    match &request.tool_choice {
        None => buf.push('N'),
        Some(ToolChoice::Auto) => buf.push_str("auto"),
        Some(ToolChoice::None) => buf.push_str("none"),
        Some(ToolChoice::Required) => buf.push_str("required"),
        Some(ToolChoice::Tool(name)) => {
            buf.push_str("tool:");
            push_len_str(&mut buf, name);
        }
    }
    buf.push('\n');

    buf.push_str("reasoning=");
    match &request.reasoning {
        None => buf.push('N'),
        Some(r) => {
            buf.push('S');
            match &r.effort {
                Some(effort) => {
                    buf.push_str(":e=");
                    push_len_str(&mut buf, effort);
                }
                None => buf.push_str(":e=N;"),
            }
            match r.max_tokens {
                Some(t) => {
                    let _ = write!(buf, "m={t};");
                }
                None => buf.push_str("m=N;"),
            }
            match r.enabled {
                Some(b) => {
                    let _ = write!(buf, "en={b};");
                }
                None => buf.push_str("en=N;"),
            }
            match r.exclude {
                Some(b) => {
                    let _ = write!(buf, "ex={b};");
                }
                None => buf.push_str("ex=N;"),
            }
        }
    }
    buf.push('\n');

    let _ = write!(buf, "tools={}:", request.tools.len());
    let mut canonical_tmp = String::new();
    for tool in &request.tools {
        push_len_str(&mut buf, &tool.name);
        match &tool.description {
            Some(desc) => {
                buf.push('S');
                push_len_str(&mut buf, desc);
            }
            None => buf.push('N'),
        }
        canonical_tmp.clear();
        write_canonical_json(&tool.parameters, &mut canonical_tmp);
        push_len_str(&mut buf, &canonical_tmp);
        let _ = write!(buf, "strict={};", tool.strict);
    }
    buf.push('\n');

    buf.push_str("raw_tools=");
    match &request.raw_tools {
        Some((dialect, items)) if !items.is_empty() => {
            let _ = write!(buf, "{}:{}:", dialect.as_str(), items.len());
            for item in items {
                canonical_tmp.clear();
                write_canonical_json(item, &mut canonical_tmp);
                push_len_str(&mut buf, &canonical_tmp);
            }
        }
        _ => buf.push('N'),
    }
    buf.push('\n');

    buf.push_str("raw_input=");
    match &request.raw_input {
        Some((dialect, items)) if !items.is_empty() => {
            let _ = write!(buf, "{}:{}:", dialect.as_str(), items.len());
            for (pos, item) in items {
                let _ = write!(buf, "{pos}@");
                canonical_tmp.clear();
                write_canonical_json(item, &mut canonical_tmp);
                push_len_str(&mut buf, &canonical_tmp);
            }
        }
        _ => buf.push('N'),
    }
    buf.push('\n');

    buf.push_str("extra=");
    match &request.extra {
        Some((dialect, value))
            if !matches!(value, Value::Null)
                && !matches!(value, Value::Object(map) if map.is_empty()) =>
        {
            buf.push_str(dialect.as_str());
            buf.push(':');
            canonical_tmp.clear();
            write_canonical_json(value, &mut canonical_tmp);
            push_len_str(&mut buf, &canonical_tmp);
        }
        _ => buf.push('N'),
    }
    buf.push('\n');

    for (msg_idx, message) in request.messages.iter().enumerate() {
        for (part_idx, part) in message.parts.iter().enumerate() {
            match part {
                Part::Image { url, media_type } => {
                    let mut hasher = Sha256::new();
                    if let Some(mt) = media_type {
                        hasher.update(b"mt:");
                        hasher.update(mt.as_bytes());
                    }
                    hasher.update(b"\0url:");
                    hasher.update(url.as_bytes());
                    let digest = hasher.finalize();
                    let _ = write!(buf, "img:{msg_idx}:{}:{part_idx}:", role_tag(message.role));
                    for byte in digest {
                        let _ = write!(buf, "{byte:02x}");
                    }
                    buf.push('\n');
                }
                Part::Opaque(val) => {
                    canonical_tmp.clear();
                    write_canonical_json(val, &mut canonical_tmp);
                    let digest = hash_bytes(canonical_tmp.as_bytes());
                    let _ = writeln!(
                        buf,
                        "opaque:{msg_idx}:{}:{part_idx}:{digest}",
                        role_tag(message.role)
                    );
                }
                _ => {}
            }
        }
    }

    hash_bytes(buf.as_bytes())
}

pub fn encode_embedding(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

pub fn decode_embedding(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    (dot / (norm_a.sqrt() * norm_b.sqrt())) as f32
}

pub fn cosine_le_bytes(query: &[f32], stored_bytes: &[u8]) -> f32 {
    let (chunks, _) = stored_bytes.as_chunks::<4>();
    if query.len() != chunks.len() || query.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (x, chunk) in query.iter().zip(chunks) {
        let (x, y) = (f64::from(*x), f64::from(f32::from_le_bytes(*chunk)));
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    (dot / (norm_a.sqrt() * norm_b.sqrt())) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_core::{Message, ToolDef};
    use serde_json::json;

    fn request(text: &str) -> ChatRequest {
        let mut request = ChatRequest::new("m");
        request.system = Some("be terse".to_string());
        request.messages.push(Message::text(Role::User, text));
        request
    }

    #[test]
    fn canonical_prompt_is_stable_and_role_aware() {
        let first = canonical_prompt(&request("hello"));
        let again = canonical_prompt(&request("hello"));
        assert_eq!(first, again);
        assert!(first.contains("system: be terse"), "{first}");
        assert!(first.contains("user: hello"), "{first}");
        assert_ne!(
            first,
            canonical_prompt(&request("goodbye")),
            "different text, different prompt"
        );
    }

    #[test]
    fn canonical_prompt_separates_tools_and_roles() {
        let mut with_tool = request("hello");
        with_tool.tools.push(ToolDef {
            name: "lookup".to_string(),
            description: None,
            parameters: json!({"type": "object"}),
            strict: false,
        });
        assert_ne!(
            canonical_prompt(&with_tool),
            canonical_prompt(&request("hello")),
            "tool definitions change what the model can do"
        );
        assert!(canonical_prompt(&with_tool).contains("tool: lookup"));
    }

    #[test]
    fn embedding_roundtrip_and_cosine() {
        let values = vec![0.5f32, -0.25, 1.0];
        let bytes = encode_embedding(&values);
        assert_eq!(bytes.len(), 12);
        assert_eq!(decode_embedding(&bytes), values);

        assert!((cosine(&values, &values) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&values, &[1.0, 1.0]).abs(), 0.0, "length mismatch");
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0, "zero norm");
        assert!(cosine(&values, &[-0.5, 0.25, -1.0]) < -0.99);
    }

    #[test]
    fn cosine_le_bytes_matches_cosine() {
        let a = vec![0.5f32, -0.25, 1.0, 0.125];
        let b = vec![0.4f32, -0.2, 0.9, -0.1];
        let b_bytes = encode_embedding(&b);
        assert_eq!(cosine_le_bytes(&a, &b_bytes), cosine(&a, &b));

        let mut with_trailing = b_bytes.clone();
        with_trailing.extend_from_slice(&[0xde, 0xad]);
        assert_eq!(
            cosine_le_bytes(&a, &with_trailing),
            cosine(&a, &decode_embedding(&with_trailing)),
            "trailing bytes ignored like decode_embedding"
        );

        assert_eq!(cosine_le_bytes(&[], &[]), cosine(&[], &[]));
        assert_eq!(cosine_le_bytes(&a, &[]), cosine(&a, &[]));
        assert_eq!(
            cosine_le_bytes(&a, &encode_embedding(&[1.0, 2.0])),
            cosine(&a, &[1.0, 2.0])
        );
        assert_eq!(
            cosine_le_bytes(&[0.0, 0.0], &encode_embedding(&[1.0, 1.0])),
            cosine(&[0.0, 0.0], &[1.0, 1.0])
        );
        assert_eq!(
            cosine_le_bytes(&[1.0, 1.0], &encode_embedding(&[0.0, 0.0])),
            cosine(&[1.0, 1.0], &[0.0, 0.0])
        );
    }

    #[test]
    fn prompt_hash_is_hex_and_content_addressed() {
        let hash = prompt_hash("hello");
        assert_eq!(hash.len(), 64);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(hash, prompt_hash("goodbye"));
    }

    #[test]
    fn constraint_hash_is_deterministic_and_sensitive_to_generation_params() {
        use rrouter_core::{Dialect, Reasoning};

        let base = request("hello");
        let h_base = constraint_hash(&base);
        assert_eq!(h_base.len(), 64);
        assert_eq!(h_base, constraint_hash(&request("different text")));

        let mut temp = base.clone();
        temp.temperature = Some(0.5);
        assert_ne!(h_base, constraint_hash(&temp));

        let mut top_p = base.clone();
        top_p.top_p = Some(0.9);
        assert_ne!(h_base, constraint_hash(&top_p));

        let mut max_tokens = base.clone();
        max_tokens.max_tokens = Some(128);
        assert_ne!(h_base, constraint_hash(&max_tokens));

        let mut stop = base.clone();
        stop.stop.push("END".to_string());
        assert_ne!(h_base, constraint_hash(&stop));

        let mut choice = base.clone();
        choice.tool_choice = Some(ToolChoice::Required);
        assert_ne!(h_base, constraint_hash(&choice));

        let mut reasoning = base.clone();
        reasoning.reasoning = Some(Reasoning {
            effort: Some("high".to_string()),
            max_tokens: None,
            enabled: Some(true),
            exclude: None,
        });
        assert_ne!(h_base, constraint_hash(&reasoning));

        let mut tools = base.clone();
        tools.tools.push(ToolDef {
            name: "search".to_string(),
            description: Some("find docs".to_string()),
            parameters: json!({"type": "object", "properties": {"b": 2, "a": 1}}),
            strict: true,
        });
        assert_ne!(h_base, constraint_hash(&tools));

        let mut tools_reordered = base.clone();
        tools_reordered.tools.push(ToolDef {
            name: "search".to_string(),
            description: Some("find docs".to_string()),
            parameters: json!({"properties": {"a": 1, "b": 2}, "type": "object"}),
            strict: true,
        });
        assert_eq!(
            constraint_hash(&tools),
            constraint_hash(&tools_reordered),
            "canonical JSON key ordering must produce identical hash"
        );

        let mut extra = base.clone();
        extra.extra = Some((
            Dialect::OpenAiChat,
            json!({"response_format": {"type": "json_object"}}),
        ));
        assert_ne!(h_base, constraint_hash(&extra));

        let mut raw_tools = base.clone();
        raw_tools.raw_tools = Some((
            Dialect::OpenAiResponses,
            vec![json!({"type": "web_search"})],
        ));
        assert_ne!(h_base, constraint_hash(&raw_tools));

        let mut raw_input = base.clone();
        raw_input.raw_input = Some((
            Dialect::OpenAiResponses,
            vec![(0, json!({"type": "item_reference", "id": "x"}))],
        ));
        assert_ne!(h_base, constraint_hash(&raw_input));
    }

    #[test]
    fn constraint_hash_separates_images_and_opaque_parts() {
        let mut img_a = request("describe this");
        img_a.messages[0].parts.push(Part::Image {
            url: "data:image/png;base64,AAAA".to_string(),
            media_type: Some("image/png".to_string()),
        });
        let mut img_b = request("describe this");
        img_b.messages[0].parts.push(Part::Image {
            url: "data:image/png;base64,BBBB".to_string(),
            media_type: Some("image/png".to_string()),
        });
        assert_eq!(
            canonical_prompt(&img_a),
            canonical_prompt(&img_b),
            "canonical prompt keeps placeholder for embedding quality"
        );
        assert_ne!(
            constraint_hash(&img_a),
            constraint_hash(&img_b),
            "different image payloads must never share a constraint hash"
        );
        assert_ne!(
            constraint_hash(&request("describe this")),
            constraint_hash(&img_a)
        );

        let mut op_a = request("hello");
        op_a.messages[0].parts.push(Part::Opaque(json!({"k": 1})));
        let mut op_b = request("hello");
        op_b.messages[0].parts.push(Part::Opaque(json!({"k": 2})));
        assert_ne!(constraint_hash(&op_a), constraint_hash(&op_b));
    }

    #[test]
    fn write_canonical_json_skipping_only_omits_top_level_keys() {
        let value = json!({
            "model": "gpt-4.1",
            "user": "u-1",
            "metadata": {"user": "nested-keep", "trace": "t-1"},
            "prompt_cache_key": "k-1",
            "stream": true,
            "stream_options": {"include_usage": true},
            "messages": [{"role": "user", "content": "hi", "user": "nested-user"}]
        });
        let skip = [
            "user",
            "metadata",
            "prompt_cache_key",
            "stream",
            "stream_options",
        ];

        let mut skipped = String::new();
        write_canonical_json_skipping(&value, &skip, &mut skipped);

        let mut mutated = value.clone();
        if let Some(obj) = mutated.as_object_mut() {
            for key in skip {
                obj.remove(key);
            }
        }
        let mut expected = String::new();
        write_canonical_json(&mutated, &mut expected);

        assert_eq!(skipped, expected);
        assert!(skipped.contains("\"nested-user\""));
    }
}
