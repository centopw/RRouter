use serde_json::{json, Value};

pub const MAX_BREAKPOINTS: usize = 4;
pub const MIN_CACHEABLE_TOKENS: u64 = 1024;
pub const EXTENDED_CACHE_TTL_BETA: &str = "extended-cache-ttl-2025-04-11";
const HAIKU_3_5_MIN_TOKENS: u64 = 2048;
const MODERN_4_5_MIN_TOKENS: u64 = 4096;
const CHARS_PER_TOKEN: u64 = 4;
const MARKER: &str = "cache_control";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheTtl {
    #[default]
    FiveMinutes,
    OneHour,
}

impl CacheTtl {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5m",
            Self::OneHour => "1h",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "5m" => Some(Self::FiveMinutes),
            "1h" => Some(Self::OneHour),
            _ => None,
        }
    }

    pub const fn beta_token(self) -> Option<&'static str> {
        match self {
            Self::FiveMinutes => None,
            Self::OneHour => Some(EXTENDED_CACHE_TTL_BETA),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CachePolicy {
    pub ttl: CacheTtl,
}

impl CachePolicy {
    pub const fn new(ttl: CacheTtl) -> Self {
        Self { ttl }
    }
}

pub fn min_cacheable_tokens(model: &str) -> u64 {
    let lower = model.to_ascii_lowercase();
    if lower.contains("sonnet") {
        return MIN_CACHEABLE_TOKENS;
    }
    let is_haiku = lower.contains("haiku");
    let is_opus = lower.contains("opus");
    if !is_haiku && !is_opus {
        return MIN_CACHEABLE_TOKENS;
    }
    let Some((major, minor)) = parse_model_version(&lower) else {
        return MIN_CACHEABLE_TOKENS;
    };
    if (major, minor) >= (4, 5) {
        return MODERN_4_5_MIN_TOKENS;
    }
    if is_haiku && (major, minor) == (3, 5) {
        return HAIKU_3_5_MIN_TOKENS;
    }
    MIN_CACHEABLE_TOKENS
}

fn parse_model_version(lower: &str) -> Option<(u32, u32)> {
    let tokens: Vec<&str> = lower
        .split(['-', '_', '.', '/', ':', '@'])
        .filter(|t| !t.is_empty())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        if let Some(major) = parse_version_part(token) {
            let minor = tokens
                .get(i + 1)
                .and_then(|next| parse_version_part(next))
                .unwrap_or(0);
            return Some((major, minor));
        }
    }
    None
}

fn parse_version_part(token: &str) -> Option<u32> {
    if token.len() <= 2 && token.bytes().all(|b| b.is_ascii_digit()) {
        token.parse().ok()
    } else {
        None
    }
}

pub fn anthropic_breakpoints(body: &mut Value) -> usize {
    anthropic_breakpoints_with(body, CachePolicy::default())
}

pub fn anthropic_breakpoints_with(body: &mut Value, policy: CachePolicy) -> usize {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if estimate_tokens(body) < min_cacheable_tokens(model) {
        return 0;
    }
    let mut budget = MAX_BREAKPOINTS.saturating_sub(marker_count(body));
    if budget == 0 {
        return 0;
    }
    let mut added = 0;
    if mark_system(body, policy.ttl) {
        added += 1;
        budget -= 1;
    }
    if budget > 0 && mark_last_tool(body, policy.ttl) {
        added += 1;
        budget -= 1;
    }
    if budget > 0 && mark_stable_user_turn(body, policy.ttl) {
        added += 1;
    }
    added
}

pub fn estimate_tokens(body: &Value) -> u64 {
    prompt_chars(body) / CHARS_PER_TOKEN
}

fn prompt_chars(body: &Value) -> u64 {
    let mut total = match body.get("system") {
        Some(Value::String(text)) => char_count(text),
        Some(Value::Array(blocks)) => blocks.iter().map(block_chars).sum(),
        _ => 0,
    };
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            total += match message.get("content") {
                Some(Value::String(text)) => char_count(text),
                Some(Value::Array(blocks)) => blocks.iter().map(block_chars).sum(),
                _ => 0,
            };
        }
    }
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        total += tools.iter().map(chars_in).sum::<u64>();
    }
    total
}

fn block_chars(block: &Value) -> u64 {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => text_chars(block, "text"),
        Some("thinking") => text_chars(block, "thinking"),
        Some("tool_use") => text_chars(block, "name") + block.get("input").map_or(0, chars_in),
        Some("tool_result") => match block.get("content") {
            Some(Value::String(text)) => char_count(text),
            Some(Value::Array(blocks)) => blocks.iter().map(block_chars).sum(),
            Some(other) => chars_in(other),
            None => 0,
        },
        Some("image") | Some("redacted_thinking") => 0,
        _ => chars_in(block),
    }
}

fn text_chars(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_str).map_or(0, char_count)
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

fn marker_count(body: &Value) -> usize {
    let top = usize::from(body.get(MARKER).is_some_and(Value::is_object));
    let system = body
        .get("system")
        .and_then(Value::as_array)
        .map_or(0, |blocks| blocks.iter().filter(|b| marked(b)).count());
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map_or(0, |tools| tools.iter().filter(|t| marked(t)).count());
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, |messages| {
            messages
                .iter()
                .map(|m| content_blocks(m).filter(|b| marked(b)).count())
                .sum()
        });
    top + system + tools + messages
}

fn content_blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| blocks.as_slice())
        .unwrap_or_default()
        .iter()
}

fn marked(block: &Value) -> bool {
    block.get(MARKER).is_some_and(Value::is_object)
}

fn ephemeral(ttl: CacheTtl) -> Value {
    match ttl {
        CacheTtl::FiveMinutes => json!({"type": "ephemeral"}),
        CacheTtl::OneHour => json!({"type": "ephemeral", "ttl": "1h"}),
    }
}

fn mark(block: &mut Value, ttl: CacheTtl) -> bool {
    let Some(fields) = block.as_object_mut() else {
        return false;
    };
    if fields.contains_key(MARKER) {
        return false;
    }
    fields.insert(MARKER.into(), ephemeral(ttl));
    true
}

fn mark_system(body: &mut Value, ttl: CacheTtl) -> bool {
    let Some(system) = body.get_mut("system") else {
        return false;
    };
    match system {
        Value::String(text) if !text.is_empty() => {
            let block =
                json!({"type": "text", "text": text.clone(), "cache_control": ephemeral(ttl)});
            *system = Value::Array(vec![block]);
            true
        }
        Value::String(_) => false,
        Value::Array(blocks) => match blocks.last_mut() {
            Some(block) => mark(block, ttl),
            None => false,
        },
        _ => false,
    }
}

fn mark_last_tool(body: &mut Value, ttl: CacheTtl) -> bool {
    body.get_mut("tools")
        .and_then(Value::as_array_mut)
        .and_then(|tools| tools.last_mut())
        .is_some_and(|tool| mark(tool, ttl))
}

fn mark_stable_user_turn(body: &mut Value, ttl: CacheTtl) -> bool {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let users: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|(i, _)| i)
        .collect();
    let Some(target) = users.len().checked_sub(2).map(|i| users[i]) else {
        return false;
    };
    let Some(content) = messages[target].get_mut("content") else {
        return false;
    };
    match content {
        Value::String(text) if !text.is_empty() => {
            let block =
                json!({"type": "text", "text": text.clone(), "cache_control": ephemeral(ttl)});
            *content = Value::Array(vec![block]);
            true
        }
        Value::String(_) => false,
        Value::Array(blocks) => match blocks.last_mut() {
            Some(block) => mark(block, ttl),
            None => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filler(chars: usize) -> String {
        "The quick brown fox jumps over the lazy dog. ".repeat(chars / 45 + 1)
    }

    fn big_body() -> Value {
        json!({
            "model": "claude-sonnet-4-5",
            "system": filler(5000),
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": filler(600)}]},
                {"role": "assistant", "content": [{"type": "text", "text": "ok"}]},
                {"role": "user", "content": [{"type": "text", "text": "and now?"}]}
            ],
            "tools": [
                {"name": "a", "input_schema": {"type": "object"}},
                {"name": "b", "input_schema": {"type": "object"}}
            ]
        })
    }

    #[test]
    fn marks_system_last_tool_and_previous_user_turn() {
        let mut body = big_body();
        assert_eq!(anthropic_breakpoints(&mut body), 3);
        assert!(body["system"][0][MARKER].is_object());
        assert!(body["tools"][1][MARKER].is_object());
        assert!(body["tools"][0].get(MARKER).is_none());
        assert!(body["messages"][0]["content"][0][MARKER].is_object());
        assert!(body["messages"][2]["content"][0].get(MARKER).is_none());
        assert_eq!(marker_count(&body), 3);
    }

    #[test]
    fn small_prompts_are_left_alone() {
        let mut body = json!({
            "model": "m",
            "system": "be terse",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"name": "a", "input_schema": {"type": "object"}}]
        });
        assert!(anthropic_breakpoints(&mut body).eq(&0));
        assert_eq!(body["system"], "be terse");
        assert_eq!(marker_count(&body), 0);
    }

    #[test]
    fn the_cap_counts_markers_the_client_sent() {
        let mut body = big_body();
        body["tools"] = json!([
            {"type": "web_search_20250305", "name": "a", "cache_control": {"type": "ephemeral"}},
            {"type": "web_search_20250305", "name": "b", "cache_control": {"type": "ephemeral"}},
            {"type": "web_search_20250305", "name": "c", "cache_control": {"type": "ephemeral"}}
        ]);
        assert_eq!(anthropic_breakpoints(&mut body), 1);
        assert_eq!(marker_count(&body), 4);
        assert!(body["system"][0][MARKER].is_object());
    }

    #[test]
    fn a_full_client_budget_gets_nothing_added() {
        let mut body = big_body();
        body["tools"] = json!([
            {"cache_control": {"type": "ephemeral"}},
            {"cache_control": {"type": "ephemeral"}},
            {"cache_control": {"type": "ephemeral"}},
            {"cache_control": {"type": "ephemeral"}}
        ]);
        assert_eq!(anthropic_breakpoints(&mut body), 0);
        assert_eq!(body["system"], filler(5000));
        assert_eq!(marker_count(&body), 4);
    }

    #[test]
    fn an_already_marked_position_is_not_marked_twice() {
        let mut body = big_body();
        body["tools"] = json!([{"name": "b", "cache_control": {"type": "ephemeral"}}]);
        assert_eq!(anthropic_breakpoints(&mut body), 2);
        assert_eq!(marker_count(&body), 3);
        assert_eq!(
            body["tools"][0][MARKER],
            json!({"type": "ephemeral"}),
            "the client's value is kept, not rewritten"
        );
    }

    #[test]
    fn an_image_url_does_not_count_as_prompt_text() {
        let mut body = json!({
            "model": "m",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "hi"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(400_000)}}
            ]}]
        });
        assert_eq!(estimate_tokens(&body), 0);
        assert_eq!(anthropic_breakpoints(&mut body), 0);
    }

    #[test]
    fn openai_style_bodies_gain_nothing() {
        let mut body = json!({
            "model": "gpt-5",
            "messages": [{"role": "user", "content": filler(9000)}]
        });
        let before = body.clone();
        assert_eq!(anthropic_breakpoints(&mut body), 0);
        assert_eq!(body, before);
    }

    #[test]
    fn min_cacheable_tokens_matches_model_families() {
        assert_eq!(min_cacheable_tokens("claude-haiku-4-5"), 4096);
        assert_eq!(min_cacheable_tokens("claude-haiku-4-5-20251001"), 4096);
        assert_eq!(min_cacheable_tokens("claude-4-5-haiku"), 4096);
        assert_eq!(min_cacheable_tokens("anthropic/claude-haiku-4.5"), 4096);
        assert_eq!(min_cacheable_tokens("claude-opus-4-5"), 4096);
        assert_eq!(min_cacheable_tokens("claude-opus-4-5-20251101"), 4096);
        assert_eq!(min_cacheable_tokens("claude-opus-4-6"), 4096);
        assert_eq!(min_cacheable_tokens("claude-opus-5"), 4096);
        assert_eq!(min_cacheable_tokens("claude-3-5-haiku"), 2048);
        assert_eq!(min_cacheable_tokens("claude-3-5-haiku-20241022"), 2048);
        assert_eq!(min_cacheable_tokens("claude-haiku-3.5"), 2048);
        assert_eq!(min_cacheable_tokens("claude-sonnet-4-5"), 1024);
        assert_eq!(min_cacheable_tokens("claude-3-5-sonnet"), 1024);
        assert_eq!(min_cacheable_tokens("claude-opus-4-1-20250805"), 1024);
        assert_eq!(min_cacheable_tokens("claude-opus-4-20250514"), 1024);
        assert_eq!(min_cacheable_tokens("unknown-model"), 1024);
        assert_eq!(min_cacheable_tokens(""), 1024);
    }

    #[test]
    fn promotes_plain_string_previous_user_turn_and_skips_empty() {
        let mut body = json!({
            "model": "claude-sonnet-4-5",
            "system": filler(5000),
            "messages": [
                {"role": "user", "content": "first plain turn"},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "second plain turn"}
            ]
        });
        assert_eq!(anthropic_breakpoints(&mut body), 2);
        assert_eq!(
            body["messages"][0]["content"],
            json!([{"type": "text", "text": "first plain turn", "cache_control": {"type": "ephemeral"}}])
        );
        assert_eq!(body["messages"][2]["content"], json!("second plain turn"));

        let mut empty_turn = json!({
            "model": "claude-sonnet-4-5",
            "system": filler(5000),
            "messages": [
                {"role": "user", "content": ""},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "now"}
            ]
        });
        assert_eq!(anthropic_breakpoints(&mut empty_turn), 1);
        assert_eq!(empty_turn["messages"][0]["content"], json!(""));
    }

    #[test]
    fn one_hour_policy_emits_ttl_and_parses_values() {
        assert_eq!(CacheTtl::parse("5m"), Some(CacheTtl::FiveMinutes));
        assert_eq!(CacheTtl::parse(" 1H "), Some(CacheTtl::OneHour));
        assert_eq!(CacheTtl::parse("2h"), None);
        assert_eq!(CacheTtl::FiveMinutes.beta_token(), None);
        assert_eq!(
            CacheTtl::OneHour.beta_token(),
            Some(EXTENDED_CACHE_TTL_BETA)
        );

        let mut body = big_body();
        let added = anthropic_breakpoints_with(&mut body, CachePolicy::new(CacheTtl::OneHour));
        assert_eq!(added, 3);
        let expected = json!({"type": "ephemeral", "ttl": "1h"});
        assert_eq!(body["system"][0][MARKER], expected);
        assert_eq!(body["tools"][1][MARKER], expected);
        assert_eq!(body["messages"][0]["content"][0][MARKER], expected);
    }

    #[test]
    fn respects_model_specific_token_floor() {
        let mut haiku_under = json!({
            "model": "claude-haiku-4-5",
            "system": "a".repeat(6000),
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert_eq!(estimate_tokens(&haiku_under), 1500);
        assert_eq!(anthropic_breakpoints(&mut haiku_under), 0);
        assert_eq!(haiku_under["system"], json!("a".repeat(6000)));

        let mut haiku_over = json!({
            "model": "claude-haiku-4-5",
            "system": "a".repeat(16_400),
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert!(estimate_tokens(&haiku_over) >= 4096);
        assert_eq!(anthropic_breakpoints(&mut haiku_over), 1);
        assert!(haiku_over["system"][0][MARKER].is_object());
    }
}
