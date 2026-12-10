use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use proptest::prelude::*;
use rrouter_core::{Dialect, StreamEvent};
use rrouter_translate::StreamDecoder;
use serde_json::json;

const DIALECTS: [Dialect; 5] = [
    Dialect::OpenAiChat,
    Dialect::AnthropicMessages,
    Dialect::OpenAiResponses,
    Dialect::GoogleCodeAssist,
    Dialect::QoderAgent,
];

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            note_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(layout.size())));
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn note_alloc(size: usize) {
    let _ = LIVE.try_with(|live| {
        let now = live.get() + size;
        live.set(now);
        let _ = PEAK.try_with(|peak| {
            if now > peak.get() {
                peak.set(now);
            }
        });
    });
}

fn measure<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|peak| peak.set(base));
    let out = f();
    (out, PEAK.with(Cell::get).saturating_sub(base))
}

fn decode(dialect: Dialect, input: &[u8], cuts: &[usize]) -> (Vec<StreamEvent>, Option<String>) {
    let mut decoder = StreamDecoder::new(dialect, "m");
    let mut out = Vec::new();
    let mut cuts = cuts.to_vec();
    cuts.push(input.len());
    cuts.retain(|c| *c <= input.len());
    cuts.sort_unstable();
    let mut start = 0;
    for cut in cuts {
        match decoder.push(&input[start..cut]) {
            Ok(more) => out.extend(more),
            Err(e) => return (out, Some(e.to_string())),
        }
        start = cut;
    }
    match decoder.finish() {
        Ok(more) => out.extend(more),
        Err(e) => return (out, Some(e.to_string())),
    }
    (out, None)
}

fn split_any(len: usize) -> impl Strategy<Value = Vec<usize>> {
    proptest::collection::vec(0..=len, 0..12)
}

fn fragment() -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..24).prop_map(String::from_iter)
}

fn stream_of<S: Strategy<Value = String> + 'static>(frame: S) -> impl Strategy<Value = String> {
    proptest::collection::vec(frame, 0..8).prop_map(|frames| frames.concat())
}

fn openai_stream() -> impl Strategy<Value = String> {
    stream_of((fragment(), any::<u32>(), any::<bool>()).prop_map(
        |(text, index, tool)| {
            let mut frame = if tool {
                format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"tool_calls": [{"index": index, "id": "a", "function": {"name": "f", "arguments": "{}"}}]}}]})
                )
            } else {
                format!(
                    "data: {}\n\n",
                    json!({"id": "c1", "choices": [{"delta": {"content": text}}]})
                )
            };
            if index % 7 == 0 {
                frame.push_str("data: [DONE]\n\n");
            }
            frame
        },
    ))
}

fn anthropic_stream() -> impl Strategy<Value = String> {
    stream_of((fragment(), any::<u32>(), 0u8..6).prop_map(
        |(text, index, kind)| match kind {
            0 => format!(
                "event: message_start\ndata: {}\n\n",
                json!({"type": "message_start", "message": {"id": "m1", "model": "c", "usage": {"input_tokens": 1}}})
            ),
            1 => format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}})
            ),
            2 => format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": text}})
            ),
            3 => format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({"type": "content_block_start", "index": index, "content_block": {"type": "thinking", "thinking": "", "signature": ""}})
            ),
            4 => format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({"type": "content_block_delta", "index": index, "delta": {"type": "signature_delta", "signature": text}})
            ),
            _ => format!(
                "event: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
                json!({"type": "message_stop"})
            ),
        },
    ))
}

fn responses_stream() -> impl Strategy<Value = String> {
    stream_of((fragment(), 0u8..5).prop_map(|(text, kind)| match kind {
        0 => format!(
            "event: response.created\ndata: {}\n\n",
            json!({"type": "response.created", "response": {"id": "r1", "model": "m"}})
        ),
        1 => format!(
            "event: response.output_text.delta\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "delta": text})
        ),
        2 => format!(
            "event: response.output_item.added\ndata: {}\n\n",
            json!({"type": "response.output_item.added", "item": {"type": "function_call", "id": "i1", "call_id": "c1", "name": "f"}})
        ),
        3 => format!(
            "event: response.function_call_arguments.delta\ndata: {}\n\n",
            json!({"type": "response.function_call_arguments.delta", "item_id": "i1", "delta": text})
        ),
        _ => format!(
            "event: response.completed\ndata: {}\n\n",
            json!({"type": "response.completed", "response": {"usage": {"input_tokens": 1, "output_tokens": 2}}})
        ),
    }))
}

fn cca_stream() -> impl Strategy<Value = String> {
    stream_of((fragment(), any::<bool>()).prop_map(|(text, done)| {
        let mut candidate = json!({"content": {"parts": [{"text": text}]}});
        if done {
            candidate["finishReason"] = json!("STOP");
        }
        format!(
            "data: {}\n\n",
            json!({"response": {"candidates": [candidate]}})
        )
    }))
}

fn qoder_stream() -> impl Strategy<Value = String> {
    stream_of((fragment(), any::<bool>()).prop_map(|(text, done)| {
        let mut frame = format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"content": text}}]})
        );
        if done {
            frame.push_str("data: [DONE]\n\n");
        }
        frame
    }))
}

macro_rules! invariance_test {
    ($name:ident, $dialect:expr, $stream:ident) => {
        proptest! {
            #[test]
            fn $name(
                stream in $stream(),
                cuts in split_any(4096),
            ) {
                let whole = decode($dialect, stream.as_bytes(), &[]);
                let split = decode($dialect, stream.as_bytes(), &cuts);
                prop_assert_eq!(whole, split, "{}", $dialect);
            }
        }
    };
}

invariance_test!(
    openai_output_is_invariant_to_chunking,
    Dialect::OpenAiChat,
    openai_stream
);
invariance_test!(
    anthropic_output_is_invariant_to_chunking,
    Dialect::AnthropicMessages,
    anthropic_stream
);
invariance_test!(
    responses_output_is_invariant_to_chunking,
    Dialect::OpenAiResponses,
    responses_stream
);
invariance_test!(
    cca_output_is_invariant_to_chunking,
    Dialect::GoogleCodeAssist,
    cca_stream
);
invariance_test!(
    qoder_output_is_invariant_to_chunking,
    Dialect::QoderAgent,
    qoder_stream
);

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn arbitrary_bytes_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..2048),
        cuts in split_any(2048),
    ) {
        for dialect in DIALECTS {
            let _ = decode(dialect, &bytes, &cuts);
        }
    }

    #[test]
    fn arbitrary_bytes_are_chunking_invariant(
        bytes in proptest::collection::vec(any::<u8>(), 0..1024),
        cuts in split_any(1024),
    ) {
        for dialect in DIALECTS {
            let whole = decode(dialect, &bytes, &[]);
            let split = decode(dialect, &bytes, &cuts);
            prop_assert_eq!(whole, split, "{}", dialect);
        }
    }

    #[test]
    fn decoding_never_allocates_beyond_the_input_budget(
        bytes in proptest::collection::vec(any::<u8>(), 0..1024),
    ) {
        for dialect in DIALECTS {
            let ((), peak) = measure(|| {
                let _ = decode(dialect, &bytes, &[]);
            });
            prop_assert!(peak < 1 << 20, "{}: {peak} bytes", dialect);
        }
    }
}

#[test]
fn a_huge_stream_index_is_rejected_without_a_large_allocation() {
    let cases = [
        (
            Dialect::OpenAiChat,
            format!(
                "data: {}\n\n",
                json!({"choices": [{"delta": {"tool_calls": [{"index": u32::MAX, "id": "a", "function": {"name": "f", "arguments": "{}"}}]}}]})
            ),
        ),
        (
            Dialect::AnthropicMessages,
            format!(
                "event: content_block_start\ndata: {}\n\n",
                json!({"type": "content_block_start", "index": u32::MAX, "content_block": {"type": "text", "text": ""}})
            ),
        ),
    ];
    for (dialect, input) in cases {
        let ((failed, events), peak) = measure(|| {
            let mut decoder = StreamDecoder::new(dialect, "m");
            let mut count = 0usize;
            let rejected = match decoder.push(input.as_bytes()) {
                Ok(events) => {
                    count += events.len();
                    false
                }
                Err(_) => true,
            };
            let rejected = rejected
                || match decoder.finish() {
                    Ok(events) => {
                        count += events.len();
                        false
                    }
                    Err(_) => true,
                };
            (rejected, count)
        });
        assert!(failed, "{dialect}: huge index must fail");
        assert!(events <= 2, "{dialect}: {events} events");
        assert!(peak < 256 * 1024, "{dialect}: {peak} bytes");
    }
}
