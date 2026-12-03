//! A panic on one of the HTTP server's own threads (accept loop, reader, rejecter, metrics and health
//! endpoints) drops that one connection and the server keeps answering.
//!
//! The panics are forced with the debug-only hook `KILLER_TEST_PANIC_AT=http:<site>` plus
//! `KILLER_TEST_PANIC_TIMES=1` (only the first hit panics; `src/panic_guard.rs`). The servers use
//! `workers: 1, queue: 0`, which leaves exactly one reader thread, so a reader killed by the panic would
//! leave nobody to answer the next request. Ports come from 20000..32000; timeouts are generous.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn free_port() -> u16 {
    static USED: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut used = USED.lock().unwrap();
    let start = 20000 + (std::process::id() as u16).wrapping_mul(83).wrapping_add(2000) % 11000;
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

struct Server {
    child: Option<Child>,
    path: PathBuf,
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

impl Server {
    /// End the server (it serves until killed) and return stdout+stderr.
    fn stop(mut self) -> String {
        let mut child = self.child.take().unwrap();
        let _ = child.kill();
        let o = child.wait_with_output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    }
}

fn start(site: &str, workers: u32, opts: &str) -> (Server, u16) {
    let port = free_port();
    let src = format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    sleep_ms(4000)
    return "slow done"
  }}
  return "pong"
}}
serve({port}, h, {{"workers": {workers}, "queue": 0{opts}}})
"#
    );
    let path = std::env::temp_dir().join(format!("killer_hp_{}_{}.killer", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&path, src).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .env("KILLER_TEST_PANIC_AT", site)
        .env("KILLER_TEST_PANIC_TIMES", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    (Server { child: Some(child), path }, port)
}

fn crlf() -> String {
    [13u8 as char, 10u8 as char].iter().collect()
}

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

/// Wait until the server listens, without connecting: with one worker and no queue a probe connection would
/// still count as pending when the first request arrives and send that request to the rejecter.
fn wait_listening(port: u16) {
    let started = Instant::now();
    while std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(120), "server never listened on port {}", port);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `path` panics once on its first request (dropped without a reply), then the same server answers it.
fn first_request_dropped_then_served(site: &str, opts: &str, path: &str, want_body: &str) {
    let (srv, port) = start(site, 1, opts);
    wait_listening(port);
    assert_eq!(get(port, path, 30).0, 0, "the request that panicked should have been dropped");
    let (status, body) = get(port, path, 30);
    assert_eq!(status, 200, "the server stopped answering after the panic at {}", site);
    assert!(body.contains(want_body), "{}", body);
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    let out = srv.stop();
    assert!(out.contains("connection dropped"), "{}", out);
    assert!(out.contains(&format!("KILLER_TEST_PANIC_AT test hook at {}", site)), "{}", out);
}

#[test]
fn a_panic_on_the_reader_drops_one_connection() {
    first_request_dropped_then_served("http:reader", "", "/ping", "pong");
}

#[test]
fn a_panic_in_the_metrics_endpoint_drops_one_scrape() {
    first_request_dropped_then_served("http:metrics", ", \"metrics\": true", "/metrics", "killer_http_requests_total");
}

#[test]
fn a_panic_in_the_health_endpoint_drops_one_probe() {
    first_request_dropped_then_served("http:health", ", \"health\": true", "/healthz", "ok");
}

#[test]
fn a_panic_in_the_accept_loop_drops_one_connection() {
    for workers in [1, 2] {
        let (srv, port) = start("http:accept", workers, "");
        // the first accepted connection panics in the accept loop
        wait_listening(port);
        let started = Instant::now();
        let mut answer = get(port, "/ping", 30);
        while answer.0 == 0 && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
            answer = get(port, "/ping", 30);
        }
        assert_eq!(answer, (200, "pong".to_string()), "workers {}: the accept loop stopped after the panic", workers);
        assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
        let out = srv.stop();
        assert!(out.contains("connection dropped"), "{}", out);
        assert!(out.contains("KILLER_TEST_PANIC_AT test hook at http:accept"), "{}", out);
    }
}

#[test]
fn a_panic_on_the_rejecter_drops_one_connection() {
    let (srv, port) = start("http:reject", 1, "");
    wait_listening(port);
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    // the worker counts a connection as pending until just after its reply: let it finish
    std::thread::sleep(Duration::from_millis(300));
    // one worker, no queue: while /slow runs every other connection goes to the rejecter
    let slow = std::thread::spawn(move || get(port, "/slow", 60));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(get(port, "/ping", 30).0, 0, "the connection whose refusal panicked should have been dropped");
    let t = Instant::now();
    assert_eq!(get(port, "/ping", 30).0, 503, "the rejecter stopped answering after the panic");
    assert!(t.elapsed() < Duration::from_secs(3), "the refusal took {:?}", t.elapsed());
    assert_eq!(slow.join().unwrap(), (200, "slow done".to_string()));
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    let out = srv.stop();
    assert!(out.contains("connection dropped"), "{}", out);
}
