#![no_main]

use libfuzzer_sys::fuzz_target;
use rrouter_core::SseCodec;

fuzz_target!(|data: &[u8]| {
    let mut codec = SseCodec::new();
    for cut in data.chunks(1) {
        codec.push(cut);
        while codec.next_frame().is_some() {}
    }
    while codec.finish().is_some() {}
});
