#![no_main]
//! cargo fuzz run websocket  (entry point: killer_native::fuzz_targets::websocket)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    fuzz_targets::websocket(data);
});
