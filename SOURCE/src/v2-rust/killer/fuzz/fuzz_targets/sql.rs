#![no_main]
//! cargo fuzz run sql  (entry point: killer_native::fuzz_targets::sql)
use killer_native::fuzz_targets;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // runs on a SCRIPT_STACK thread, like every script
    let t = fuzz_targets::target("sql").expect("target");
    fuzz_targets::run_target(t, data);
});
