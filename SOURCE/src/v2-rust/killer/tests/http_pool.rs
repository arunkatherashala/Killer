//! `serve` with a bounded worker pool and a bounded queue: slow clients do not block fast ones, a full
//! queue answers 503 at once, handler globals are per worker, `server_stop` drains, `max_requests` counts
//! across workers, and replies stay correct under concurrency.
//!
//! Every test runs a server script in a child process and talks raw HTTP/1.1 to it from Rust threads.
//! Ports come from 20000..32000; timeouts are generous (debug builds on loaded CI runners).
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
    let start = 20000 + (std::process::id() as u16).wrapping_mul(53) % 11000;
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

fn start(src: &str) -> Server {
    let path = std::env::temp_dir().join(format!(
        "killer_pool_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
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

impl Server {
    /// Wait up to `secs` for the script to exit; returns stdout+stderr (panics on a hang).
    fn finish(mut self, secs: u64) -> String {
        let mut child = self.child.take().unwrap();
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(secs) {
                let _ = child.kill();
                let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
                panic!(
                    "server script hung for more than {} s: {}{}",
                    secs,
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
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

fn crlf() -> String {
    [13u8 as char, 10u8 as char].iter().collect()
}

/// One GET; returns (status, body). Status 0 means the connection failed or was closed without a reply.
fn get(port: u16, path: &str, timeout_s: u64) -> (u16, String) {
    let mut s = match TcpStream::connect(("127.0.0.1", port)) {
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

/// Retry `GET /ping` until the server answers 200 (it is a debug build starting while the suite runs).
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

/// Start the script `make(port)` on a free port and wait until it answers `GET /ping`. If the child exits first
/// (for example another process took the port between `free_port` and the server's bind, seen on macOS CI), retry
/// on a new port; after 5 attempts panic with the child's output instead of waiting out a silent 120 s timeout.
fn start_ready(make: impl Fn(u16) -> String) -> (Server, u16) {
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        let mut srv = start(&make(port));
        let started = Instant::now();
        loop {
            if get(port, "/ping", 30).0 == 200 {
                return (srv, port);
            }
            if let Some(status) = srv.child.as_mut().unwrap().try_wait().unwrap() {
                let child = srv.child.take().unwrap();
                let o = common::proc::wait_output(child, Duration::from_secs(30));
                last = format!(
                    "port {port}: exited with {status}: {}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "server never came up on port {port} (still running)"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    panic!("server did not start in 5 attempts; last: {last}");
}

#[test]
fn twenty_slow_clients_do_not_block_a_fast_client() {
    let port = free_port();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    sleep_ms(12000)
    return "slow"
  }}
  return "fast"
}}
n = serve({port}, h, {{"workers": 24, "max_requests": 22}})
println("served", n)
"#
    ));
    wait_ready(port);
    let slow: Vec<_> = (0..20)
        .map(|_| std::thread::spawn(move || get(port, "/slow", 120)))
        .collect();
    std::thread::sleep(Duration::from_millis(1000));
    let t = Instant::now();
    let fast = get(port, "/fast", 60);
    let took = t.elapsed();
    assert_eq!(fast, (200, "fast".to_string()));
    // waiting behind the slow handlers would take 11 s or more; 8 s leaves room for a loaded machine
    assert!(
        took < Duration::from_secs(8),
        "the fast request waited {:?} behind slow ones",
        took
    );
    for s in slow {
        assert_eq!(s.join().unwrap(), (200, "slow".to_string()));
    }
    assert_eq!(srv.finish(60), "served 22");
}

/// One worker and no queue: a client that has its reply and connects again at once is served, never
/// refused because its previous connection still held the only place (it is given back before the reply
/// is written). Also for the built-in endpoints, answered by a reader.
#[test]
fn back_to_back_requests_on_a_server_with_one_place_are_all_served() {
    let port = free_port();
    let _srv = start(&format!(
        r#"fn h(req) {{
  return "ok"
}}
serve({port}, h, {{"workers": 1, "queue": 0, "metrics": true, "health": true}})
"#
    ));
    wait_ready(port);
    for i in 0..40 {
        assert_eq!(get(port, "/x", 60), (200, "ok".to_string()), "request {}", i);
        assert_eq!(get(port, "/healthz", 60), (200, "ok".to_string()), "probe {}", i);
        assert_eq!(get(port, "/metrics", 60).0, 200, "scrape {}", i);
    }
}

#[test]
fn a_full_queue_answers_503_at_once() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(12000)
    return "slow"
  }}
  return "ok"
}}
n = serve({port}, h, {{"workers": 1, "queue": 1, "max_requests": 3}})
println("served", n)
"#
    ));
    wait_ready(port);
    // A takes the only worker, B waits in the queue (size 1), C finds the queue full
    let a = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    // B is accepted before every later connection: it takes the queue's only place
    let b = send_get(port, "/b", 120);
    let t = Instant::now();
    let c = get(port, "/c", 60);
    assert_eq!(c.0, 503, "queue full: {:?}", c);
    // C arrives while A's 12 s handler runs: waiting for a place would take several seconds
    assert!(t.elapsed() < Duration::from_secs(5), "the 503 took {:?}", t.elapsed());
    assert_eq!(a.join().unwrap(), (200, "slow".to_string()));
    assert_eq!(b.join().unwrap(), (200, "ok".to_string()));
    assert_eq!(srv.finish(60), "served 3");
}

#[test]
fn handler_globals_are_per_worker_and_mutex_cells_are_shared() {
    let port = free_port();
    let srv = start(&format!(
        r#"hits = []
total = mutex_new(0)
fn h(req) {{
  if req["path"] == "/ping" {{
    return "pong"
  }}
  push(hits, 1)
  mutex_add(total, 1)
  sleep_ms(1500)
  return str(len(hits))
}}
n = serve({port}, h, {{"workers": 2, "max_requests": 3}})
println("served", n, "main sees", len(hits), "mutex", mutex_get(total))
"#
    ));
    wait_ready(port);
    // the ping went to one worker; two concurrent requests occupy both workers, each with its own `hits`
    let a = std::thread::spawn(move || get(port, "/a", 120));
    let b = std::thread::spawn(move || get(port, "/b", 120));
    assert_eq!(a.join().unwrap(), (200, "1".to_string()));
    assert_eq!(b.join().unwrap(), (200, "1".to_string()));
    // the main script's copy is untouched; the mutex cell is shared by every worker
    assert_eq!(srv.finish(60), "served 3 main sees 0 mutex 2");
}

#[test]
fn routes_that_capture_one_object_still_share_it_inside_a_worker() {
    // two route closures over the same list (an in-memory store): with one worker, what POST adds GET sees
    let port = free_port();
    let srv = start(&format!(
        r#"fn build() {{
  items = []
  fn add(req) {{
    push(items, req["query"]["v"])
    return str(len(items))
  }}
  fn show(req) {{
    return join(items, ",")
  }}
  route("GET", "/ping", fn(req) {{ return "pong" }})
  route("POST", "/add", add)
  route("GET", "/show", show)
}}
build()
n = serve({port}, null, {{"workers": 1, "max_requests": 4}})
println("served", n)
"#
    ));
    wait_ready(port);
    let post = |v: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let nl = crlf();
        s.write_all(format!("POST /add?v={v} HTTP/1.1{nl}Host: x{nl}Content-Length: 0{nl}{nl}").as_bytes())
            .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    };
    assert!(post("a").ends_with("1"));
    assert!(post("b").ends_with("2"));
    assert_eq!(get(port, "/show", 60), (200, "a,b".to_string()));
    assert_eq!(srv.finish(60), "served 4");
}

#[test]
fn server_stop_answers_at_once_and_drains_in_flight_requests() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(8000)
    return "slow done"
  }}
  if req["path"] == "/stop" {{
    server_stop()
    return "stopping"
  }}
  return "pong"
}}
n = serve({port}, h, {{"workers": 4}})
println("served", n)
"#
    ));
    wait_ready(port);
    let slow = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    let t = Instant::now();
    assert_eq!(get(port, "/stop", 60), (200, "stopping".to_string()));
    // waiting behind /slow would take 7.5 s or more
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "/stop waited {:?} behind /slow",
        t.elapsed()
    );
    // the in-flight request still gets its full answer
    assert_eq!(slow.join().unwrap(), (200, "slow done".to_string()));
    assert_eq!(srv.finish(60), "served 3");
}

#[test]
fn server_stop_gives_up_on_a_stuck_handler_after_the_drain_timeout() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/stuck" {{
    file_write("{marker}", "1")
    sleep_ms(30000)
    return "late"
  }}
  if req["path"] == "/stop" {{
    server_stop()
    return "stopping"
  }}
  return "pong"
}}
n = serve({port}, h, {{"workers": 2, "drain_timeout": 1}})
println("served", n)
"#
    ));
    wait_ready(port);
    let _stuck = std::thread::spawn(move || get(port, "/stuck", 120));
    started.wait();
    assert_eq!(get(port, "/stop", 60).0, 200);
    let t = Instant::now();
    // ping and stop completed; the stuck handler is abandoned after about 1 s
    assert_eq!(srv.finish(60), "served 2");
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "serve waited {:?} for the stuck handler",
        t.elapsed()
    );
}

#[test]
fn max_requests_counts_completed_requests_across_workers() {
    let port = free_port();
    let srv = start(&format!(
        r#"calls = mutex_new(0)
fn h(req) {{
  if req["path"] == "/ping" {{
    return "pong"
  }}
  mutex_add(calls, 1)
  sleep_ms(1500)
  return "done"
}}
n = serve({port}, h, {{"workers": 4, "max_requests": 9}})
println("served", n, "handler calls", mutex_get(calls) + 1)
"#
    ));
    wait_ready(port);
    let t = Instant::now();
    let clients: Vec<_> = (0..14)
        .map(|_| std::thread::spawn(move || get(port, "/work", 120)))
        .collect();
    let results: Vec<(u16, String)> = clients.into_iter().map(|c| c.join().unwrap()).collect();
    let ok = results.iter().filter(|r| **r == (200, "done".to_string())).count();
    // exactly 8 more requests reach a handler (1 ping + 8 = 9); every other client is refused (503 or closed)
    assert_eq!(ok, 8, "{:?}", results);
    assert!(
        results.iter().all(|r| r.0 == 200 || r.0 == 503 || r.0 == 0),
        "{:?}",
        results
    );
    // 8 handlers of 1.5 s on 4 workers take about 3 s; one at a time would take 12 s
    assert!(t.elapsed() < Duration::from_secs(8), "took {:?}", t.elapsed());
    assert_eq!(srv.finish(60), "served 9 handler calls 9");
}

#[test]
fn replies_are_correct_under_concurrency_repeated_20_times() {
    let port = free_port();
    let rounds = 20;
    let per_round = 12;
    let total = 1 + rounds * per_round;
    let srv = start(&format!(
        r#"cache = {{}}
fn fib(n) {{
  if n < 2 {{
    return n
  }}
  return fib(n - 1) + fib(n - 2)
}}
fn h(req) {{
  if req["path"] == "/ping" {{
    return "pong"
  }}
  k = int(req["query"]["k"])
  cache[str(k)] = k
  parts = split(req["path"], "/")
  return {{"k": k, "double": k * 2, "fib": fib(k % 15), "tag": parts[len(parts) - 1], "names": keys(req["query"])}}
}}
n = serve({port}, h, {{"workers": 8, "queue": 256, "max_requests": {total}}})
println("served", n)
"#
    ));
    wait_ready(port);
    fn fib(n: u64) -> u64 {
        if n < 2 {
            n
        } else {
            fib(n - 1) + fib(n - 2)
        }
    }
    for round in 0..rounds {
        let clients: Vec<_> = (0..per_round)
            .map(|i| {
                let k = (round * per_round + i) as u64;
                std::thread::spawn(move || (k, get(port, &format!("/item/t{}?k={}", k, k), 120)))
            })
            .collect();
        for c in clients {
            let (k, (status, body)) = c.join().unwrap();
            assert_eq!(status, 200, "round {} k {}: {}", round, k, body);
            let want = format!(
                "{{\"k\":{},\"double\":{},\"fib\":{},\"tag\":\"t{}\",\"names\":[\"k\"]}}",
                k,
                k * 2,
                fib(k % 15),
                k
            );
            assert_eq!(body, want, "round {} k {}", round, k);
        }
    }
    assert_eq!(srv.finish(60), format!("served {}", total));
}

#[test]
fn bad_pool_options_are_errors() {
    for (opts, msg) in [
        ("{\"workers\": 0}", "workers"),
        ("{\"queue\": -1}", "queue"),
        ("{\"workers\": \"x\"}", "workers"),
    ] {
        let srv = start(&format!("serve(0, fn(r) {{ return \"x\" }}, {})\n", opts));
        let out = srv.finish(60);
        assert!(out.contains(msg), "{} -> {}", opts, out);
    }
}

#[test]
fn with_one_worker_the_handler_runs_on_the_script_and_the_script_sees_its_changes() {
    // workers: 1 (and serve_once) run the handler on the script's own VM, as before the pool:
    // what a handler (or a route closure) adds to a global is there after serve returns
    let port = free_port();
    let srv = start(&format!(
        r#"store = []
seen = {{"n": 0}}
fn h(req) {{
  if req["path"] == "/ping" {{
    return "pong"
  }}
  push(store, req["path"])
  return str(len(store))
}}
route("GET", "/count", fn(req) {{
  seen["n"] = seen["n"] + 1
  return str(seen["n"])
}})
n = serve({port}, h, {{"workers": 1, "max_requests": 5}})
println("served", n, "store", len(store), join(store, ","), "seen", seen["n"])
"#
    ));
    wait_ready(port);
    assert_eq!(get(port, "/a", 60), (200, "1".to_string()));
    assert_eq!(get(port, "/b", 60), (200, "2".to_string()));
    assert_eq!(get(port, "/count", 60), (200, "1".to_string()));
    assert_eq!(get(port, "/c", 60), (200, "3".to_string()));
    assert_eq!(srv.finish(60), "served 5 store 3 /a,/b,/c seen 1");

    let port = free_port();
    let srv = start(&format!(
        r#"hits = []
fn h(req) {{
  push(hits, req["path"])
  return "ok"
}}
println("once", serve_once({port}, h), "hits", hits)
"#
    ));
    let started = Instant::now();
    loop {
        let r = get(port, "/one", 30);
        if r.0 == 200 {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "serve_once never came up");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(srv.finish(60), "once 1 hits [/one]");
}

#[test]
fn several_sse_streams_receive_every_event_while_a_fast_client_is_served() {
    let port = free_port();
    let srv = start(&format!(
        r#"fn events(tag) {{
  for i in range(5) {{
    sleep_ms(1500)
    yield tag + "-" + str(i)
  }}
}}
fn h(req) {{
  if req["path"] == "/ping" {{
    return "pong"
  }}
  if req["path"] == "/fast" {{
    return "fast"
  }}
  return {{"stream": events(req["query"]["t"])}}
}}
n = serve({port}, h, {{"workers": 6, "max_requests": 6}})
println("served", n)
"#
    ));
    wait_ready(port);
    let t0 = Instant::now();
    let streams: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
                let nl = crlf();
                s.write_all(
                    format!("GET /events?t=s{i} HTTP/1.1{nl}Host: x{nl}Accept: text/event-stream{nl}{nl}").as_bytes(),
                )
                .unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                (i, out, t0.elapsed())
            })
        })
        .collect();
    // the streams are under way (each takes about 7.5 s); a plain request is answered meanwhile (waiting for a
    // stream to end would take 7 s or more; every stream must also end after it, checked below)
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    assert_eq!(get(port, "/fast", 60), (200, "fast".to_string()));
    let fast_done = t0.elapsed();
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "the fast request waited {:?} behind the streams",
        t.elapsed()
    );
    for h in streams {
        let (i, out, ended) = h.join().unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "stream {}: {}", i, out);
        assert!(out.contains("text/event-stream"), "stream {}: {}", i, out);
        let data: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
        let want: Vec<String> = (0..5).map(|k| format!("s{}-{}", i, k)).collect();
        assert_eq!(data, want, "stream {}: {}", i, out);
        assert!(
            ended > fast_done,
            "stream {} ended at {:?}, before the fast client was served at {:?}",
            i,
            ended,
            fast_done
        );
    }
    assert_eq!(srv.finish(60), "served 6");
}

#[test]
fn a_burst_of_200_concurrent_requests_is_served_not_refused_with_default_options() {
    // the old one-at-a-time server let the OS backlog hold a burst; the pool's default queue must too
    // (503 is for real overload, not for 200 clients arriving at once on a trivial handler)
    let port = free_port();
    let srv = start(&format!(
        r#"fn h(req) {{
  return "ok"
}}
n = serve({port}, h, {{"max_requests": 201}})
println("served", n)
"#
    ));
    wait_ready(port);
    let go = std::sync::Arc::new(std::sync::Barrier::new(200));
    let clients: Vec<_> = (0..200)
        .map(|_| {
            let go = go.clone();
            std::thread::spawn(move || {
                // connect first (the whole burst is then waiting at once), send together
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
                go.wait();
                let nl = crlf();
                if s.write_all(format!("GET /x HTTP/1.1{nl}Host: x{nl}Connection: close{nl}{nl}").as_bytes())
                    .is_err()
                {
                    return (0, String::new());
                }
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf);
                let text = String::from_utf8_lossy(&buf).to_string();
                let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
                (status, text.lines().last().unwrap_or("").to_string())
            })
        })
        .collect();
    let results: Vec<(u16, String)> = clients.into_iter().map(|c| c.join().unwrap()).collect();
    let refused = results.iter().filter(|r| r.0 != 200).count();
    assert_eq!(
        refused,
        0,
        "{} of 200 burst requests were not answered 200: {:?}",
        refused,
        results.iter().filter(|r| r.0 != 200).take(3).collect::<Vec<_>>()
    );
    assert_eq!(srv.finish(60), "served 201");
}

#[test]
fn clients_that_send_slowly_do_not_hold_the_workers() {
    // six clients have sent part of their request head and keep the rest back until the fast client has its
    // reply; with only 2 workers that reply can only come if reading a request occupies no worker and its VM.
    // No timing: the senders wait for the fast reply itself (they give up after 60 s, and the test then fails),
    // and the server's read timeout is far longer than that (a loaded macOS runner once needed more than the
    // default 10 s to trickle 8 s worth of bytes, and the slow clients got no reply at all).
    let port = free_port();
    let srv = start(&format!(
        r#"fn h(req) {{
  return "hi " + req["path"]
}}
n = serve({port}, h, {{"workers": 2, "max_requests": 8, "read_timeout": 300}})
println("served", n)
"#
    ));
    wait_ready(port);
    let waiting = std::sync::Arc::new(AtomicUsize::new(0));
    let fast_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let slow: Vec<_> = (0..6)
        .map(|i| {
            let (waiting, fast_done) = (waiting.clone(), fast_done.clone());
            std::thread::spawn(move || {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let _ = s.set_nodelay(true);
                s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
                let nl = crlf();
                let head = format!("GET /slow{i} HTTP/1.1{nl}Host: x{nl}Connection: close{nl}{nl}");
                let (first, rest) = head.as_bytes().split_at(head.len() - 3);
                for b in first {
                    s.write_all(&[*b]).expect("send");
                    std::thread::sleep(Duration::from_millis(5));
                }
                waiting.fetch_add(1, Ordering::SeqCst);
                let t = Instant::now();
                while !fast_done.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(60) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let released = fast_done.load(Ordering::SeqCst);
                s.write_all(rest).expect("send");
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                (released, out)
            })
        })
        .collect();
    let t = Instant::now();
    while waiting.load(Ordering::SeqCst) < 6 {
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "the slow clients never got their partial heads out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // every slow client now holds a connection with half a request: the fast one must still be answered
    let fast = get(port, "/fast", 30);
    fast_done.store(true, Ordering::SeqCst);
    assert_eq!(
        fast,
        (200, "hi /fast".to_string()),
        "the fast request was not answered while slow senders held connections"
    );
    for (i, h) in slow.into_iter().enumerate() {
        let (released, out) = h.join().unwrap();
        assert!(released, "slow {i} gave up waiting for the fast reply");
        assert!(
            out.starts_with("HTTP/1.1 200") && out.ends_with(&format!("hi /slow{}", i)),
            "slow {}: {}",
            i,
            out
        );
    }
    assert_eq!(srv.finish(60), "served 8");
}

#[test]
fn back_to_back_requests_are_not_delayed_by_the_accept_poll() {
    // one client sending requests one after another: each connection waited in the backlog for the
    // accept loop's 2 ms poll sleep (2-3.5 ms on Windows) before it was even read
    let (srv, port) = start_ready(|port| {
        format!(
            r#"fn h(req) {{
  return "ok"
}}
n = serve({port}, h, {{"workers": 2, "max_requests": 1000}})
println("served", n)
"#
        )
    });
    // time from sending the request on an open connection to the full reply (the TCP connect itself
    // is slow on some Windows machines, about 2.5 ms on loopback, and is not the server's doing)
    let nl = crlf();
    let request = |_: usize| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let t = Instant::now();
        s.write_all(format!("GET /x HTTP/1.1{nl}Host: x{nl}Connection: close{nl}{nl}").as_bytes())
            .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        let took = t.elapsed();
        assert!(out.starts_with("HTTP/1.1 200"), "{}", out);
        took
    };
    // A loaded machine (parallel tests, a hybrid CPU throttling a busy thread after its first seconds) can push
    // one round's median over the bound for a while; the poll sleep adds about 1 ms to every request of every
    // round. So: 50 unmeasured warm-up requests, then up to 3 rounds of 300, and the best round must pass.
    (0..50).for_each(|i| {
        request(i);
    });
    let mut served = 51;
    let mut rounds = Vec::new();
    for _ in 0..3 {
        let mut lat: Vec<Duration> = (0..300).map(request).collect();
        served += 300;
        lat.sort();
        let (p10, median, p90) = (lat[30], lat[lat.len() / 2], lat[270]);
        rounds.push((median, p10, p90));
        if median < Duration::from_micros(1200) {
            break;
        }
    }
    let best = rounds.iter().map(|r| r.0).min().unwrap();
    assert!(
        best < Duration::from_micros(1200),
        "median latency of every round over 1.2 ms (median, p10, p90): {:?}",
        rounds
    );
    // the server stops at max_requests: send the rest so it ends now
    let mut rest = served;
    while rest < 1000 {
        request(rest);
        rest += 1;
    }
    assert_eq!(srv.finish(60), "served 1000");
}
