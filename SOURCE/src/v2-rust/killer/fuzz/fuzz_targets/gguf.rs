#![no_main]
//! cargo fuzz run gguf  (entry point: killer_native::fuzz_targets::gguf)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::gguf(data);
});
