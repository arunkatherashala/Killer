//! TLS listeners (`tls_listen` / `tls_accept`, `wss://` server, `serve` with `tls`), through the system `openssl`.
//! Every test is skipped when the `openssl` tool is missing.
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn have_openssl() -> bool {
    Command::new("openssl").arg("version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A temp dir holding a self-signed certificate for localhost, or None when openssl is missing.
fn creds() -> Option<(Dir, String, String)> {
    if !have_openssl() {
        eprintln!("openssl not found: skipping");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("killer_tlss_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    let made = Command::new("openssl")
        .env("MSYS_NO_PATHCONV", "1")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    // forward slashes work in Killer strings and on every platform
    let p = |f: PathBuf| f.to_string_lossy().replace('\\', "/");
    Some((Dir(dir), p(cert), p(key)))
}

fn script(src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("killer_tlss_s_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    file
}

fn run(src: &str) -> (bool, String, String) {
    let file = script(src);
    let out = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    let s = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.success(), s(&out.stdout).trim_end().to_string(), s(&out.stderr))
}

fn have_curl() -> bool {
    Command::new("curl").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// With KILLER_TLS_DEBUG set the server's TLS trace goes to the terminal, otherwise it is collected.
fn server_stderr() -> Stdio {
    if std::env::var_os("KILLER_TLS_DEBUG").is_some() {
        Stdio::inherit()
    } else {
        Stdio::piped()
    }
}

/// Kills a server process left running when an assertion fails (disarmed once the server was waited for).
struct KillGuard(Option<u32>);
impl Drop for KillGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = if cfg!(windows) {
                Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status()
            } else {
                Command::new("kill").args(["-9", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status()
            };
        }
    }
}

/// Start a Killer script and return it with the first line it prints (its listening address).
fn start(src: &str) -> (std::process::Child, BufReader<std::process::ChildStdout>, String, PathBuf) {
    let file = script(src);
    let mut server = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).stdout(Stdio::piped()).stderr(server_stderr()).spawn().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap());
    let mut addr = String::new();
    lines.read_line(&mut addr).unwrap();
    (server, lines, addr.trim().to_string(), file)
}

/// `curl -k` (trust the self-signed certificate) against `https://addr/path`: (success, body)
fn curl(addr: &str, path: &str, insecure: bool) -> (bool, Vec<u8>) {
    let mut c = Command::new("curl");
    c.args(["-sS", "--max-time", "90"]);
    if insecure {
        c.arg("-k");
    }
    let o = c.arg(format!("https://{addr}{path}")).output().unwrap();
    if !o.status.success() && insecure {
        eprintln!("curl {path} failed: {} {}", o.status, String::from_utf8_lossy(&o.stderr).trim());
    }
    (o.status.success(), o.stdout)
}

const REPLY: &str = r#"fn serve_one(s, body) {
    line = sock_recv_line(s, 60000)
    while true {
        h = sock_recv_line(s, 60000)
        if h == null || h == "" || h == "\r" { break }
    }
    sock_send(s, "HTTP/1.1 200 OK\r\nContent-Length: " + str(len(body)) + "\r\nConnection: close\r\n\r\n" + body)
    return line
}
"#;

#[test]
fn tls_listener_accepts_several_sequential_clients() {
    let Some((_d, cert, key)) = creds() else { return };
    if !have_curl() {
        eprintln!("curl not found: skipping");
        return;
    }
    let (mut server, mut lines, addr, file) = start(&format!(
        r#"{REPLY}l = tls_listen("127.0.0.1:0", "{cert}", "{key}")
println(sock_addr(l))
for i in range(3) {{
    s = tls_accept(l, 120000)
    println(serve_one(s, "reply " + str(i)))
    sock_close(s)
}}
println(tls_accept(l, 50))
sock_close(l)
"#
    ));
    assert!(addr.starts_with("127.0.0.1:"), "server printed {addr:?}");
    for i in 0..3 {
        let (ok, body) = curl(&addr, &format!("/p{i}"), true);
        assert!(ok);
        assert_eq!(String::from_utf8_lossy(&body), format!("reply {i}"));
        let mut l = String::new();
        lines.read_line(&mut l).unwrap();
        assert_eq!(l.trim(), format!("GET /p{i} HTTP/1.1"));
    }
    let mut last = String::new();
    lines.read_line(&mut last).unwrap();
    assert_eq!(last.trim(), "null");
    let st = server.wait().unwrap();
    assert!(st.success());
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn tls_server_sends_a_large_reply_and_survives_a_close_right_after_send() {
    let Some((_d, cert, key)) = creds() else { return };
    if !have_curl() {
        return;
    }
    let (mut server, _lines, addr, file) = start(&format!(
        r#"{REPLY}l = tls_listen("127.0.0.1:0", "{cert}", "{key}")
println(sock_addr(l))
s = tls_accept(l, 120000)
serve_one(s, repeat("z", 300000))
sock_close(s)
"#
    ));
    let (ok, body) = curl(&addr, "/big", true);
    assert!(ok);
    assert_eq!(body.len(), 300000);
    assert!(body.iter().all(|b| *b == b'z'));
    assert!(server.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn an_untrusting_client_is_refused_and_the_server_keeps_working() {
    let Some((_d, cert, key)) = creds() else { return };
    if !have_curl() {
        return;
    }
    let (mut server, mut lines, addr, file) = start(&format!(
        r#"{REPLY}l = tls_listen("127.0.0.1:0", "{cert}", "{key}")
println(sock_addr(l))
bad = tls_accept(l, 120000)
r = sock_recv_line(bad, 30000)
println("bad:", r == null || r == "")
sock_close(bad)
good = tls_accept(l, 120000)
println(serve_one(good, "ok"))
sock_close(good)
"#
    ));
    // curl without -k refuses the self-signed certificate
    let (ok, _) = curl(&addr, "/", false);
    assert!(!ok, "curl should reject the self-signed certificate");
    let (ok, body) = curl(&addr, "/x", true);
    assert!(ok);
    assert_eq!(body, b"ok");
    let mut out = String::new();
    std::io::Read::read_to_string(&mut lines, &mut out).unwrap();
    let out = out.replace('\r', "");
    assert!(server.wait().unwrap().success());
    assert!(out.contains("bad: true") && out.contains("GET /x HTTP/1.1"), "{out}");
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn secure_websocket_server_and_client() {
    let Some((_d, cert, key)) = creds() else { return };
    let server_src = format!(
        r#"l = tls_listen("127.0.0.1:0", "{cert}", "{key}")
println(sock_addr(l))
w = ws_accept(l, 30000)
m = ws_recv(w, 20000)
ws_send(w, "echo:" + m)
println(ws_recv(w, 20000))
"#
    );
    let file = script(&server_src);
    let mut server = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap());
    let mut addr = String::new();
    lines.read_line(&mut addr).unwrap();
    let port = addr.trim().rsplit(':').next().unwrap().to_string();
    let (ok, out, err) = run(&format!(
        r#"c = ws_connect("wss://localhost:{port}/chat", {{"ca_file": "{cert}"}})
ws_send(c, "hi")
println(ws_recv(c, 20000))
ws_close(c)
"#
    ));
    assert!(ok, "{err}");
    assert_eq!(out, "echo:hi");
    let mut last = String::new();
    lines.read_line(&mut last).unwrap();
    assert_eq!(last.trim(), "null");
    assert!(server.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn serve_over_https_handles_several_requests() {
    let Some((_d, cert, key)) = creds() else { return };
    if !have_curl() {
        return;
    }
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let server_src = format!(
        r#"fn h(req) {{
    return {{"status": 200, "headers": {{"X-Seen": req["path"]}}, "body": "hello " + req["method"] + " " + req["path"]}}
}}
n = serve({port}, h, {{"max_requests": 3, "tls": {{"cert": "{cert}", "key": "{key}"}}}})
println("served", n)
"#
    );
    let file = script(&server_src);
    let mut server = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).stdout(Stdio::piped()).stderr(server_stderr()).spawn().unwrap();
    let mut guard = KillGuard(Some(server.id()));
    for p in ["/a", "/b", "/c"] {
        let mut got = None;
        let mut last_err = String::new();
        for _ in 0..100 {
            let o = Command::new("curl").args(["-sS", "-k", "-i", "--max-time", "90"]).arg(format!("https://127.0.0.1:{port}{p}")).output().unwrap();
            if o.status.success() {
                got = Some(String::from_utf8_lossy(&o.stdout).to_string());
                break;
            }
            last_err.push_str(&format!(" | [{p}] {} {}", o.status, String::from_utf8_lossy(&o.stderr).trim()));
            if o.status.code() != Some(7) {
                break; // only "could not connect" (server not up yet) may be retried: anything else is a real failure
            }
            std::thread::sleep(std::time::Duration::from_millis(200)); // server not up yet
        }
        if got.is_none() {
            let _ = server.kill();
            let o = server.wait_with_output().unwrap();
            panic!("no answer over https for {p}: curl errors: {last_err}; server stdout: {} stderr: {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        }
        let r = got.unwrap();
        assert!(r.contains("200 OK"), "{r}");
        assert!(r.contains(&format!("hello GET {p}")), "{r}");
        assert!(r.to_lowercase().contains(&format!("x-seen: {p}")), "{r}");
    }
    // the server stops by itself after exactly three requests: no request was retried after being counted
    // (read its report line rather than waiting for the pipe to close: TLS helper processes may still hold it)
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "served 3", "server report");
    assert!(server.wait().unwrap().success());
    guard.0 = None;
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn serve_over_https_runs_slow_handlers_in_parallel_on_the_worker_pool() {
    let Some((_d, cert, key)) = creds() else { return };
    if !have_curl() {
        return;
    }
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let server_src = format!(
        r#"fn h(req) {{
    if req["path"] == "/ping" {{
        return "pong"
    }}
    sleep_ms(3000)
    return "slow " + req["path"]
}}
n = serve({port}, h, {{"workers": 4, "max_requests": 10, "tls": {{"cert": "{cert}", "key": "{key}"}}}})
println("served", n)
"#
    );
    let file = script(&server_src);
    let mut server = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).stdout(Stdio::piped()).stderr(server_stderr()).spawn().unwrap();
    let mut guard = KillGuard(Some(server.id()));
    let curl = move |p: &str| Command::new("curl").args(["-sS", "-k", "--max-time", "90"]).arg(format!("https://127.0.0.1:{port}{p}")).output().unwrap();
    let mut up = false;
    for _ in 0..300 {
        let o = curl("/ping");
        if o.status.success() {
            assert_eq!(String::from_utf8_lossy(&o.stdout), "pong");
            up = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(up, "the https server never answered");
    let parallel = |paths: &[&str], want: &dyn Fn(&str) -> String| {
        let started = std::time::Instant::now();
        let clients: Vec<_> = paths.iter().map(|p| {
            let p = p.to_string();
            std::thread::spawn(move || (p.clone(), curl(&p)))
        }).collect();
        for c in clients {
            let (p, o) = c.join().unwrap();
            assert!(o.status.success(), "{p}: {}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(String::from_utf8_lossy(&o.stdout), want(&p));
        }
        started.elapsed()
    };
    // the TLS helpers cost time per connection (seconds on Windows): measure that with fast requests before
    // and after the slow ones and take the larger, since the machine's speed drifts during the run (a hybrid
    // CPU slows a busy process down after its first seconds; parallel tests come and go)
    let before = parallel(&["/ping", "/ping", "/ping"], &|_| "pong".to_string());
    let slow = parallel(&["/a", "/b", "/c"], &|p| format!("slow {p}"));
    let after = parallel(&["/ping", "/ping", "/ping"], &|_| "pong".to_string());
    let overhead = before.max(after);
    // three 3 s handlers on four workers overlap (about overhead + 3 s); one at a time: overhead + 9 s
    assert!(slow < overhead + std::time::Duration::from_secs(7), "slow {:?}, overhead {:?} (before {:?}, after {:?})", slow, overhead, before, after);
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "served 10", "server report");
    assert!(server.wait().unwrap().success());
    guard.0 = None;
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

#[test]
fn clear_errors_for_missing_or_mismatched_credentials() {
    let Some((d, cert, key)) = creds() else { return };
    let other = creds().unwrap();
    for (src, needle) in [
        (format!("tls_listen(\"127.0.0.1:0\", \"{cert}.missing\", \"{key}\")"), "certificate file"),
        (format!("tls_listen(\"127.0.0.1:0\", \"{cert}\", \"{key}.missing\")"), "private key file"),
        (format!("tls_listen(\"127.0.0.1:0\", \"{key}\", \"{key}\")"), "not a valid PEM certificate"),
        (format!("tls_listen(\"127.0.0.1:0\", \"{cert}\", \"{}\")", other.2), "does not match"),
        (format!("l = tcp_listen(\"127.0.0.1:0\")\ntls_accept(l, 10)"), "not a TLS listener"),
        (format!("serve(0, fn(r) {{ return \"x\" }}, {{\"tls\": {{\"cert\": \"{cert}\"}}}})"), "tls must be a dict"),
        (format!("serve(0, fn(r) {{ return \"x\" }}, {{\"tls\": {{\"cert\": \"{cert}.nope\", \"key\": \"{key}\"}}}})"), "certificate file"),
    ] {
        let (ok, _, err) = run(&src);
        assert!(!ok, "should fail: {src}");
        assert!(err.contains(needle), "wanted {needle:?} in {err:?}");
    }
    drop(d);
}

/// The default backend needs the `openssl` tool (rustls does TLS in-process: see the test below).
#[cfg(not(feature = "tls-rustls"))]
#[test]
fn a_missing_openssl_is_reported() {
    let Some((_d, cert, key)) = creds() else { return };
    let file = script(&format!("tls_listen(\"127.0.0.1:0\", \"{cert}\", \"{key}\")"));
    let out = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).env("PATH", "").output().unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("openssl"), "{err}");
}

/// With the rustls backend a TLS listener serves a client with no `openssl` tool on the PATH.
#[cfg(feature = "tls-rustls")]
#[test]
fn rustls_listener_needs_no_openssl_tool() {
    let Some((_d, cert, key)) = creds() else { return };
    let file = script(&format!(
        r#"l = tls_listen("127.0.0.1:0", "{cert}", "{key}")
port = split(sock_addr(l), ":")[1]
c = tcp_connect_tls("localhost:" + port, {{"ca_file": "{cert}"}})
sock_send(c, "ping\n")
s = tls_accept(l, 20000)
println(sock_recv_line(s, 20000))
sock_send(s, "pong\n")
println(sock_recv_line(c, 20000))
sock_close(c)
sock_close(s)
sock_close(l)
"#
    ));
    let out = Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file).env("PATH", "").output().unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n").trim(), "ping\npong");
}
