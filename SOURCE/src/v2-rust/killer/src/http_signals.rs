//! Graceful shutdown of `serve` on SIGTERM / SIGINT (Unix) and on CTRL_C / CTRL_BREAK / CTRL_CLOSE (Windows
//! console control events), without any crate apart from `libc` on Unix.
//!
//! While at least one `serve` runs with `handle_signals` on (the default), [`install`] has replaced the
//! process's handlers. The first event does exactly what `server_stop()` does (it sets the same flag): the
//! server stops accepting, queued connections get `503`, `/readyz` answers `503` and `serve` waits up to
//! `drain_timeout` for handlers still running, then returns and the script goes on (and exits `0` when it
//! ends). A second event ends the process at once: exit status `128 + signal` on Unix (143 for SIGTERM, 130
//! for SIGINT), `STATUS_CONTROL_C_EXIT` (0xC000013A) on Windows. When the last such `serve` returns the
//! previous handlers are put back.
//!
//! * Unix: `sigaction` with `SA_RESTART`. The handler only bumps an atomic counter and stores the stop
//!   flag (both lock-free atomics, async-signal-safe), or calls `_exit` on the second signal. The accept
//!   loop's watchdog sees the flag within about 20 ms, so no self-pipe is needed. A signal that was
//!   ignored before (`SIG_IGN`, for example SIGINT under `nohup`) stays ignored.
//! * Windows: `SetConsoleCtrlHandler` (kernel32). The system runs the handler on a thread of its own.
//!   For CTRL_CLOSE (the console window is closed) Windows ends the process as soon as the handler
//!   returns (and after about 5 s in any case), so the handler waits there until `serve` has returned.
//!   Logoff and shutdown events are left to the default handling.
//!
//! Test hook (debug builds only): with `KILLER_TEST_SIGNAL_FILE=<path>`, a thread polls for that file
//! while the handlers are installed; when it appears it is removed and the installed handler function is
//! called directly with the event the file names (`TERM`, `INT`, `BREAK`, `CLOSE`; anything else is the
//! platform's default: SIGTERM / CTRL_BREAK). Tests use it where a real event cannot be sent reliably
//! (a Windows console control event needs a shared console).

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Events received since the handlers were installed.
static RECEIVED: AtomicUsize = AtomicUsize::new(0);
/// `serve` calls that hold a [`SignalGuard`] (the Mutex orders install and restore).
static USERS: Mutex<usize> = Mutex::new(0);
/// The same count, readable without a lock (from the Windows handler thread).
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// The shared path of every handler: the first event stops the server like `server_stop()`, any later one
/// asks for an immediate exit (the return value). Only lock-free atomic operations: async-signal-safe.
fn on_event() -> bool {
    if RECEIVED.fetch_add(1, Ordering::SeqCst) > 0 {
        return true;
    }
    crate::http_serve::request_stop();
    false
}

/// True when a signal or console event arrived since the handlers were installed.
pub fn received() -> bool {
    RECEIVED.load(Ordering::SeqCst) > 0
}

/// Keeps the handlers installed; dropping the last guard restores the previous handlers.
pub struct SignalGuard(());

/// Install the handlers (if no other `serve` has them installed already) for as long as the guard lives.
pub fn install() -> SignalGuard {
    let mut users = USERS.lock().unwrap_or_else(|p| p.into_inner());
    if *users == 0 {
        RECEIVED.store(0, Ordering::SeqCst);
        ACTIVE.store(1, Ordering::SeqCst);
        sys::install();
        #[cfg(debug_assertions)]
        test_trigger::start();
    }
    *users += 1;
    SignalGuard(())
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        let mut users = USERS.lock().unwrap_or_else(|p| p.into_inner());
        *users = users.saturating_sub(1);
        if *users == 0 {
            sys::restore();
            ACTIVE.store(0, Ordering::SeqCst);
        }
    }
}

#[cfg(unix)]
mod sys {
    use std::sync::Mutex;

    /// The handlers that were installed before ours, put back by [`restore`].
    static PREVIOUS: Mutex<Vec<(libc::c_int, libc::sigaction)>> = Mutex::new(Vec::new());

    pub(super) extern "C" fn on_signal(sig: libc::c_int) {
        if super::on_event() {
            // SAFETY: `_exit` is async-signal-safe; it ends the process without running anything else.
            unsafe { libc::_exit(128 + sig) }
        }
    }

    pub(super) fn install() {
        let mut prev = PREVIOUS.lock().unwrap_or_else(|p| p.into_inner());
        for sig in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: `sigaction` is a plain C struct for which all-zero is a valid value; every field the
            // kernel reads is set below.
            let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
            new.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            new.sa_flags = libc::SA_RESTART;
            // SAFETY: both pointers refer to live, writable `sigaction` values owned by this frame.
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            unsafe {
                libc::sigemptyset(&mut new.sa_mask);
                if libc::sigaction(sig, &new, &mut old) != 0 {
                    continue;
                }
            }
            if old.sa_sigaction == libc::SIG_IGN {
                // ignored before (nohup, a background job): keep it ignored
                // SAFETY: `old` is the action the kernel just returned for `sig`.
                unsafe { libc::sigaction(sig, &old, std::ptr::null_mut()) };
                continue;
            }
            prev.push((sig, old));
        }
    }

    pub(super) fn restore() {
        let mut prev = PREVIOUS.lock().unwrap_or_else(|p| p.into_inner());
        for (sig, old) in prev.drain(..) {
            // SAFETY: `old` is the action the kernel returned for `sig` when ours was installed.
            unsafe { libc::sigaction(sig, &old, std::ptr::null_mut()) };
        }
    }

    /// Debug test hook: run the installed handler as the kernel would for `event`.
    #[cfg(debug_assertions)]
    pub(super) fn simulate(event: &str) {
        on_signal(if event == "INT" { libc::SIGINT } else { libc::SIGTERM });
    }
}

#[cfg(windows)]
mod sys {
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    const CTRL_CLOSE_EVENT: u32 = 2;
    /// `STATUS_CONTROL_C_EXIT`: the exit code Windows itself uses for a process ended by Ctrl+C.
    const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;

    type HandlerRoutine = extern "system" fn(u32) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<HandlerRoutine>, add: i32) -> i32;
        fn ExitProcess(code: u32) -> !;
    }

    /// Called by the system on a thread of its own. It never panics (only atomics and `sleep`), so nothing
    /// can unwind across this `extern "system"` boundary.
    pub(super) extern "system" fn on_ctrl(event: u32) -> i32 {
        match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT => {
                if super::on_event() {
                    // SAFETY: ends the process; nothing returns here.
                    unsafe { ExitProcess(STATUS_CONTROL_C_EXIT) }
                }
                if event == CTRL_CLOSE_EVENT {
                    // the process ends when this returns: give `serve` its drain first (Windows allows
                    // about 5 s; it ends the process itself after that)
                    while super::ACTIVE.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                1
            }
            // logoff / shutdown: the default handling
            _ => 0,
        }
    }

    pub(super) fn install() {
        // SAFETY: `on_ctrl` is a valid HandlerRoutine for the life of the process (a plain function).
        unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
    }

    pub(super) fn restore() {
        // SAFETY: removes the routine added by `install`; the handlers registered before it are untouched.
        unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 0) };
    }

    /// Debug test hook: run the installed handler as the system would for `event`.
    #[cfg(debug_assertions)]
    pub(super) fn simulate(event: &str) {
        let code = match event {
            "INT" => CTRL_C_EVENT,
            "CLOSE" => CTRL_CLOSE_EVENT,
            _ => CTRL_BREAK_EVENT,
        };
        // a direct call of our own handler with a valid event code, as the system makes it
        on_ctrl(code);
    }
}

#[cfg(not(any(unix, windows)))]
mod sys {
    pub(super) fn install() {}
    pub(super) fn restore() {}
    #[cfg(debug_assertions)]
    pub(super) fn simulate(_event: &str) {
        if super::on_event() {
            std::process::exit(130);
        }
    }
}

#[cfg(debug_assertions)]
mod test_trigger {
    use std::sync::atomic::{AtomicU64, Ordering};

    static GENERATION: AtomicU64 = AtomicU64::new(0);

    /// Poll `KILLER_TEST_SIGNAL_FILE` while the handlers are installed (one thread per installation).
    pub(super) fn start() {
        let Some(path) = std::env::var_os("KILLER_TEST_SIGNAL_FILE").filter(|p| !p.is_empty()) else {
            return;
        };
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = std::thread::Builder::new()
            .name("killer-test-signal".to_string())
            .spawn(move || {
                while GENERATION.load(Ordering::SeqCst) == generation && super::ACTIVE.load(Ordering::SeqCst) > 0 {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        if std::fs::remove_file(&path).is_ok() {
                            super::sys::simulate(text.trim());
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
    }
}
