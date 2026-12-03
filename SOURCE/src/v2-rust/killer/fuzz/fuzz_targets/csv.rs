#![no_main]
//! cargo fuzz run csv  (entry point: killer_native::fuzz_targets::csv)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::csv(data);
});
