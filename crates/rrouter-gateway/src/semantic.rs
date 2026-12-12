use rrouter_core::{ChatRequest, Part, Role};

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
}
