use rrouter_core::{Dialect, Error, FinishReason, StreamEvent};
use rrouter_translate::{StreamDecoder, StreamEncoder};
use serde_json::{json, Value};

fn run(dialect: Dialect, input: &str) -> (Vec<StreamEvent>, Option<Error>) {
    let mut decoder = StreamDecoder::new(dialect, "m");
    let mut events = Vec::new();
    match decoder.push(input.as_bytes()) {
        Ok(more) => events.extend(more),
        Err(e) => return (events, Some(e)),
    }
    match decoder.finish() {
        Ok(more) => events.extend(more),
        Err(e) => return (events, Some(e)),
    }
    (events, None)
}

fn done_reason(events: &[StreamEvent]) -> Option<FinishReason> {
    events.iter().find_map(|e| match e {
        StreamEvent::Done { reason, .. } => Some(*reason),
        _ => None,
    })
}

fn data(v: Value) -> String {
    format!("data: {v}\n\n")
}

fn named(event: &str, v: Value) -> String {
    format!("event: {event}\ndata: {v}\n\n")
}

fn chat_text(text: &str) -> String {
    data(json!({"id": "c1", "choices": [{"delta": {"content": text}}]}))
}

fn is_truncation(e: &Error) -> bool {
    e.to_string().contains("ended before completion")
}

#[test]
fn openai_stream_without_terminal_is_an_error() {
    let (events, err) = run(Dialect::OpenAiChat, &chat_text("hi"));
    let err = err.expect("truncated stream must fail");
    assert!(is_truncation(&err), "{err}");
    assert!(done_reason(&events).is_none());
}

#[test]
fn openai_stream_cut_inside_a_tool_call_is_an_error() {
    let input = data(json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": "a", "function": {"name": "write", "arguments": "{\"path\": \"/etc/"}}
    ]}}]}));
    let (events, err) = run(Dialect::OpenAiChat, &input);
    assert!(err.is_some());
    assert!(done_reason(&events).is_none());
}

#[test]
fn openai_finish_reason_without_done_marker_is_clean() {
    let input = format!(
        "{}{}",
        chat_text("hi"),
        data(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}))
    );
    let (events, err) = run(Dialect::OpenAiChat, &input);
    assert!(err.is_none(), "{err:?}");
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

#[test]
fn openai_done_marker_alone_is_clean() {
    let (events, err) = run(Dialect::OpenAiChat, "data: [DONE]\n\n");
    assert!(err.is_none());
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

#[test]
fn openai_error_frame_mid_stream_surfaces_the_upstream_message() {
    let input = format!(
        "{}{}",
        chat_text("hi"),
        data(json!({"error": {"message": "engine overloaded", "type": "server_error"}}))
    );
    let (events, err) = run(Dialect::OpenAiChat, &input);
    let err = err.expect("error frame must fail the stream");
    assert!(err.to_string().contains("engine overloaded"), "{err}");
    assert!(done_reason(&events).is_none());
}

#[test]
fn openai_string_error_frame_surfaces_too() {
    let (_, err) = run(
        Dialect::OpenAiChat,
        &data(json!({"error": "quota exhausted"})),
    );
    assert!(err.unwrap().to_string().contains("quota exhausted"));
}

#[test]
fn openai_null_error_field_is_ignored() {
    let input = format!(
        "{}data: [DONE]\n\n",
        data(
            json!({"error": null, "choices": [{"delta": {"content": "x"}, "finish_reason": "stop"}]})
        )
    );
    let (events, err) = run(Dialect::OpenAiChat, &input);
    assert!(err.is_none());
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

fn anthropic_stream(with_stop: bool) -> String {
    let mut s = named(
        "message_start",
        json!({"type": "message_start", "message": {"id": "m1", "model": "c", "usage": {"input_tokens": 1}}}),
    );
    s.push_str(&named(
        "content_block_start",
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    ));
    s.push_str(&named(
        "content_block_delta",
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi"}}),
    ));
    if with_stop {
        s.push_str(&named(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
        ));
        s.push_str(&named("message_stop", json!({"type": "message_stop"})));
    }
    s
}

#[test]
fn anthropic_stream_without_message_stop_is_an_error() {
    let (events, err) = run(Dialect::AnthropicMessages, &anthropic_stream(false));
    assert!(is_truncation(&err.expect("truncated")));
    assert!(done_reason(&events).is_none());
}

#[test]
fn anthropic_complete_stream_is_clean() {
    let (events, err) = run(Dialect::AnthropicMessages, &anthropic_stream(true));
    assert!(err.is_none());
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

#[test]
fn anthropic_error_event_surfaces_the_upstream_message() {
    let input = format!(
        "{}{}",
        anthropic_stream(false),
        named(
            "error",
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}})
        )
    );
    let (_, err) = run(Dialect::AnthropicMessages, &input);
    assert!(err.unwrap().to_string().contains("Overloaded"));
}

#[test]
fn responses_failed_event_surfaces_the_message() {
    let input = named(
        "response.failed",
        json!({"type": "response.failed", "response": {"status": "failed", "error": {"code": "server_error", "message": "model crashed"}}}),
    );
    let (events, err) = run(Dialect::OpenAiResponses, &input);
    assert!(err.unwrap().to_string().contains("model crashed"));
    assert!(done_reason(&events).is_none());
}

#[test]
fn responses_error_event_surfaces_the_message() {
    let input = named(
        "error",
        json!({"type": "error", "code": "rate_limit", "message": "slow down"}),
    );
    let (_, err) = run(Dialect::OpenAiResponses, &input);
    assert!(err.unwrap().to_string().contains("slow down"));
}

#[test]
fn responses_truncated_stream_is_an_error() {
    let input = named(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": "hi"}),
    );
    let (_, err) = run(Dialect::OpenAiResponses, &input);
    assert!(is_truncation(&err.expect("truncated")));
}

#[test]
fn responses_completed_and_incomplete_are_clean() {
    for kind in ["response.completed", "response.incomplete"] {
        let input = named(
            kind,
            json!({"type": kind, "response": {"usage": {"input_tokens": 1, "output_tokens": 2}}}),
        );
        let (events, err) = run(Dialect::OpenAiResponses, &input);
        assert!(err.is_none(), "{kind}: {err:?}");
        assert!(done_reason(&events).is_some());
    }
}

#[test]
fn cca_stream_without_finish_reason_is_an_error() {
    let input =
        data(json!({"response": {"candidates": [{"content": {"parts": [{"text": "hi"}]}}]}}));
    let (_, err) = run(Dialect::GoogleCodeAssist, &input);
    assert!(is_truncation(&err.expect("truncated")));
}

#[test]
fn cca_finish_reason_is_clean() {
    let input = data(
        json!({"response": {"candidates": [{"content": {"parts": [{"text": "hi"}]}, "finishReason": "STOP"}]}}),
    );
    let (events, err) = run(Dialect::GoogleCodeAssist, &input);
    assert!(err.is_none());
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

#[test]
fn qoder_stream_without_done_is_an_error() {
    let input = data(json!({"choices": [{"delta": {"content": "hi"}}]}));
    let (_, err) = run(Dialect::QoderAgent, &input);
    assert!(is_truncation(&err.expect("truncated")));
}

#[test]
fn qoder_done_frame_is_clean() {
    let input = format!(
        "{}data: [DONE]\n\n",
        data(json!({"choices": [{"delta": {"content": "hi"}}]}))
    );
    let (events, err) = run(Dialect::QoderAgent, &input);
    assert!(err.is_none(), "{err:?}");
    assert_eq!(done_reason(&events), Some(FinishReason::Stop));
}

fn tool_chunk(index: u64) -> String {
    data(json!({"choices": [{"delta": {"tool_calls": [
        {"index": index, "id": "a", "function": {"name": "x", "arguments": "{}"}}
    ]}}]}))
}

#[test]
fn openai_huge_tool_index_is_rejected() {
    for index in [128u64, 4_000_000_000, 4_294_967_295] {
        let (_, err) = run(Dialect::OpenAiChat, &tool_chunk(index));
        assert!(err.is_some(), "index {index} must be rejected");
    }
}

#[test]
fn openai_index_at_the_cap_minus_one_is_accepted() {
    let (events, err) = run(
        Dialect::OpenAiChat,
        &format!("{}data: [DONE]\n\n", tool_chunk(127)),
    );
    assert!(err.is_none(), "{err:?}");
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::ToolCallStart { .. })));
}

#[test]
fn openai_distinct_calls_beyond_the_cap_are_rejected() {
    let mut input = String::new();
    for i in 0..200 {
        input.push_str(&data(json!({"choices": [{"delta": {"tool_calls": [
            {"id": format!("id{i}"), "function": {"name": "f", "arguments": "{}"}}
        ]}}]})));
    }
    let (_, err) = run(Dialect::OpenAiChat, &input);
    assert!(err.is_some());
}

#[test]
fn anthropic_huge_block_index_is_rejected() {
    for index in [128u64, 4_294_967_295] {
        let input = named(
            "content_block_start",
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
        );
        let (_, err) = run(Dialect::AnthropicMessages, &input);
        assert!(err.is_some(), "index {index} must be rejected");
    }
}

#[test]
fn responses_tool_items_beyond_the_cap_are_rejected() {
    let mut input = String::new();
    for i in 0..200 {
        input.push_str(&named(
            "response.output_item.added",
            json!({"type": "response.output_item.added", "item": {"type": "function_call", "id": format!("i{i}"), "call_id": format!("c{i}"), "name": "f"}}),
        ));
    }
    let (_, err) = run(Dialect::OpenAiResponses, &input);
    assert!(err.is_some());
}

#[test]
fn encoders_tolerate_an_absurd_tool_index() {
    for dialect in [
        Dialect::AnthropicMessages,
        Dialect::OpenAiResponses,
        Dialect::OpenAiChat,
    ] {
        let mut enc = StreamEncoder::new(dialect, "m");
        enc.encode(&StreamEvent::Start {
            id: "i".into(),
            model: "m".into(),
        })
        .unwrap();
        enc.encode(&StreamEvent::ToolCallStart {
            index: u32::MAX,
            id: "a".into(),
            name: "f".into(),
        })
        .unwrap();
        enc.encode(&StreamEvent::ToolCallArgsDelta {
            index: u32::MAX,
            partial_json: "{}".into(),
        })
        .unwrap();
        enc.encode(&StreamEvent::Done {
            reason: FinishReason::ToolCalls,
            usage: None,
        })
        .unwrap();
    }
}

fn starts(events: &[StreamEvent]) -> Vec<(u32, String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallStart { index, id, name } => {
                Some((*index, id.clone(), name.clone()))
            }
            _ => None,
        })
        .collect()
}

fn args(events: &[StreamEvent], want: u32) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } if *index == want => Some(partial_json.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn openai_parallel_calls_without_index_stay_separate() {
    let input = format!(
        "{}{}data: [DONE]\n\n",
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"name": "f", "arguments": "{\"x\":1}"}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "b", "function": {"name": "g", "arguments": "{\"y\":2}"}}]}}]})
        ),
    );
    let (events, err) = run(Dialect::OpenAiChat, &input);
    assert!(err.is_none());
    let s = starts(&events);
    assert_eq!(s.len(), 2, "{s:?}");
    assert_eq!((s[0].1.as_str(), s[0].2.as_str()), ("a", "f"));
    assert_eq!((s[1].1.as_str(), s[1].2.as_str()), ("b", "g"));
    assert_ne!(s[0].0, s[1].0);
    assert_eq!(args(&events, s[0].0), "{\"x\":1}");
    assert_eq!(args(&events, s[1].0), "{\"y\":2}");
}

#[test]
fn openai_indexless_continuation_with_repeated_id_stays_on_one_call() {
    let input = format!(
        "{}{}data: [DONE]\n\n",
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"name": "f", "arguments": "{\"x\":"}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"arguments": "1}"}}]}}]})
        ),
    );
    let (events, _) = run(Dialect::OpenAiChat, &input);
    let s = starts(&events);
    assert_eq!(s.len(), 1);
    assert_eq!(args(&events, s[0].0), "{\"x\":1}");
}

#[test]
fn openai_idless_indexless_fragment_continues_the_latest_call() {
    let input = format!(
        "{}{}{}data: [DONE]\n\n",
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"name": "f", "arguments": "{}"}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"id": "b", "function": {"name": "g", "arguments": "{\"y\":"}}]}}]})
        ),
        data(json!({"choices": [{"delta": {"tool_calls": [{"function": {"arguments": "2}"}}]}}]})),
    );
    let (events, _) = run(Dialect::OpenAiChat, &input);
    let s = starts(&events);
    assert_eq!(s.len(), 2);
    assert_eq!(args(&events, s[1].0), "{\"y\":2}");
}

#[test]
fn openai_calls_sharing_an_index_but_not_an_id_stay_separate() {
    let input = format!(
        "{}{}data: [DONE]\n\n",
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "f", "arguments": "{}"}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "b", "function": {"name": "g", "arguments": "{}"}}]}}]})
        ),
    );
    let (events, _) = run(Dialect::OpenAiChat, &input);
    assert_eq!(starts(&events).len(), 2);
}

#[test]
fn openai_indexed_parallel_calls_still_work() {
    let input = format!(
        "{}{}{}data: [DONE]\n\n",
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "f", "arguments": ""}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "id": "b", "function": {"name": "g", "arguments": ""}}]}}]})
        ),
        data(
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{\"a\":1}"}}, {"index": 1, "function": {"arguments": "{\"b\":2}"}}]}}]})
        ),
    );
    let (events, _) = run(Dialect::OpenAiChat, &input);
    let s = starts(&events);
    assert_eq!(s.len(), 2);
    assert_eq!(args(&events, s[0].0), "{\"a\":1}");
    assert_eq!(args(&events, s[1].0), "{\"b\":2}");
}

fn anthropic_events(blocks: Vec<String>) -> String {
    let mut s = named(
        "message_start",
        json!({"type": "message_start", "message": {"id": "m1", "model": "c", "usage": {"input_tokens": 1}}}),
    );
    for b in blocks {
        s.push_str(&b);
    }
    s.push_str(&named(
        "message_delta",
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
    ));
    s.push_str(&named("message_stop", json!({"type": "message_stop"})));
    s
}

fn block_start(index: u32, block: Value) -> String {
    named(
        "content_block_start",
        json!({"type": "content_block_start", "index": index, "content_block": block}),
    )
}

fn block_delta(index: u32, delta: Value) -> String {
    named(
        "content_block_delta",
        json!({"type": "content_block_delta", "index": index, "delta": delta}),
    )
}

fn block_stop(index: u32) -> String {
    named(
        "content_block_stop",
        json!({"type": "content_block_stop", "index": index}),
    )
}

fn reencode(dialect: Dialect, input: &str) -> Vec<Value> {
    let (events, err) = run(Dialect::AnthropicMessages, input);
    assert!(err.is_none(), "{err:?}");
    let mut enc = StreamEncoder::new(dialect, "m");
    let mut out = String::new();
    for e in &events {
        out.push_str(std::str::from_utf8(&enc.encode(e).unwrap()).unwrap());
    }
    out.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn of_type<'a>(frames: &'a [Value], t: &str) -> Vec<&'a Value> {
    frames.iter().filter(|f| f["type"] == t).collect()
}

#[test]
fn anthropic_thinking_signature_survives_the_round_trip() {
    let input = anthropic_events(vec![
        block_start(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        block_delta(0, json!({"type": "thinking_delta", "thinking": "hmm"})),
        block_delta(
            0,
            json!({"type": "signature_delta", "signature": "sig-abc"}),
        ),
        block_stop(0),
        block_start(1, json!({"type": "text", "text": ""})),
        block_delta(1, json!({"type": "text_delta", "text": "hi"})),
        block_stop(1),
    ]);
    let frames = reencode(Dialect::AnthropicMessages, &input);
    let deltas = of_type(&frames, "content_block_delta");
    let sig = deltas
        .iter()
        .find(|f| f["delta"]["type"] == "signature_delta")
        .expect("signature_delta");
    assert_eq!(sig["delta"]["signature"], "sig-abc");
    assert_eq!(sig["index"], 0);
    let thinking_idx = deltas
        .iter()
        .find(|f| f["delta"]["type"] == "thinking_delta")
        .unwrap()["index"]
        .clone();
    assert_eq!(sig["index"], thinking_idx);
    let text = deltas
        .iter()
        .find(|f| f["delta"]["type"] == "text_delta")
        .unwrap();
    assert_eq!(text["index"], 1);
}

#[test]
fn anthropic_redacted_thinking_survives_the_round_trip() {
    let input = anthropic_events(vec![
        block_start(0, json!({"type": "redacted_thinking", "data": "opaque=="})),
        block_stop(0),
        block_start(1, json!({"type": "text", "text": ""})),
        block_delta(1, json!({"type": "text_delta", "text": "hi"})),
        block_stop(1),
    ]);
    let frames = reencode(Dialect::AnthropicMessages, &input);
    let starts = of_type(&frames, "content_block_start");
    let redacted = starts
        .iter()
        .find(|f| f["content_block"]["type"] == "redacted_thinking")
        .expect("redacted_thinking");
    assert_eq!(redacted["content_block"]["data"], "opaque==");
}

#[test]
fn anthropic_server_tool_blocks_pass_through() {
    let input = anthropic_events(vec![
        block_start(
            0,
            json!({"type": "server_tool_use", "id": "srv_1", "name": "web_search", "input": {}}),
        ),
        block_delta(
            0,
            json!({"type": "input_json_delta", "partial_json": "{\"query\":\"rust\"}"}),
        ),
        block_stop(0),
        block_start(
            1,
            json!({"type": "web_search_tool_result", "tool_use_id": "srv_1", "content": [{"type": "web_search_result", "url": "https://x"}]}),
        ),
        block_stop(1),
        block_start(2, json!({"type": "text", "text": ""})),
        block_delta(2, json!({"type": "text_delta", "text": "answer"})),
        block_stop(2),
    ]);
    let frames = reencode(Dialect::AnthropicMessages, &input);
    let starts = of_type(&frames, "content_block_start");
    let types: Vec<&str> = starts
        .iter()
        .map(|f| f["content_block"]["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["server_tool_use", "web_search_tool_result", "text"]);
    let idx: Vec<u64> = starts
        .iter()
        .map(|f| f["index"].as_u64().unwrap())
        .collect();
    assert_eq!(idx, [0, 1, 2]);
    assert_eq!(starts[1]["content_block"]["content"][0]["url"], "https://x");
    let delta = of_type(&frames, "content_block_delta")
        .into_iter()
        .find(|f| f["delta"]["type"] == "input_json_delta")
        .expect("server tool input delta");
    assert_eq!(delta["index"], 0);
    assert_eq!(delta["delta"]["partial_json"], "{\"query\":\"rust\"}");
    assert_eq!(of_type(&frames, "content_block_stop").len(), 3);
}

#[test]
fn anthropic_only_blocks_are_dropped_for_other_dialects() {
    let input = anthropic_events(vec![
        block_start(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        block_delta(0, json!({"type": "signature_delta", "signature": "sig"})),
        block_stop(0),
        block_start(
            1,
            json!({"type": "server_tool_use", "id": "s", "name": "web_search", "input": {}}),
        ),
        block_stop(1),
        block_start(2, json!({"type": "text", "text": ""})),
        block_delta(2, json!({"type": "text_delta", "text": "hello"})),
        block_stop(2),
    ]);
    for dialect in [Dialect::OpenAiChat, Dialect::OpenAiResponses] {
        let frames = reencode(dialect, &input);
        let text = serde_json::to_string(&frames).unwrap();
        assert!(text.contains("hello"), "{dialect}: {text}");
        assert!(
            !text.contains("server_tool_use") && !text.contains("anthropic_block"),
            "{dialect}: {text}"
        );
    }
}

#[test]
fn events_before_a_failing_frame_survive_the_error() {
    let chunk = format!(
        "{}{}",
        chat_text("hi"),
        data(json!({"error": {"message": "overloaded"}}))
    );
    let single = run(Dialect::OpenAiChat, &chunk);
    let split_at = chat_text("hi").len();
    let mut decoder = StreamDecoder::new(Dialect::OpenAiChat, "m");
    let bytes = chunk.as_bytes();
    let mut events = decoder.push(&bytes[..split_at]).unwrap();
    let tail = decoder.push(&bytes[split_at..]);
    let err = match tail {
        Ok(more) => {
            events.extend(more);
            decoder.finish().unwrap_err()
        }
        Err(e) => e,
    };
    assert!(err.to_string().contains("overloaded"), "{err}");
    assert_eq!(single.0, events);
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::TextDelta(t) if t == "hi")));
    assert!(done_reason(&events).is_none());
}

#[test]
fn the_error_after_events_is_returned_once() {
    let chunk = format!(
        "{}{}",
        chat_text("hi"),
        data(json!({"error": {"message": "overloaded"}}))
    );
    let mut decoder = StreamDecoder::new(Dialect::OpenAiChat, "m");
    let events = decoder.push(chunk.as_bytes()).unwrap();
    assert_eq!(events.len(), 2);
    assert!(decoder.push(b"").is_err());
    assert!(decoder.finish().is_err());
}
