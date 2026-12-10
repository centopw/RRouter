#![no_main]

use libfuzzer_sys::fuzz_target;
use rrouter_core::Dialect;
use rrouter_translate::StreamDecoder;

fuzz_target!(|data: &[u8]| {
    let Some((&step, input)) = data.split_first() else {
        return;
    };
    let step = (step as usize).max(1);
    let mut decoder = StreamDecoder::new(Dialect::AnthropicMessages, "fuzz-model");
    for chunk in input.chunks(step) {
        if decoder.push(chunk).is_err() {
            return;
        }
    }
    let _ = decoder.finish();
});
