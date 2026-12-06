//! The bounded child-process reader of `tests/common/proc.rs` (used by the server tests): a test must fail in
//! bounded time, not hang, when a server stops printing or when it is gone but a process it started still holds
//! its output pipe open (the TLS helpers of the `openssl` backend do).
mod common;
use common::proc::Proc;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ROLE: &str = "KILLER_PROC_BOUNDED_ROLE";

/// This test binary run as a helper process: `parent` starts a `holder` (inheriting its stdout), prints the holder's
/// pid and exits at once; `holder` sleeps with the pipe open; `quiet` sleeps without printing.
fn helper(role: &str) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["helper_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env(ROLE, role);
    c
}

#[test]
// The `parent` role exits while its `holder` child keeps running: that orphan is what the tests need.
#[allow(clippy::zombie_processes)]
fn helper_entry() {
    match std::env::var(ROLE).as_deref() {
        Ok("parent") => {
            let holder = helper("holder")
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            println!("HOLDER {}", holder.id());
        }
        Ok("holder") | Ok("quiet") => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
}

fn kill_pid(pid: &str) {
    let _ = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/F", "/PID", pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else {
        Command::new("kill")
            .args(["-9", pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    };
}

#[test]
fn finish_returns_when_the_child_exited_although_a_grandchild_holds_the_pipe() {
    let mut p = Proc::spawn(
        helper("parent").stdout(Stdio::piped()).stderr(Stdio::piped()),
        "parent helper",
    );
    let started = Instant::now();
    let (st, out, _) = p.finish(Duration::from_secs(60));
    let took = started.elapsed();
    // the holder was started by this test (through the parent): stop it
    let holder = out
        .split("HOLDER ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .map(str::to_string);
    if let Some(pid) = &holder {
        kill_pid(pid);
    }
    assert!(st.success(), "{out}");
    assert!(holder.is_some(), "the parent's output was lost: {out}");
    // reading to EOF would have waited the holder's 60 s
    assert!(took < Duration::from_secs(30), "finish took {took:?}");
}

#[test]
fn a_missing_line_fails_after_its_deadline_and_kills_the_child() {
    let mut p = Proc::spawn(
        helper("quiet").stdout(Stdio::piped()).stderr(Stdio::piped()),
        "quiet helper",
    );
    let started = Instant::now();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // the test harness prints a header first; then nothing for 60 s
        loop {
            let l = p.line(Duration::from_secs(3));
            assert!(!l.contains("never"), "{l}");
        }
    }));
    let msg = r
        .err()
        .and_then(|e| e.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    assert!(msg.contains("timed out") && msg.contains("killed it"), "{msg}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "took {:?}",
        started.elapsed()
    );
    assert!(p.try_status().is_some(), "the child was killed and reaped");
}

#[test]
fn line_and_exact_split_the_output() {
    let file = std::env::temp_dir().join(format!("killer_proc_bounded_{}.killer", std::process::id()));
    std::fs::write(&file, "println(\"one\")\nprint(\"two\\r\\nabcdef\")\n").unwrap();
    let mut p = Proc::spawn(
        Command::new(env!("CARGO_BIN_EXE_killer"))
            .arg("run")
            .arg(&file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        "killer run",
    );
    assert_eq!(p.line(Duration::from_secs(120)), "one");
    assert_eq!(p.line(Duration::from_secs(60)), "two");
    assert_eq!(p.exact(3, Duration::from_secs(60)), b"abc");
    let (st, rest, err) = p.finish(Duration::from_secs(60));
    let _ = std::fs::remove_file(&file);
    assert!(st.success(), "{err}");
    assert_eq!(rest.trim_end(), "def");
}

/// `finish` returns all of stderr, not just what the reader thread had picked up when the child exited.
#[test]
fn finish_waits_for_the_whole_stderr() {
    for i in 0..5 {
        let file = std::env::temp_dir().join(format!("killer_proc_bounded_err_{}_{i}.killer", std::process::id()));
        std::fs::write(&file, "println(\"out\")\nthrow \"boom-from-the-script\"\n").unwrap();
        let mut p = Proc::spawn(
            Command::new(env!("CARGO_BIN_EXE_killer"))
                .arg("run")
                .arg(&file)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            "killer run",
        );
        let (st, out, err) = p.finish(Duration::from_secs(120));
        let _ = std::fs::remove_file(&file);
        assert!(!st.success(), "{out}{err}");
        assert!(
            out.contains("out") && err.contains("boom-from-the-script"),
            "run {i}: stdout {out:?} stderr {err:?}"
        );
    }
}
