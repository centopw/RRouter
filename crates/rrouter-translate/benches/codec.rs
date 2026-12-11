use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};

use rrouter_core::{Dialect, SseCodec};
use rrouter_translate::StreamDecoder;

const TARGET_BYTES: usize = 2048;
const CHUNKS: [usize; 2] = [1, 8192];

fn repeat_to_target(unit: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(TARGET_BYTES + unit.len() * 2);
    while payload.len() < TARGET_BYTES {
        payload.extend_from_slice(unit);
    }
    payload.extend_from_slice(b"data: [DONE]\n\n");
    payload
}

fn sse_payload() -> Vec<u8> {
    repeat_to_target(
        b"event: message\ndata: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\
          \"choices\":[{\"index\":0,\"delta\":{\"content\":\"tok\"}}]}\r\n\r\n",
    )
}

fn chat_payload() -> Vec<u8> {
    repeat_to_target(
        b"data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4.1\",\
          \"choices\":[{\"index\":0,\"delta\":{\"content\":\"tok\"},\"finish_reason\":null}]}\n\n",
    )
}

fn anthropic_payload() -> Vec<u8> {
    repeat_to_target(
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\
          \"delta\":{\"type\":\"text_delta\",\"text\":\"tok\"}}\n\n",
    )
}

fn responses_payload() -> Vec<u8> {
    repeat_to_target(
        b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\
          \"delta\":\"tok\"}\n\n",
    )
}

fn google_payload() -> Vec<u8> {
    repeat_to_target(
        b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"tok\"}]}}]}}\n\n",
    )
}

fn qoder_payload() -> Vec<u8> {
    repeat_to_target(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"tok\"}}]}\n")
}

fn payload_for(dialect: Dialect) -> Vec<u8> {
    match dialect {
        Dialect::OpenAiChat | Dialect::OpenAiEmbeddings => chat_payload(),
        Dialect::AnthropicMessages => anthropic_payload(),
        Dialect::OpenAiResponses => responses_payload(),
        Dialect::GoogleCodeAssist => google_payload(),
        Dialect::QoderAgent => qoder_payload(),
    }
}

fn codec_bench(c: &mut Criterion) {
    let payload = sse_payload();
    let mut group = c.benchmark_group("sse_codec");
    group.throughput(Throughput::Bytes(payload.len() as u64));
    for chunk in CHUNKS {
        group.bench_with_input(BenchmarkId::from_parameter(chunk), &chunk, |b, &chunk| {
            b.iter(|| {
                let mut codec = SseCodec::new();
                let mut frames = 0usize;
                for slice in payload.chunks(chunk) {
                    codec.push(slice);
                    while codec.next_frame().is_some() {
                        frames += 1;
                    }
                }
                while codec.finish().is_some() {
                    frames += 1;
                }
                black_box(frames)
            })
        });
    }
    group.finish();
}

fn decoders_bench(c: &mut Criterion) {
    let dialects = [
        ("openai_chat", Dialect::OpenAiChat),
        ("anthropic", Dialect::AnthropicMessages),
        ("responses", Dialect::OpenAiResponses),
        ("google_cca", Dialect::GoogleCodeAssist),
        ("qoder", Dialect::QoderAgent),
    ];
    let mut group = c.benchmark_group("decoders");
    for (name, dialect) in dialects {
        let payload = payload_for(dialect);
        group.throughput(Throughput::Bytes(payload.len() as u64));
        for chunk in CHUNKS {
            group.bench_with_input(
                BenchmarkId::new(name, chunk),
                &(payload.clone(), chunk),
                |b, (payload, chunk)| {
                    b.iter(|| {
                        let mut decoder = StreamDecoder::new(dialect, "gpt-4.1");
                        let mut events = 0usize;
                        for slice in payload.chunks(*chunk) {
                            if let Ok(batch) = decoder.push(slice) {
                                events += batch.len();
                            }
                        }
                        if let Ok(batch) = decoder.finish() {
                            events += batch.len();
                        }
                        black_box(events)
                    })
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, codec_bench, decoders_bench);
criterion_main!(benches);
