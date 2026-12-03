#![no_main]
//! cargo fuzz run kore  (entry point: killer_native::fuzz_targets::kore)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::kore(data);
});
