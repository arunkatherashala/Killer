#![no_main]
//! cargo fuzz run http_request  (entry point: killer_native::fuzz_targets::http_request)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::http_request(data);
});
