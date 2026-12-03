#![no_main]
//! cargo fuzz run jwt  (entry point: killer_native::fuzz_targets::jwt)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::jwt(data);
});
