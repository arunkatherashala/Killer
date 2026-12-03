#![no_main]
//! cargo fuzz run polyglot  (entry point: killer_native::fuzz_targets::polyglot)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::polyglot(data);
});
