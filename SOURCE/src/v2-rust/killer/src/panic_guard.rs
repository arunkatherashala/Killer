//! Panic boundaries: a Rust panic caused by a script becomes a Killer runtime error instead of ending the process.
//!
//! Test hook: in debug builds `KILLER_TEST_PANIC_AT=<site>` makes the named site panic on purpose (see
//! [`test_panic_at`]). Sites are builtin names (`upper`, `len`, ...) and `lsp:<method>`, `dap:<command>`,
//! `mcp:<tool>`. Release builds compile the hook to nothing, so users cannot trigger it.

/// The site named by `KILLER_TEST_PANIC_AT` (debug builds; read once per process), else `None`.
#[cfg(debug_assertions)]
pub fn test_panic_site() -> Option<&'static str> {
    static WANT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    WANT.get_or_init(|| std::env::var("KILLER_TEST_PANIC_AT").ok().filter(|s| !s.is_empty())).as_deref()
}

#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn test_panic_site() -> Option<&'static str> {
    None
}

/// Debug builds: panic (a real Rust panic) when `KILLER_TEST_PANIC_AT` names `site`. Release: nothing.
#[inline(always)]
pub fn test_panic_at(site: &str) {
    if let Some(want) = test_panic_site() {
        if want == site {
            std::panic::panic_any(format!("KILLER_TEST_PANIC_AT test hook at {}", site));
        }
    }
}

/// [`test_panic_at`] for the site `<area>:<name>` (`lsp:hover`), without building the string in release builds.
#[inline(always)]
pub fn test_panic_in(area: &str, name: &str) {
    if let Some(want) = test_panic_site() {
        if want.strip_prefix(area).and_then(|r| r.strip_prefix(':')) == Some(name) {
            std::panic::panic_any(format!("KILLER_TEST_PANIC_AT test hook at {}", want));
        }
    }
}
