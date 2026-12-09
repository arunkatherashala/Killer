//! Off switches of the #97 speed work (nested_data and closures, see bench/RESULTS.md "#97").
//! Each is read once per process. `KILLER_NO_IC=1` turns the VM-level ones off as well, like the
//! other fast paths.

use std::sync::OnceLock;

fn flag(cell: &'static OnceLock<bool>, name: &str, with_ic: bool) -> bool {
    *cell.get_or_init(|| std::env::var_os(name).is_none() && (!with_ic || crate::vm::fast_ic_enabled()))
}

/// `KILLER_NO_DICT_BUILD=1`: a dict literal of up to 8 pairs is built through a temporary pair
/// vector again (one more allocation and copy per literal) instead of straight into its map.
pub(crate) fn dict_build_direct() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    flag(&ON, "KILLER_NO_DICT_BUILD", true)
}

/// `KILLER_NO_GC_SHALLOW=1`: the cycle collector again puts every container that holds another
/// container into its graph, also one whose contents only hold leaves (it cannot be on a cycle).
pub(crate) fn gc_shallow() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    flag(&ON, "KILLER_NO_GC_SHALLOW", false)
}

/// `KILLER_NO_SLOT_CALLS=1`: `f(x)` with `f` a function in a frame slot copies the function value onto
/// the stack and runs `LoadSlot` / argument reads / `CallDynamic` one by one again, also when the
/// function JIT takes the call (see `slot_call_jit` in vm.rs).
pub(crate) fn slot_calls() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    flag(&ON, "KILLER_NO_SLOT_CALLS", true)
}
