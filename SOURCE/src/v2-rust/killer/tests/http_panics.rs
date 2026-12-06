//! A panic on one of the HTTP server's own threads (accept loop, reader, rejecter, metrics and health
//! endpoints) drops that one connection and the server keeps answering.
//!
//! The panics are forced with the debug-only hook `KILLER_TEST_PANIC_AT=http:<site>` plus
//! `KILLER_TEST_PANIC_TIMES=1` (only the first hit panics; `src/panic_guard.rs`). The servers use
//! `workers: 1, queue: 0`, which leaves exactly one reader thread, so a reader killed by the panic would
//! leave nobody to answer the next request.
//!
//! No test waits a fixed time. Each server listens on port 0 and reports the port it got through the
//! debug-only hook `KILLER_TEST_LISTEN_FILE` (`src/http_serve.rs`), so there is no port to collide on and
//! no probe connection (which would use up the panic site or the only place); the `/slow` handler writes a
//! file when it starts. Timeouts are generous.
mod common;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Server {
    child: Option<Child>,
    path: PathBuf,
    /// The server writes its port here once it listens (`KILLER_TEST_LISTEN_FILE`).
    listening: PathBuf,
    /// Written by the `/slow` handler when it starts, so a test can wait for it instead of sleeping.
    started: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        for f in [&self.path, &self.listening, &self.started] {
            let _ = std::fs::remove_file(f);
        }
    }
}

impl Server {
    /// End the server (it serves until killed) and return stdout+stderr.
    fn stop(mut self) -> String {
        let mut child = self.child.take().unwrap();
        let _ = child.kill();
        let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    }

    /// Fail at once (with the server's output) when the server has exited.
    fn check_alive(&mut self) {
        if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
            let o = common::proc::wait_output(self.child.take().unwrap(), std::time::Duration::from_secs(120));
            panic!(
                "the server exited ({:?}): {}{}",
                status,
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
    }

    /// Wait until the server listens; returns its port.
    fn wait_listening(&mut self) -> u16 {
        let started = Instant::now();
        loop {
            if let Ok(text) = std::fs::read_to_string(&self.listening) {
                return text
                    .trim()
                    .parse()
                    .unwrap_or_else(|_| panic!("bad port in the listen file: {:?}", text));
            }
            self.check_alive();
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "the server never listened"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Wait until the `/slow` handler is running (it holds the only worker from then on).
    fn wait_slow_started(&mut self) {
        let started = Instant::now();
        while !self.started.exists() {
            self.check_alive();
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the /slow handler never started"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Start a server and wait until it listens; returns it and its port.
fn start(site: &str, workers: u32, opts: &str) -> (Server, u16) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let tmp = |ext: &str| std::env::temp_dir().join(format!("killer_hp_{}_{}.{}", std::process::id(), n, ext));
    let (path, listening, started) = (tmp("killer"), tmp("port"), tmp("started"));
    let _ = std::fs::remove_file(&listening);
    let _ = std::fs::remove_file(&started);
    let marker = started.to_string_lossy().replace('\\', "/");
    let src = format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(4000)
    return "slow done"
  }}
  return "pong"
}}
serve(0, h, {{"workers": {workers}, "queue": 0{opts}}})
"#
    );
    std::fs::write(&path, src).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .env("KILLER_TEST_PANIC_AT", site)
        .env("KILLER_TEST_PANIC_TIMES", "1")
        .env("KILLER_TEST_LISTEN_FILE", &listening)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut srv = Server {
        child: Some(child),
        path,
        listening,
        started,
    };
    let port = srv.wait_listening();
    (srv, port)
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

/// `path` panics once on its first request (dropped without a reply), then the same server answers it.
fn first_request_dropped_then_served(site: &str, opts: &str, path: &str, want_body: &str) {
    let (srv, port) = start(site, 1, opts);
    assert_eq!(
        get(port, path, 30).0,
        0,
        "the request that panicked should have been dropped"
    );
    let (status, body) = get(port, path, 30);
    assert_eq!(status, 200, "the server stopped answering after the panic at {}", site);
    assert!(body.contains(want_body), "{}", body);
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    let out = srv.stop();
    assert!(out.contains("connection dropped"), "{}", out);
    assert!(
        out.contains(&format!("KILLER_TEST_PANIC_AT test hook at {}", site)),
        "{}",
        out
    );
}

#[test]
fn a_panic_on_the_reader_drops_one_connection() {
    first_request_dropped_then_served("http:reader", "", "/ping", "pong");
}

#[test]
fn a_panic_in_the_metrics_endpoint_drops_one_scrape() {
    first_request_dropped_then_served(
        "http:metrics",
        ", \"metrics\": true",
        "/metrics",
        "killer_http_requests_total",
    );
}

#[test]
fn a_panic_in_the_health_endpoint_drops_one_probe() {
    first_request_dropped_then_served("http:health", ", \"health\": true", "/healthz", "ok");
}

#[test]
fn a_panic_in_the_accept_loop_drops_one_connection() {
    for workers in [1, 2] {
        let (srv, port) = start("http:accept", workers, "");
        // the first accepted connection panics in the accept loop and is dropped; the next one is served
        assert_eq!(
            get(port, "/ping", 30).0,
            0,
            "workers {}: the connection that panicked should have been dropped",
            workers
        );
        assert_eq!(
            get(port, "/ping", 30),
            (200, "pong".to_string()),
            "workers {}: the accept loop stopped after the panic",
            workers
        );
        assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
        let out = srv.stop();
        assert!(out.contains("connection dropped"), "{}", out);
        assert!(out.contains("KILLER_TEST_PANIC_AT test hook at http:accept"), "{}", out);
    }
}

#[test]
fn a_panic_on_the_rejecter_drops_one_connection() {
    let (mut srv, port) = start("http:reject", 1, "");
    // the server gives the connection's place back before it writes the reply, so the next connection
    // (here /slow, right after) is never refused because of this one
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    // one worker, no queue: while /slow runs every other connection goes to the rejecter
    let slow = std::thread::spawn(move || get(port, "/slow", 60));
    srv.wait_slow_started();
    assert_eq!(
        get(port, "/ping", 30).0,
        0,
        "the connection whose refusal panicked should have been dropped"
    );
    let t = Instant::now();
    assert_eq!(
        get(port, "/ping", 30).0,
        503,
        "the rejecter stopped answering after the panic"
    );
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "the refusal took {:?}",
        t.elapsed()
    );
    // the reply to /slow is written after its place is free: the next request is served, not refused
    assert_eq!(slow.join().unwrap(), (200, "slow done".to_string()));
    assert_eq!(get(port, "/ping", 30), (200, "pong".to_string()));
    let out = srv.stop();
    assert!(out.contains("connection dropped"), "{}", out);
}
