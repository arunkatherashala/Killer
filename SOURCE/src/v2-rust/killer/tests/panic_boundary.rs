//! A Rust panic caused by a script is caught at the VM boundaries and becomes a Killer runtime error
//! ("internal error: <panic message> (panicked at <file:line:col>)"): `killer run` and its try/catch, `killer test`,
//! `eval`, HTTP `serve` handlers, the LSP and DAP servers and killer-mcp tool calls all keep going.
//!
//! The panics are forced with the debug-only hook `KILLER_TEST_PANIC_AT=<site>` (`src/panic_guard.rs`): a builtin
//! name, `lsp:<method>`, `dap:<command>` or `mcp:<tool>`. Release builds have no hook, so every test here returns
//! early outside debug builds.
mod common;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const HOOK: &str = "KILLER_TEST_PANIC_AT";
const MARK: &str = "KILLER_TEST_PANIC_AT test hook";

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn script(text: &str, ext: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_panic_boundary_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("prog.{ext}"));
    std::fs::write(&p, text).unwrap();
    p
}

/// `killer <args...>` with the hook set to `site`; returns (exit code, stdout, stderr). Fails after 120 s.
fn killer(args: &[&str], site: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .args(args)
        .env(HOOK, site)
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            panic!("killer {:?} hung", args);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
    let norm = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (o.status.code().unwrap_or(-1), norm(&o.stdout), norm(&o.stderr))
}

#[test]
fn run_reports_a_builtin_panic_as_a_killer_error_that_try_catch_catches() {
    if !cfg!(debug_assertions) {
        return;
    }
    let src = "x = \"abc\"\ntry {\n  y = upper(x)\n  println(\"no error\")\n} catch e {\n  println(\"caught\", contains(str(e), \"internal error: KILLER_TEST_PANIC_AT test hook at upper\"))\n}\nprintln(\"after\")\nz = upper(x)\nprintln(\"unreachable\")\n";
    let p = script(src, "killer");
    let (code, stdout, stderr) = killer(&["run", p.to_str().unwrap()], "upper");
    assert_eq!(stdout.trim(), "caught true\nafter", "stderr: {stderr}");
    // the uncaught second panic: a Killer error (exit 1, not the 101 of a panicking process) with the script line
    assert_eq!(code, 1, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stderr.contains("Error:") && stderr.contains("internal error:") && stderr.contains(MARK),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("prog.killer:9"),
        "the script location is reported: {stderr}"
    );
    // the Rust location is shown once, inside the error, and the default panic report is not printed as well
    assert_eq!(stderr.matches("panicked at").count(), 1, "stderr: {stderr}");
    assert!(
        stderr.contains("(panicked at src") && stderr.contains("panic_guard.rs:"),
        "stderr: {stderr}"
    );
    assert!(
        !stderr.contains("' panicked") && !stderr.contains("RUST_BACKTRACE"),
        "stderr: {stderr}"
    );
}

#[test]
fn eval_returns_an_error_for_a_panic_inside_the_evaluated_code() {
    if !cfg!(debug_assertions) {
        return;
    }
    let src = "try {\n  r = eval(\"upper(\\\"a\\\")\")\n  println(\"no error\", r)\n} catch e {\n  println(\"eval failed\", contains(str(e), \"eval()\"), contains(str(e), \"internal error\"))\n}\nprintln(\"alive\", eval(\"1 + 2\"))\n";
    let p = script(src, "killer");
    let (code, stdout, stderr) = killer(&["run", p.to_str().unwrap()], "upper");
    assert_eq!(stdout.trim(), "eval failed true true\nalive 3", "stderr: {stderr}");
    assert_eq!(code, 0, "stderr: {stderr}");
}

#[test]
fn killer_test_fails_only_the_panicking_test() {
    if !cfg!(debug_assertions) {
        return;
    }
    let src = "test \"first panics\" {\n  upper(\"a\")\n}\ntest \"second still runs\" {\n  assert(1 + 1 == 2)\n}\n";
    let p = script(src, "killer");
    let dir = p.parent().unwrap().join("tests");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("boundary.killer");
    std::fs::rename(&p, &file).unwrap();
    let (code, stdout, stderr) = killer(&["test", file.to_str().unwrap()], "upper");
    assert_eq!(code, 1, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stdout.contains("FAIL") && stdout.contains("first panics"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("ok") && stdout.contains("second still runs"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("internal error") && stdout.contains(MARK),
        "stdout: {stdout}"
    );
}

// ------------------------------------------------------------------------------------------------ HTTP

fn free_port() -> u16 {
    let start = 20000 + (std::process::id() as u16).wrapping_mul(71) % 11000;
    for step in 0..12000u16 {
        let port = 20000 + (start - 20000 + step) % 12000;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in 20000..32000")
}

/// One GET; (status, body). Status 0: no connection or no reply within `timeout_s`.
fn get(port: u16, path: &str, timeout_s: u64) -> (u16, String) {
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else {
        return (0, String::new());
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    if s.write_all(req.as_bytes()).is_err() {
        return (0, String::new());
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text
        .find("\r\n\r\n")
        .map(|i| text[i + 4..].to_string())
        .unwrap_or_default();
    (status, body)
}

#[test]
fn http_handler_panic_answers_500_and_the_worker_keeps_serving() {
    if !cfg!(debug_assertions) {
        return;
    }
    let port = free_port();
    let src = format!(
        "fn h(req) {{\n  if req[\"path\"] == \"/boom\" {{\n    return upper(req[\"path\"])\n  }}\n  return \"ok\"\n}}\nn = serve({port}, h, {{\"workers\": 1, \"max_requests\": 4}})\nprintln(\"served\", n)\n"
    );
    let p = script(&src, "killer");
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&p)
        .env(HOOK, "upper")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while get(port, "/ping", 30).0 != 200 {
        assert!(started.elapsed() < Duration::from_secs(120), "server never came up");
        std::thread::sleep(Duration::from_millis(50));
    }
    let boom = get(port, "/boom", 20);
    let after = get(port, "/after", 20);
    let again = get(port, "/boom", 20);
    let o = {
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        common::proc::wait_output(child, std::time::Duration::from_secs(120))
    };
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(boom.0, 500, "{boom:?}\n{out}");
    assert_eq!(after, (200, "ok".to_string()), "{out}");
    assert_eq!(again.0, 500, "{again:?}\n{out}");
    assert!(out.contains("served 4"), "{out}");
    assert!(out.contains(MARK), "the handler error is logged: {out}");
}

// ------------------------------------------------------------------------------------------------ LSP / DAP / MCP

/// Read framed (`Content-Length`) messages from `out` on a thread.
fn frames(out: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut r = BufReader::new(out);
        loop {
            let mut len = None;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let t = line.trim();
                if t.is_empty() {
                    break;
                }
                if let Some(v) = t.strip_prefix("Content-Length:") {
                    len = v.trim().parse::<usize>().ok();
                }
            }
            let mut buf = vec![0u8; len.unwrap_or(0)];
            if r.read_exact(&mut buf).is_err() || tx.send(String::from_utf8_lossy(&buf).into_owned()).is_err() {
                return;
            }
        }
    });
    rx
}

struct Peer {
    child: std::process::Child,
    rx: mpsc::Receiver<String>,
}

impl Peer {
    fn start(exe: &str, args: &[&str], site: &str) -> Peer {
        let mut child = Command::new(exe)
            .args(args)
            .env(HOOK, site)
            .env_remove("KILLER_MCP_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let rx = frames(child.stdout.take().unwrap());
        Peer { child, rx }
    }
    fn send(&mut self, body: &str) {
        let stdin = self.child.stdin.as_mut().unwrap();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        stdin.flush().unwrap();
    }
    /// The next message containing `needle` (others are skipped); fails after 60 s.
    fn until(&self, needle: &str) -> String {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(60) {
            match self.rx.recv_timeout(Duration::from_secs(60)) {
                Ok(m) if m.contains(needle) => return m,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        panic!("no message with {needle} (the server died or hung)")
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn lsp_answers_a_panicking_request_with_an_error_and_keeps_the_session() {
    if !cfg!(debug_assertions) {
        return;
    }
    let mut c = Peer::start(env!("CARGO_BIN_EXE_killer_lsp"), &[], "lsp:textDocument/hover");
    c.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#);
    c.until("\"id\":1");
    c.send(r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///p.killer","languageId":"killer","version":1,"text":"x = 1\n"}}}"#);
    c.until("publishDiagnostics");
    c.send(r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///p.killer"},"position":{"line":0,"character":0}}}"#);
    let err = c.until("\"id\":2");
    assert!(
        err.contains("\"error\"") && err.contains("internal error") && err.contains(MARK),
        "{err}"
    );
    // the open document survived: completion still answers for it
    c.send(r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///p.killer"},"position":{"line":0,"character":0}}}"#);
    let ok = c.until("\"id\":3");
    assert!(ok.contains("\"result\""), "{ok}");
    c.send(r#"{"jsonrpc":"2.0","id":4,"method":"shutdown"}"#);
    c.until("\"id\":4");
}

#[test]
fn dap_answers_a_panicking_request_with_an_error_and_keeps_the_session() {
    if !cfg!(debug_assertions) {
        return;
    }
    let mut d = Peer::start(env!("CARGO_BIN_EXE_killer_dap"), &[], "dap:threads");
    d.send(r#"{"seq":1,"type":"request","command":"initialize","arguments":{}}"#);
    d.until("\"request_seq\":1");
    d.send(r#"{"seq":2,"type":"request","command":"threads","arguments":{}}"#);
    let err = d.until("\"request_seq\":2");
    assert!(
        err.contains("\"success\":false") && err.contains("internal error") && err.contains(MARK),
        "{err}"
    );
    d.send(r#"{"seq":3,"type":"request","command":"setExceptionBreakpoints","arguments":{"filters":[]}}"#);
    let ok = d.until("\"request_seq\":3");
    assert!(ok.contains("\"success\":true"), "{ok}");
}

#[test]
fn mcp_tool_panic_is_a_tool_error_and_the_server_keeps_running() {
    if !cfg!(debug_assertions) {
        return;
    }
    let mut m = Peer::start(env!("CARGO_BIN_EXE_killer-mcp"), &[], "mcp:killer_version");
    m.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    m.until("\"id\":1");
    m.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"killer_version","arguments":{}}}"#);
    let err = m.until("\"id\":2");
    assert!(
        err.contains("\"isError\":true") && err.contains("internal error") && err.contains(MARK),
        "{err}"
    );
    m.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"killer_compile","arguments":{"source":"x = 1\n"}}}"#);
    let ok = m.until("\"id\":3");
    assert!(ok.contains("\"isError\":false"), "{ok}");
    m.send(r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#);
    m.until("\"id\":4");
}
