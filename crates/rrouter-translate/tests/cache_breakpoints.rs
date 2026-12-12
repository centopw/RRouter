use rrouter_core::Dialect;
use rrouter_translate::{
    build_request, build_request_with, cache, parse_request, MaxTokensKey, WireProfile,
};
use serde_json::{json, Value};

fn profile(auto_cache: bool) -> WireProfile {
    WireProfile::new(MaxTokensKey::MaxTokens, None).with_auto_cache(auto_cache)
}

fn filler(chars: usize) -> String {
    "The quick brown fox jumps over the lazy dog. ".repeat(chars / 45 + 1)
}

fn large_anthropic_request() -> Value {
    json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 512,
        "system": filler(6000),
        "tools": [
            {
                "name": "get_weather",
                "description": "Look up the weather",
                "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
            },
            {
                "name": "get_time",
                "description": "Look up the time",
                "input_schema": {"type": "object", "properties": {"zone": {"type": "string"}}}
            }
        ],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": filler(1500)}]},
            {"role": "assistant", "content": [{"type": "text", "text": "thinking"}]},
            {"role": "user", "content": [{"type": "text", "text": "and the time in Hue?"}]}
        ]
    })
}

fn marker_count(body: &Value) -> usize {
    fn marked(v: &Value) -> bool {
        v.get("cache_control").is_some_and(Value::is_object)
    }
    let system = body
        .get("system")
        .and_then(Value::as_array)
        .map_or(0, |b| b.iter().filter(|v| marked(v)).count());
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map_or(0, |t| t.iter().filter(|v| marked(v)).count());
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, |m| {
            m.iter()
                .map(|m| {
                    m.get("content")
                        .and_then(Value::as_array)
                        .map_or(0, |b| b.iter().filter(|v| marked(v)).count())
                })
                .sum()
        });
    usize::from(marked(body)) + system + tools + messages
}

fn encode_anthropic(body: &Value, auto_cache: bool) -> Value {
    let req = parse_request(Dialect::AnthropicMessages, body).expect("parse");
    build_request_with(
        Dialect::AnthropicMessages,
        &req,
        false,
        &profile(auto_cache),
    )
    .expect("encode")
}

#[test]
fn three_breakpoints_land_on_system_last_tool_and_previous_user_turn() {
    let out = encode_anthropic(&large_anthropic_request(), true);

    let system = out["system"].as_array().expect("system is a block array");
    assert_eq!(system.len(), 1);
    assert_eq!(system[0]["cache_control"], json!({"type": "ephemeral"}));

    assert_eq!(
        out["tools"][1]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(
        out["tools"][0].get("cache_control").is_none(),
        "only the last tool definition carries the breakpoint: {out}"
    );

    assert_eq!(
        out["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the stable user turn before the newest one: {out}"
    );
    assert!(
        out["messages"][2]["content"][0]
            .get("cache_control")
            .is_none(),
        "the newest turn stays mutable: {out}"
    );
    assert_eq!(marker_count(&out), 3);
    assert!(marker_count(&out) <= cache::MAX_BREAKPOINTS);
}

#[test]
fn a_plain_string_system_prompt_becomes_one_marked_block() {
    let out = encode_anthropic(&large_anthropic_request(), true);
    let system = out["system"].as_array().expect("array");
    assert_eq!(system[0]["type"], "text");
    assert_eq!(
        system[0]["text"].as_str().expect("text"),
        filler(6000),
        "the prompt text is preserved verbatim"
    );
}

#[test]
fn the_auto_cache_field_off_leaves_the_body_alone() {
    let body = large_anthropic_request();
    let out = encode_anthropic(&body, false);
    assert_eq!(marker_count(&out), 0, "{out}");
    assert_eq!(
        out["system"],
        json!(filler(6000)),
        "no block rewrite when the feature is off"
    );
    assert_eq!(out["tools"][1].get("cache_control"), None);
}

#[test]
fn the_default_encode_options_have_auto_cache_on() {
    let req = parse_request(Dialect::AnthropicMessages, &large_anthropic_request()).expect("parse");
    let default = build_request(Dialect::AnthropicMessages, &req, false).expect("encode");
    assert_eq!(marker_count(&default), 3);
    assert!(WireProfile::default().auto_cache);
    assert!(WireProfile::new(MaxTokensKey::MaxCompletionTokens, Some(8192)).auto_cache);
}

#[test]
fn prompts_below_the_minimum_cacheable_size_are_skipped() {
    let body = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64,
        "system": "be terse",
        "tools": [{"name": "f", "input_schema": {"type": "object"}}],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "hi"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "hello"}]},
            {"role": "user", "content": [{"type": "text", "text": "again"}]}
        ]
    });
    let out = encode_anthropic(&body, true);
    assert_eq!(marker_count(&out), 0, "{out}");
    assert_eq!(out["system"], json!("be terse"));

    let line = (cache::MIN_CACHEABLE_TOKENS as usize) * 4;
    let boundary = |system_chars: usize| {
        json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 64,
            "system": "a".repeat(system_chars),
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]
        })
    };
    let under = boundary(line - 3);
    assert_eq!(
        encode_anthropic(&under, true)["system"],
        under["system"],
        "system plus the 2-char user turn is one char under the line"
    );

    let out = encode_anthropic(&boundary(line - 2), true);
    assert!(out["system"][0]["cache_control"].is_object(), "{out}");
}

#[test]
fn client_breakpoints_are_never_duplicated_and_the_cap_holds() {
    let mut body = large_anthropic_request();
    body["system"] = json!([
        {"type": "text", "text": filler(3000)},
        {"type": "text", "text": filler(3000), "cache_control": {"type": "ephemeral"}}
    ]);
    body["messages"][0]["content"][0]["cache_control"] = json!({"type": "ephemeral"});
    let out = encode_anthropic(&body, true);
    assert_eq!(
        marker_count(&out),
        3,
        "the system and system-turn breakpoints the client sent are reused, not doubled: {out}"
    );
    assert_eq!(
        out["tools"][1]["cache_control"],
        json!({"type": "ephemeral"})
    );
}

#[test]
fn a_client_that_spent_the_whole_budget_gets_no_invention() {
    let mut body = large_anthropic_request();
    body["tools"] = json!([
        {"type": "web_search_20250305", "name": "a", "cache_control": {"type": "ephemeral"}},
        {"type": "web_search_20250305", "name": "b", "cache_control": {"type": "ephemeral"}},
        {"type": "web_search_20250305", "name": "c", "cache_control": {"type": "ephemeral"}},
        {"type": "web_search_20250305", "name": "d", "cache_control": {"type": "ephemeral"}}
    ]);
    let out = encode_anthropic(&body, true);
    assert_eq!(marker_count(&out), 4, "{out}");
    assert_eq!(
        out["system"],
        json!(filler(6000)),
        "no room means the system prompt is left as the client sent it"
    );
}

#[test]
fn a_single_user_turn_gets_no_stability_breakpoint() {
    let body = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64,
        "system": filler(8000),
        "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]
    });
    let out = encode_anthropic(&body, true);
    assert_eq!(marker_count(&out), 1, "system only: {out}");
    assert!(out["messages"][0]["content"][0]
        .get("cache_control")
        .is_none());
}

#[test]
fn tool_result_turns_still_take_a_stability_breakpoint() {
    let body = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64,
        "system": filler(8000),
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": filler(1200)}]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "f", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "42"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "done"}]},
            {"role": "user", "content": [{"type": "text", "text": "next"}]}
        ]
    });
    let out = encode_anthropic(&body, true);
    assert_eq!(
        out["messages"][2]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the tool-result turn is the last stable user turn: {out}"
    );
    for newest in [0usize, 4] {
        assert!(
            out["messages"][newest]["content"][0]
                .get("cache_control")
                .is_none(),
            "messages[{newest}] is not the stable turn: {out}"
        );
    }
}

#[test]
fn openai_dialects_pass_prompt_cache_key_through_and_invent_nothing() {
    let with_key = json!({
        "model": "gpt-5",
        "messages": [{"role": "user", "content": "hi"}],
        "prompt_cache_key": "conv-42"
    });
    let req = parse_request(Dialect::OpenAiChat, &with_key).expect("parse");
    let chat = build_request_with(Dialect::OpenAiChat, &req, false, &profile(true)).expect("chat");
    assert_eq!(chat["prompt_cache_key"], json!("conv-42"));
    let responses =
        build_request_with(Dialect::OpenAiResponses, &req, false, &profile(true)).expect("resp");
    assert_eq!(responses["prompt_cache_key"], json!("conv-42"));

    let without = json!({
        "model": "gpt-5",
        "messages": [{"role": "user", "content": filler(40_000)}]
    });
    let req = parse_request(Dialect::OpenAiChat, &without).expect("parse");
    let chat = build_request_with(Dialect::OpenAiChat, &req, false, &profile(true)).expect("chat");
    assert!(
        chat.get("prompt_cache_key").is_none(),
        "an invented key would defeat the cache: {chat}"
    );
    assert!(
        chat["messages"][0].get("cache_control").is_none(),
        "OpenAI dialects carry no Anthropic breakpoint: {chat}"
    );

    let anthropic = build_request_with(
        Dialect::AnthropicMessages,
        &parse_request(Dialect::OpenAiChat, &with_key).expect("parse"),
        false,
        &profile(true),
    )
    .expect("anthropic");
    assert!(
        anthropic.get("prompt_cache_key").is_none(),
        "an OpenAI cache key is not an Anthropic field: {anthropic}"
    );
}

#[test]
fn the_estimate_ignores_base64_image_payloads() {
    let body = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "what is this?"},
            {"type": "image", "source": {
                "type": "base64", "media_type": "image/png", "data": "A".repeat(1_000_000)
            }}
        ]}]
    });
    let out = encode_anthropic(&body, true);
    assert_eq!(
        marker_count(&out),
        0,
        "a 1 MB image is not 250k tokens: {out}"
    );
}

#[test]
fn the_cap_holds_across_random_client_marker_placements() {
    for client_markers in 0..=4usize {
        let mut body = large_anthropic_request();
        body["tools"] = json!([
            {"type": "web_search_20250305", "name": "a"},
            {"type": "web_search_20250305", "name": "b"},
            {"type": "web_search_20250305", "name": "c"},
            {"type": "web_search_20250305", "name": "d"}
        ]);
        if client_markers > 0 {
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        for i in 1..client_markers {
            body["tools"][i - 1]["cache_control"] = json!({"type": "ephemeral"});
        }
        let out = encode_anthropic(&body, true);
        assert!(
            marker_count(&out) <= cache::MAX_BREAKPOINTS,
            "{client_markers} client markers produced {} total: {out}",
            marker_count(&out)
        );
        assert!(
            marker_count(&out) >= client_markers,
            "client markers are never removed: {out}"
        );
    }
}

#[test]
fn openai_dialects_preserve_prompt_cache_retention_and_anthropic_drops_it() {
    let chat_body = json!({
        "model": "gpt-5",
        "messages": [{"role": "user", "content": "hi"}],
        "prompt_cache_retention": "24h"
    });
    let chat_req = parse_request(Dialect::OpenAiChat, &chat_body).expect("parse chat");
    let responses = build_request_with(Dialect::OpenAiResponses, &chat_req, false, &profile(true))
        .expect("chat -> responses");
    assert_eq!(responses["prompt_cache_retention"], json!("24h"));
    assert!(
        !rrouter_translate::dropped_fields(&chat_req, Dialect::OpenAiResponses)
            .contains(&"prompt_cache_retention".to_string())
    );

    let responses_body = json!({
        "model": "gpt-5",
        "input": "hi",
        "prompt_cache_retention": "in-memory"
    });
    let resp_req = parse_request(Dialect::OpenAiResponses, &responses_body).expect("parse resp");
    let chat = build_request_with(Dialect::OpenAiChat, &resp_req, false, &profile(true))
        .expect("responses -> chat");
    assert_eq!(chat["prompt_cache_retention"], json!("in-memory"));
    assert!(
        !rrouter_translate::dropped_fields(&resp_req, Dialect::OpenAiChat)
            .contains(&"prompt_cache_retention".to_string())
    );

    let anthropic =
        build_request_with(Dialect::AnthropicMessages, &chat_req, false, &profile(true))
            .expect("chat -> anthropic");
    assert!(anthropic.get("prompt_cache_retention").is_none());
    assert!(
        rrouter_translate::dropped_fields(&chat_req, Dialect::AnthropicMessages)
            .contains(&"prompt_cache_retention".to_string())
    );
}
