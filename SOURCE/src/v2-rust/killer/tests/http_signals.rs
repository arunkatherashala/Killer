//! Graceful shutdown of `serve` on SIGTERM / SIGINT (Unix) and console control events (Windows).
//!
//! Every test runs a server script in a child `killer` process with a slow request in flight and sends it the
//! event. On Unix the event is a real `kill -TERM` / `kill -INT`. On Windows a console control event needs a
//! console shared with the test process, which a test runner does not always have, so the tests send it
//! through the debug-only hook `KILLER_TEST_SIGNAL_FILE` (`src/http_signals.rs`): the child calls its
//! installed console handler with the event, the same function the system calls. One more Windows test sends
//! a real CTRL_BREAK with `GenerateConsoleCtrlEvent` and skips itself when this process has no console.
//!
//! Ports come from 20000..32000; timeouts are generous (debug builds on loaded machines).
mod common;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn free_port() -> u16 {
    static USED: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut used = USED.lock().unwrap();
    let start = 20000 + (std::process::id() as u16).wrapping_mul(61).wrapping_add(9000) % 11000;
    for step in 0..12000u16 {
        let port = 20000 + (start - 20000 + step) % 12000;
        if used.contains(&port) {
            continue;
        }
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            used.push(port);
            return port;
        }
    }
    panic!("no free port in 20000..32000")
}

/// A file a handler writes when it starts (`file_write("<lit>", "1")` in the script), so a test waits until
/// the handler runs instead of sleeping a fixed time and hoping. Removed on drop.
struct Started(std::path::PathBuf);

impl Started {
    fn new() -> Started {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "killer_started_{}_{}_{}.txt",
            module_path!(),
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_file(&p);
        Started(p)
    }

    /// The path for a Killer string literal (forward slashes, nothing to escape).
    fn lit(&self) -> String {
        self.0.to_string_lossy().replace('\\', "/")
    }

    fn wait(&self) {
        let started = Instant::now();
        while !self.0.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the handler never started ({})",
                self.0.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Server {
    child: Option<Child>,
    script: PathBuf,
    trigger: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(&self.script);
        let _ = std::fs::remove_file(&self.trigger);
    }
}

fn start_with(src: &str, new_group: bool) -> Server {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let script = std::env::temp_dir().join(format!("killer_sig_{}_{}.killer", std::process::id(), n));
    let trigger = std::env::temp_dir().join(format!("killer_sig_{}_{}.trigger", std::process::id(), n));
    let _ = std::fs::remove_file(&trigger);
    std::fs::write(&script, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.arg("run")
        .arg(&script)
        .env("KILLER_TEST_SIGNAL_FILE", &trigger)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    if new_group {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let _ = new_group;
    Server {
        child: Some(cmd.spawn().unwrap()),
        script,
        trigger,
    }
}

fn start(src: &str) -> Server {
    start_with(src, false)
}

impl Server {
    fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// Send `TERM` or `INT`: a real signal on Unix, the test hook on Windows (CTRL_BREAK / CTRL_C).
    fn signal(&self, which: &str) {
        #[cfg(unix)]
        {
            let _ = &self.trigger;
            let st = Command::new("kill")
                .arg(format!("-{}", which))
                .arg(self.pid().to_string())
                .status()
                .unwrap();
            assert!(st.success(), "kill -{} failed", which);
        }
        #[cfg(not(unix))]
        {
            let event = if which == "INT" { "INT" } else { "BREAK" };
            // written in one step under another name, then renamed, so the child never reads half a file
            let tmp = self.trigger.with_extension("tmp");
            std::fs::write(&tmp, event).unwrap();
            std::fs::rename(&tmp, &self.trigger).unwrap();
        }
    }

    /// Wait up to `secs` for the script to exit; returns its status and stdout+stderr (panics on a hang).
    fn finish(mut self, secs: u64) -> (ExitStatus, String) {
        let mut child = self.child.take().unwrap();
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(secs) {
                let _ = child.kill();
                let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
                panic!(
                    "server script did not exit within {} s: {}{}",
                    secs,
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
        (
            o.status,
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    }
}

fn crlf() -> String {
    [13u8 as char, 10u8 as char].iter().collect()
}

/// One GET; returns (status, body). Status 0 means the connection failed or was closed without a reply.
fn get(port: u16, path: &str, timeout_s: u64) -> (u16, String) {
    let mut s = match TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(5)) {
        Ok(s) => s,
        Err(_) => return (0, String::new()),
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let nl = crlf();
    let req = format!("GET {} HTTP/1.1{nl}Host: localhost{nl}Connection: close{nl}{nl}", path);
    if s.write_all(req.as_bytes()).is_err() {
        return (0, String::new());
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let sep = format!("{nl}{nl}");
    let body = text.find(&sep).map(|i| text[i + 4..].to_string()).unwrap_or_default();
    (status, body)
}

fn wait_ready(port: u16) {
    let started = Instant::now();
    loop {
        if get(port, "/ping", 30).0 == 200 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "server never came up on port {}",
            port
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Wait until nothing listens on `port` any more (serve has returned).
fn wait_closed(port: u16, secs: u64) {
    let started = Instant::now();
    while TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).is_ok() {
        assert!(
            started.elapsed() < Duration::from_secs(secs),
            "port {} still open after {} s",
            port,
            secs
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `started` is written when `/slow` begins.
fn slow_server(port: u16, slow_ms: u64, opts: &str, started: &Started) -> String {
    let marker = started.lit();
    format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms({slow_ms})
    return "slow done"
  }}
  return "pong"
}}
n = serve({port}, h, {{"workers": 4{opts}}})
println("served", n)
println("after serve")
"#
    )
}

/// The first signal drains like `server_stop()`: the in-flight request gets its full answer, new connections
/// are refused, and the script goes on after `serve` and exits 0.
fn drains_on(which: &str) {
    let port = free_port();
    let started = Started::new();
    let srv = start(&slow_server(port, 3000, ", \"drain_timeout\": 30", &started));
    wait_ready(port);
    let slow = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    let t = Instant::now();
    srv.signal(which);
    // the server stops accepting: a new request is refused (closed port) or answered 503, never served
    wait_closed(port, 30);
    let after = get(port, "/ping", 10).0;
    assert!(after == 0 || after == 503, "a request after the signal got {}", after);
    assert_eq!(
        slow.join().unwrap(),
        (200, "slow done".to_string()),
        "the in-flight request was cut"
    );
    let (status, out) = srv.finish(60);
    assert!(status.success(), "exit status {:?}: {}", status, out);
    assert!(out.contains("served 2"), "{}", out);
    assert!(out.contains("after serve"), "{}", out);
    assert!(out.contains("shutdown signal received"), "{}", out);
    // well within the 30 s drain_timeout (the slow request needs about 2.2 s more)
    assert!(t.elapsed() < Duration::from_secs(25), "shutdown took {:?}", t.elapsed());
}

#[test]
fn sigterm_drains_the_in_flight_request_and_exits_zero() {
    drains_on("TERM");
}

#[test]
fn sigint_drains_the_in_flight_request_and_exits_zero() {
    drains_on("INT");
}

#[test]
fn a_second_signal_exits_at_once() {
    let port = free_port();
    let started = Started::new();
    let srv = start(&slow_server(port, 60000, ", \"drain_timeout\": 90", &started));
    wait_ready(port);
    let _stuck = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    srv.signal("TERM");
    wait_closed(port, 30);
    let t = Instant::now();
    srv.signal("TERM");
    let (status, out) = srv.finish(30);
    // without the second signal serve would wait for the 60 s handler
    assert!(
        t.elapsed() < Duration::from_secs(20),
        "the second signal took {:?}",
        t.elapsed()
    );
    assert!(!status.success(), "a second signal must not exit 0: {}", out);
    assert!(!out.contains("after serve"), "{}", out);
    #[cfg(unix)]
    assert_eq!(status.code(), Some(128 + 15), "{}", out);
    #[cfg(windows)]
    assert_eq!(status.code().map(|c| c as u32), Some(0xC000_013A), "{}", out);
}

#[test]
fn handle_signals_false_installs_nothing() {
    let port = free_port();
    let started = Started::new();
    let srv = start(&slow_server(port, 60000, ", \"handle_signals\": false", &started));
    wait_ready(port);
    srv.signal("TERM");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let (status, out) = srv.finish(30);
        assert_eq!(
            status.signal(),
            Some(15),
            "the default SIGTERM action must end the process: {}",
            out
        );
    }
    #[cfg(not(unix))]
    {
        // nobody consumes the event: the hook thread runs only while handlers are installed
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            srv.trigger.exists(),
            "the event was consumed although handle_signals is false"
        );
        assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    }
}

#[test]
fn the_previous_handlers_are_back_after_serve_returns() {
    let port = free_port();
    let srv = start(&format!(
        r#"fn h(req) {{
  return "pong"
}}
n = serve({port}, h, {{"workers": 2, "max_requests": 1}})
println("served", n)
sleep_ms(60000)
println("slept")
"#
    ));
    wait_ready(port);
    wait_closed(port, 60);
    srv.signal("TERM");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let (status, out) = srv.finish(30);
        assert_eq!(
            status.signal(),
            Some(15),
            "SIGTERM after serve must take the default action again: {}",
            out
        );
        assert!(!out.contains("slept"), "{}", out);
    }
    #[cfg(not(unix))]
    {
        std::thread::sleep(Duration::from_millis(1500));
        assert!(srv.trigger.exists(), "the event was handled after serve returned");
    }
}

#[test]
fn one_worker_drains_on_a_signal_too() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(3000)
    return "slow done"
  }}
  return "pong"
}}
n = serve({port}, h, {{"workers": 1}})
println("served", n)
"#
    ));
    wait_ready(port);
    let slow = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    srv.signal("TERM");
    assert_eq!(slow.join().unwrap(), (200, "slow done".to_string()));
    let (status, out) = srv.finish(60);
    assert!(status.success(), "exit status {:?}: {}", status, out);
    assert!(out.contains("served 2"), "{}", out);
}

#[test]
fn handle_signals_must_be_a_bool() {
    let srv = start(
        "try {\n  serve(0, fn(r) { return 1 }, {\"handle_signals\": 1})\n} catch e {\n  println(\"error:\", e)\n}\n",
    );
    let (status, out) = srv.finish(60);
    assert!(status.success(), "{}", out);
    assert!(out.contains("handle_signals must be true or false"), "{}", out);
}

/// A real CTRL_BREAK through the console. Skipped (with a note) when this process has no console to share.
#[cfg(windows)]
#[test]
fn windows_real_ctrl_break_drains() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
        fn GetConsoleCP() -> u32;
    }
    // SAFETY: plain queries without arguments.
    if unsafe { GetConsoleCP() } == 0 && unsafe { GetConsoleWindow() }.is_null() {
        eprintln!("skipped: this test process has no console, so a console control event cannot be sent");
        return;
    }
    let port = free_port();
    let started = Started::new();
    let srv = start_with(&slow_server(port, 3000, ", \"drain_timeout\": 30", &started), true);
    wait_ready(port);
    let slow = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    // SAFETY: CTRL_BREAK_EVENT (1) to the child's own process group (it was started with
    // CREATE_NEW_PROCESS_GROUP, so its pid is the group id); this process is not in that group.
    if unsafe { GenerateConsoleCtrlEvent(1, srv.pid()) } == 0 {
        eprintln!("skipped: GenerateConsoleCtrlEvent failed (no shared console)");
        return;
    }
    assert_eq!(slow.join().unwrap(), (200, "slow done".to_string()));
    let (status, out) = srv.finish(60);
    assert!(status.success(), "exit status {:?}: {}", status, out);
    assert!(out.contains("served 2"), "{}", out);
}
