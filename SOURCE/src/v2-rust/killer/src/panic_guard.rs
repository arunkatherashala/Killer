//! Panic boundaries: a Rust panic caused by a script becomes a Killer runtime error instead of ending the process.
//!
//! The release profile unwinds (`panic = "unwind"` in `Cargo.toml`), so [`catch`] works in every build. It is used
//! where a script's work starts and ends:
//! * the interpreter loop (`VirtualMachine::run_loop_from`): a panic in a builtin or an instruction becomes a
//!   runtime error at that instruction, so the script's `try`/`catch` can catch it and the VM unwinds to the
//!   handler exactly as for any other error (stacks, frames and scopes are cut back to where the `try` began);
//! * `run_killer_source` (compile + run: `killer run`, the `killer-native` binary, legacy `killer test` files),
//!   the REPLs (compile), `killer test` runs, `eval`/`exec`, each HTTP `serve` request, each LSP and DAP request
//!   and each killer-mcp tool call;
//! * the HTTP server's own threads (`http_serve.rs`): each accepted connection in the accept loop, each connection
//!   on a reader thread (the metrics and health endpoints are answered there) and on the rejecter thread. A panic
//!   there is logged and drops that one connection; the thread goes on serving the next one;
//! * the Win32 window procedures (`gui_native.rs`, `killer_ui/window_win32.rs`), through [`window_proc`]: a panic
//!   must never unwind across an `extern "system"` boundary (Rust would abort the process there), so the message
//!   gets `DefWindowProcW`'s answer instead.
//!
//! The error text is `internal error: <panic message> (panicked at <file>:<line>:<col>)`; uncaught, the usual
//! script location is added. While a guard is active on a thread, the process panic hook records the message and
//! the location for the guard instead of printing them, so the user sees them once, inside the Killer error. With
//! `RUST_BACKTRACE` set (and not `0`) the standard report with its backtrace is printed as well. Panics outside a
//! guard (another thread, code that is not running a script) go to the previous hook as before.
//!
//! Machine code made by the JIT never calls back into Rust: compiled functions call only other compiled functions
//! and compiled loops are leaves (see `jit_fn.rs`, `jit_x86.rs`). So no Rust frame ever runs above a JIT frame and no
//! panic can unwind through generated code.
//!
//! Test hook: in debug builds `KILLER_TEST_PANIC_AT=<site>` makes the named site panic on purpose (see
//! [`test_panic_at`]). Sites are builtin names (`upper`, `len`, ...) and `lsp:<method>`, `dap:<command>`,
//! `mcp:<tool>`, `http:accept`, `http:reader`, `http:reject`, `http:metrics`, `http:health` and `gui:wnd_proc`.
//! With `KILLER_TEST_PANIC_TIMES=<n>` only the first `n` hits panic (to show that a server keeps working
//! afterwards). Release builds compile the hook to nothing, so users cannot trigger it.

use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};

thread_local! {
    /// How many [`catch`] calls are active on this thread.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Message and location of the last panic caught under a guard on this thread (set by the hook).
    static LAST: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

fn backtrace_requested() -> bool {
    std::env::var_os("RUST_BACKTRACE").map_or(false, |v| !v.is_empty() && v != "0")
}

fn install_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !DEPTH.try_with(|d| d.get() > 0).unwrap_or(false) {
                return previous(info);
            }
            let msg = payload_text(info.payload());
            let text = match info.location() {
                Some(l) => format!("{} (panicked at {}:{}:{})", msg, l.file(), l.line(), l.column()),
                None => msg,
            };
            let _ = LAST.try_with(|c| {
                if let Ok(mut c) = c.try_borrow_mut() {
                    *c = Some(text);
                }
            });
            if backtrace_requested() {
                previous(info);
            }
        }));
    });
}

/// Run `f`; a panic inside it is returned as `Err("internal error: <message> (panicked at <location>)")`.
///
/// `f` is treated as unwind safe: the caller must reset or drop whatever `f` was changing when it returns `Err`.
pub fn catch<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    install_hook();
    DEPTH.with(|d| d.set(d.get() + 1));
    let r = catch_unwind(AssertUnwindSafe(f));
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    r.map_err(|payload| {
        let recorded = LAST.with(|c| c.borrow_mut().take());
        let text = recorded.unwrap_or_else(|| payload_text(&*payload));
        // drop the payload here, inside no guard: a payload whose destructor panics would abort either way
        drop(payload);
        format!("internal error: {}", text)
    })
}

/// [`catch`] with the panic as a Killer runtime error.
pub fn catch_vm<R>(f: impl FnOnce() -> R) -> Result<R, crate::error::VmError> {
    catch(f).map_err(crate::error::VmError::runtime_error)
}

/// Run the body of a window procedure; a panic in it returns `fallback()` (the window procedure passes
/// `DefWindowProcW` with its own arguments) instead of unwinding across the `extern "system"` boundary.
/// The panic is reported on stderr (a write error is ignored: nothing here may panic again).
pub fn window_proc<R>(body: impl FnOnce() -> R, fallback: impl FnOnce() -> R) -> R {
    match catch(body) {
        Ok(r) => r,
        Err(message) => {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "killer: window procedure: {}; the message got the default handling",
                message
            );
            fallback()
        }
    }
}

/// Debug builds: whether a matching test site fires (`KILLER_TEST_PANIC_TIMES` limits how often).
#[cfg(debug_assertions)]
fn test_panic_fires() -> bool {
    static TIMES: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    static FIRED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    match TIMES.get_or_init(|| {
        std::env::var("KILLER_TEST_PANIC_TIMES")
            .ok()
            .and_then(|s| s.trim().parse().ok())
    }) {
        None => true,
        Some(n) => FIRED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < *n,
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
fn test_panic_fires() -> bool {
    false
}

/// The site named by `KILLER_TEST_PANIC_AT` (debug builds; read once per process), else `None`.
#[cfg(debug_assertions)]
pub fn test_panic_site() -> Option<&'static str> {
    static WANT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    WANT.get_or_init(|| std::env::var("KILLER_TEST_PANIC_AT").ok().filter(|s| !s.is_empty()))
        .as_deref()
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
        if want == site && test_panic_fires() {
            std::panic::panic_any(format!("KILLER_TEST_PANIC_AT test hook at {}", site));
        }
    }
}

/// [`test_panic_at`] for the site `<area>:<name>` (`lsp:hover`), without building the string in release builds.
#[inline(always)]
pub fn test_panic_in(area: &str, name: &str) {
    if let Some(want) = test_panic_site() {
        if want.strip_prefix(area).and_then(|r| r.strip_prefix(':')) == Some(name) && test_panic_fires() {
            std::panic::panic_any(format!("KILLER_TEST_PANIC_AT test hook at {}", want));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for a Win32 window procedure: same ABI, same wrapper. Without the wrapper the panic would
    /// reach the `extern "system"` boundary and abort the whole test process.
    extern "system" fn fake_wnd_proc(msg: u32, w: usize) -> isize {
        window_proc(
            || {
                if msg == 0x0F {
                    panic!("boom in WM_PAINT");
                }
                w as isize * 2
            },
            || -1,
        )
    }

    #[test]
    fn window_proc_returns_the_fallback_on_a_panic_and_the_body_otherwise() {
        assert_eq!(fake_wnd_proc(0x0F, 21), -1);
        assert_eq!(fake_wnd_proc(0x10, 21), 42);
        // the panic left nothing behind: the next panicking message is caught the same way
        assert_eq!(fake_wnd_proc(0x0F, 1), -1);
        assert_eq!(window_proc(|| 7, || 0), 7);
    }

    #[test]
    fn catch_reports_the_message_and_location() {
        let e = catch(|| -> u8 { panic!("site x") }).unwrap_err();
        assert!(e.starts_with("internal error: site x (panicked at "), "{}", e);
    }
}
