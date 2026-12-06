//! Health probes: `serve(..., {health: true})` answers `/healthz` (liveness) and `/readyz` (readiness)
//! without calling the handler; readiness turns `503` while too many requests wait for a worker or the
//! queue is full (liveness stays `200`), and an optional `health_check` hook decides readiness on a
//! worker.
//!
//! Every server runs in a child process; ports come from 20000..32000; timeouts are generous.
mod common;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn free_port() -> u16 {
    static USED: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut used = USED.lock().unwrap();
    let start = 20000 + (std::process::id() as u16).wrapping_mul(97).wrapping_add(7000) % 11000;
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

/// Connect and send a GET on this thread, read the reply on another. The server accepts connections in the
/// order they were made, so a connection made after this returns is accepted after this one.
fn send_get(port: u16, path: &str, timeout_s: u64) -> std::thread::JoinHandle<(u16, String)> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let nl = crlf();
    s.write_all(format!("GET {} HTTP/1.1{nl}Host: localhost{nl}Connection: close{nl}{nl}", path).as_bytes())
        .expect("send");
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf).to_string();
        let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let sep = format!("{nl}{nl}");
        let body = text.find(&sep).map(|i| text[i + 4..].to_string()).unwrap_or_default();
        (status, body)
    })
}

struct Server {
    child: Option<Child>,
    path: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn script_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "killer_health_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ))
}

fn start(src: &str) -> Server {
    let path = script_path();
    std::fs::write(&path, src).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    Server {
        child: Some(child),
        path,
    }
}

/// Run a script to the end; returns (success, stdout+stderr).
fn run(src: &str) -> (bool, String) {
    let path = script_path();
    std::fs::write(&path, src).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .replace(&crlf(), "\n"),
    )
}

fn crlf() -> String {
    [13u8 as char, 10u8 as char].iter().collect()
}

/// One GET; returns (status, headers (lower-case names), body). Status 0 = no reply.
fn get_full(port: u16, path: &str, timeout_s: u64) -> (u16, Vec<(String, String)>, String) {
    let mut s = match TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(_) => return (0, vec![], String::new()),
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let nl = crlf();
    if s.write_all(format!("GET {} HTTP/1.1{nl}Host: localhost{nl}Connection: close{nl}{nl}", path).as_bytes())
        .is_err()
    {
        return (0, vec![], String::new());
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let sep = format!("{nl}{nl}");
    let (head, body) = match text.find(&sep) {
        Some(i) => (text[..i].to_string(), text[i + 4..].to_string()),
        None => (text.clone(), String::new()),
    };
    let headers = head
        .split(&nl)
        .skip(1)
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    (status, headers, body)
}

fn get(port: u16, path: &str, timeout_s: u64) -> (u16, String) {
    let (s, _, b) = get_full(port, path, timeout_s);
    (s, b)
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

impl Server {
    fn finish(mut self, secs: u64) -> String {
        let mut child = self.child.take().unwrap();
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(secs) {
                let _ = child.kill();
                panic!("server script hung for more than {} s", secs);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .replace(&crlf(), "\n")
        .trim()
        .to_string()
    }
}

#[test]
fn probes_bypass_the_handler_and_do_not_count_as_requests() {
    let port = free_port();
    let srv = start(&format!(
        r#"fn h(req) {{ return "handler " + req["method"] + " " + req["path"] }}
n = serve({port}, h, {{"workers": 2, "health": true, "max_requests": 2}})
println("served", n)
"#
    ));
    let started = Instant::now();
    while get(port, "/healthz", 30).0 != 200 {
        assert!(started.elapsed() < Duration::from_secs(120), "server never came up");
        std::thread::sleep(Duration::from_millis(50));
    }
    for _ in 0..5 {
        let (status, headers, body) = get_full(port, "/healthz", 60);
        assert_eq!((status, body.as_str()), (200, "ok"));
        assert!(headers.iter().any(|(k, v)| k == "cache-control" && v == "no-store"));
        assert_eq!(get(port, "/readyz", 60), (200, "ready".to_string()));
    }
    // a POST to the probe path is an ordinary request for the handler
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let nl = crlf();
    c.write_all(format!("POST /healthz HTTP/1.1{nl}Host: x{nl}Content-Length: 0{nl}{nl}").as_bytes())
        .unwrap();
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert!(out.ends_with("handler POST /healthz"), "{}", out);
    assert_eq!(get(port, "/x", 60), (200, "handler GET /x".to_string()));
    // the probes did not use up max_requests: the POST and /x were the two requests
    assert_eq!(srv.finish(60), "served 2");
}

#[test]
fn readiness_turns_503_while_requests_wait_and_liveness_stays_200() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let _srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(4000)
    return "slow"
  }}
  return "pong"
}}
serve({port}, h, {{"workers": 1, "queue": 4, "ready_queue": 1, "health": true}})
"#
    ));
    wait_ready(port);
    assert_eq!(get(port, "/readyz", 60).0, 200);
    // A takes the only worker, B waits for it: one request queued reaches ready_queue
    let a = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    let b = send_get(port, "/slow", 120);
    // B counts as waiting once a reader has read it; until then a probe still finds nothing queued
    let since = Instant::now();
    let (status, body) = loop {
        let r = get(port, "/readyz", 60);
        if r.0 != 200 || since.elapsed() > Duration::from_secs(30) {
            break r;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status, 503, "{}", body);
    assert!(body.contains("waiting for a worker"), "{}", body);
    assert_eq!(get(port, "/healthz", 60), (200, "ok".to_string()));
    assert_eq!(a.join().unwrap(), (200, "slow".to_string()));
    assert_eq!(b.join().unwrap(), (200, "slow".to_string()));
    // the queue drained: ready again (allow a moment for the last worker to pick up)
    let started = Instant::now();
    loop {
        let r = get(port, "/readyz", 60);
        if r.0 == 200 {
            assert_eq!(r.1, "ready");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "never ready again: {:?}",
            r
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_full_queue_makes_readyz_503_but_healthz_stays_200() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let _srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(5000)
    return "slow"
  }}
  return "pong"
}}
serve({port}, h, {{"workers": 1, "queue": 1, "health": true, "metrics": true}})
"#
    ));
    wait_ready(port);
    let a = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    // B is accepted before every later connection: it takes the queue's only place
    let b = send_get(port, "/b", 120);
    // worker busy and queue full: the accept loop sends every connection to the rejecter
    assert_eq!(get(port, "/readyz", 60).0, 503);
    assert_eq!(get(port, "/healthz", 60), (200, "ok".to_string()));
    assert_eq!(get(port, "/other", 60).0, 503);
    assert_eq!(a.join().unwrap(), (200, "slow".to_string()));
    assert_eq!(b.join().unwrap(), (200, "pong".to_string()));
    assert_eq!(get(port, "/readyz", 60), (200, "ready".to_string()));
    // /readyz and /other were rejected; /healthz was answered and is not counted
    let (_, text) = get(port, "/metrics", 60);
    assert!(
        text.contains(&format!("\nkiller_http_rejected_total{{server=\"{}\"}} 2\n", port)),
        "{}",
        text
    );
}

#[test]
fn the_health_check_hook_decides_readiness() {
    let port = free_port();
    let _srv = start(&format!(
        r#"state = mutex_new(1)
fn h(req) {{
  if req["path"] == "/down" {{
    mutex_set(state, 0)
  }}
  if req["path"] == "/broken" {{
    mutex_set(state, 2)
  }}
  if req["path"] == "/up" {{
    mutex_set(state, 1)
  }}
  return "ok"
}}
fn check() {{
  if mutex_get(state) == 2 {{
    throw "database gone"
  }}
  return mutex_get(state) == 1
}}
serve({port}, h, {{"workers": 2, "health_check": check}})
"#
    ));
    wait_ready(port);
    // health_check alone turns the probes on
    assert_eq!(get(port, "/readyz", 60), (200, "ready".to_string()));
    assert_eq!(get(port, "/down", 60).0, 200);
    assert_eq!(
        get(port, "/readyz", 60),
        (503, "not ready: health_check failed".to_string())
    );
    assert_eq!(get(port, "/healthz", 60), (200, "ok".to_string()));
    assert_eq!(get(port, "/broken", 60).0, 200);
    assert_eq!(get(port, "/readyz", 60).0, 503);
    assert_eq!(get(port, "/up", 60).0, 200);
    assert_eq!(get(port, "/readyz", 60), (200, "ready".to_string()));
}

#[test]
fn bad_health_options_are_errors() {
    let (ok, out) = run("fn h(req) { return \"x\" }\nserve(0, h, {\"health\": \"yes\"})\n");
    assert!(!ok && out.contains("health must be true or false"), "{}", out);
    let (ok, out) = run("fn h(req) { return \"x\" }\nserve(0, h, {\"health_check\": 3})\n");
    assert!(!ok && out.contains("health_check must be a function"), "{}", out);
    let (ok, out) = run("fn h(req) { return \"x\" }\nserve(0, h, {\"health\": true, \"ready_queue\": 0})\n");
    assert!(!ok && out.contains("ready_queue"), "{}", out);
}
