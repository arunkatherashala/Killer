#![no_main]
//! cargo fuzz run lexer  (entry point: killer_native::fuzz_targets::lexer)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::lexer(data);
});
