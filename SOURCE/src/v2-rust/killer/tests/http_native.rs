//! #79: the in-process HTTP/1.1 client behind `http_req::exec`, `fetch_bytes` and `llm_stream`, against servers on
//! 127.0.0.1 written here: keep-alive reuse, chunked bodies, SSE streaming, timeouts, retries, the body limit, the
//! redirect policy, a proxy (CONNECT and absolute-form), TLS verification with a test CA in `CURL_CA_BUNDLE`, the
//! `insecure` warning, no process started for a request carrying an API key, and `KILLER_HTTP_CURL=1` parity.
//! Tests that need environment variables (proxy, CA bundle, the curl switch) run the `killer_super` binary.
//! The TLS tests make their certificates with the `openssl` tool and are skipped without it.
#![cfg(feature = "tls-rustls")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use killer_native::http_req::{curl_spawns, exec, fetch_bytes, ReqSpec};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// One request as the test server saw it.
#[derive(Clone, Debug)]
pub struct Req {
    pub head: String,
    pub body: Vec<u8>,
}

impl Req {
    fn path(&self) -> &str {
        self.head.split_whitespace().nth(1).unwrap_or("")
    }
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    }
}

/// Read one request (head and Content-Length body); None when the client closed the connection.
fn read_req<R: Read>(r: &mut BufReader<R>) -> Option<Req> {
    let mut head = String::new();
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).ok()? == 0 {
            return None;
        }
        if l == "\r\n" || l == "\n" {
            break;
        }
        head.push_str(&l);
    }
    let req = Req { head, body: Vec::new() };
    let n: usize = req.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).ok()?;
    Some(Req { body, ..req })
}

/// A test server: `handler(request, stream, request number)` writes the reply and returns whether to keep the
/// connection open. Counts the TCP connections it accepted.
pub struct Server {
    pub port: u16,
    pub conns: Arc<AtomicUsize>,
    pub reqs: Arc<Mutex<Vec<Req>>>,
}

impl Server {
    pub fn start<F>(handler: F) -> Server
    where
        F: Fn(&Req, &mut TcpStream, usize) -> bool + Send + Sync + 'static,
    {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let conns = Arc::new(AtomicUsize::new(0));
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let h = Arc::new(handler);
        let (c2, r2) = (conns.clone(), reqs.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                c2.fetch_add(1, Ordering::SeqCst);
                let (h, r2) = (h.clone(), r2.clone());
                std::thread::spawn(move || {
                    let mut rd = BufReader::new(s.try_clone().unwrap());
                    while let Some(req) = read_req(&mut rd) {
                        let n = {
                            let mut g = r2.lock().unwrap();
                            g.push(req.clone());
                            g.len()
                        };
                        if !h(&req, &mut s, n) {
                            break;
                        }
                    }
                });
            }
        });
        Server { port, conns, reqs }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    pub fn count(&self) -> usize {
        self.reqs.lock().unwrap().len()
    }
}

pub fn reply(s: &mut TcpStream, status: &str, extra: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\n{}\r\n", status, body.len(), extra);
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

/// An echo server: replies 200 with "<method> <path> <body>".
fn echo() -> Server {
    Server::start(|r, s, _| {
        let m = r.head.split_whitespace().next().unwrap_or("").to_string();
        let b = format!("{} {} {}", m, r.path(), String::from_utf8_lossy(&r.body));
        reply(s, "200 OK", "Content-Type: text/plain\r\n", b.as_bytes());
        true
    })
}

fn spec(method: &str, url: &str) -> ReqSpec {
    let mut s = ReqSpec::new(method, url);
    s.allow_private = true;
    s.timeout_s = 10.0;
    s
}

// ------------------------------------------------------------------------------------------- in-process tests

#[test]
fn keep_alive_reuses_one_connection_for_many_requests() {
    let srv = echo();
    for i in 0..10 {
        let mut s = spec(if i % 2 == 0 { "GET" } else { "POST" }, &srv.url(&format!("/r{}", i)));
        if i % 2 == 1 {
            s.body = Some(format!("{{\"i\":{}}}", i));
        }
        let r = exec(&s).unwrap();
        assert_eq!(r.status, 200);
        let want = if i % 2 == 0 {
            format!("GET /r{} ", i)
        } else {
            format!("POST /r{} {{\"i\":{}}}", i, i)
        };
        assert_eq!(r.body, want);
    }
    assert_eq!(srv.count(), 10);
    assert_eq!(
        srv.conns.load(Ordering::SeqCst),
        1,
        "all ten requests should share one connection"
    );
}

#[test]
fn chunked_bodies_are_decoded_and_the_connection_is_kept() {
    let srv = Server::start(|_, s, _| {
        let _ = s.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-A: b\r\n\r\n5;ext=1\r\nhello\r\n7\r\n, world\r\n0\r\nX-Trailer: t\r\n\r\n",
        );
        true
    });
    for _ in 0..3 {
        let r = exec(&spec("GET", &srv.url("/c"))).unwrap();
        assert_eq!(r.body, "hello, world");
        assert!(r.headers.contains(&("x-a".to_string(), "b".to_string())));
        assert!(r.raw_head.starts_with("HTTP/1.1 200 OK"), "{}", r.raw_head);
    }
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

#[test]
fn a_pooled_connection_closed_by_the_server_is_replaced() {
    // the server answers keep-alive style, then closes the connection: the next request must still work
    let srv = Server::start(|_, s, _| {
        reply(s, "200 OK", "", b"ok");
        false
    });
    for _ in 0..3 {
        assert_eq!(exec(&spec("POST", &srv.url("/x"))).unwrap().body, "ok");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(srv.count(), 3, "each request reached the server exactly once");
    assert_eq!(srv.conns.load(Ordering::SeqCst), 3);
}

#[test]
fn http_1_0_bodies_read_to_the_end_head_and_204() {
    let srv = Server::start(|r, s, _| {
        if r.path() == "/old" {
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\nX-Old: 1\r\n\r\nuntil the end");
            return false;
        }
        if r.path() == "/none" {
            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
            return true;
        }
        reply(s, "200 OK", "X-Head: yes\r\n", b"body-not-sent-for-head");
        true
    });
    assert_eq!(exec(&spec("GET", &srv.url("/old"))).unwrap().body, "until the end");
    let r = exec(&spec("GET", &srv.url("/none"))).unwrap();
    assert_eq!((r.status, r.body.as_str()), (204, ""));
    // a HEAD reply carries a Content-Length but no body
    let hs = Server::start(|_, s, _| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1234\r\nX-Head: yes\r\n\r\n");
        true
    });
    let mut h = spec("HEAD", &hs.url("/h"));
    h.head = true;
    let r = exec(&h).unwrap();
    assert!(r.raw_head.contains("X-Head: yes") && r.body.is_empty(), "{:?}", r);
    // the connection stays in step after a HEAD
    let r = exec(&h).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(hs.conns.load(Ordering::SeqCst), 1);
}

#[test]
fn the_timeout_is_a_deadline_for_the_whole_request() {
    let srv = Server::start(|_, s, _| {
        std::thread::sleep(Duration::from_secs(4));
        reply(s, "200 OK", "", b"late");
        true
    });
    let mut s = spec("GET", &srv.url("/slow"));
    s.timeout_s = 0.5;
    let t = Instant::now();
    let e = exec(&s).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(3), "took {:?}", t.elapsed());
}

#[test]
fn a_dribbling_server_cannot_stretch_the_timeout() {
    let srv = Server::start(|_, s, _| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
        for _ in 0..100 {
            if s.write_all(b"x").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    });
    let mut s = spec("GET", &srv.url("/drip"));
    s.timeout_s = 1.0;
    let t = Instant::now();
    let e = exec(&s).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(4), "took {:?}", t.elapsed());
}

#[test]
fn retries_back_off_on_5xx_and_connection_errors() {
    let srv = Server::start(|_, s, n| {
        if n <= 2 {
            reply(s, "503 Service Unavailable", "", b"busy");
        } else {
            reply(s, "200 OK", "", b"done");
        }
        true
    });
    let mut s = spec("GET", &srv.url("/flaky"));
    s.retries = 3;
    let t = Instant::now();
    let r = exec(&s).unwrap();
    assert_eq!((r.status, r.body.as_str()), (200, "done"));
    assert_eq!(srv.count(), 3);
    // backoff 200 ms + 400 ms
    assert!(t.elapsed() >= Duration::from_millis(550), "{:?}", t.elapsed());
    // without retries the 5xx is returned as is
    let s2 = spec(
        "GET",
        &Server::start(|_, s, _| {
            reply(s, "502 Bad Gateway", "", b"no");
            true
        })
        .url("/"),
    );
    assert_eq!(exec(&s2).unwrap().status, 502);
    // a refused connection is retried, then reported
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut s3 = spec("GET", &format!("http://127.0.0.1:{}/", port));
    s3.retries = 1;
    let e = exec(&s3).unwrap_err();
    assert!(e.contains("Failed to connect"), "{e}");
}

#[test]
fn fetch_bytes_stops_at_its_byte_limit() {
    let srv = Server::start(|r, s, _| {
        match r.path() {
            "/big" => reply(s, "200 OK", "", &vec![b'a'; 5000]),
            "/bigchunked" => {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                for _ in 0..50 {
                    let _ = s.write_all(b"64\r\n");
                    let _ = s.write_all(&[b'b'; 100]);
                    let _ = s.write_all(b"\r\n");
                }
                let _ = s.write_all(b"0\r\n\r\n");
            }
            _ => reply(s, "200 OK", "", &[b'c'; 500]),
        }
        true
    });
    let e = fetch_bytes(&spec("GET", &srv.url("/big")), 0, 1000).unwrap_err();
    assert!(e.contains("larger than 1000 bytes"), "{e}");
    let e = fetch_bytes(&spec("GET", &srv.url("/bigchunked")), 0, 1000).unwrap_err();
    assert!(e.contains("larger than 1000 bytes"), "{e}");
    let (st, b) = fetch_bytes(&spec("GET", &srv.url("/small")), 0, 1000).unwrap();
    assert_eq!((st, b.len()), (200, 500));
}

#[test]
fn redirects_are_not_followed_by_exec_and_are_guarded_by_fetch_bytes() {
    let srv = Server::start(|r, s, _| {
        match r.path() {
            "/go" => reply(s, "302 Found", "Location: /target\r\n", b""),
            "/meta" => reply(
                s,
                "302 Found",
                "Location: http://169.254.169.254/latest/meta-data/\r\n",
                b"",
            ),
            "/loop" => reply(s, "302 Found", "Location: /loop\r\n", b""),
            _ => reply(s, "200 OK", "", b"arrived"),
        }
        true
    });
    // exec (http_request, llm_*) never follows: the 302 comes back
    let r = exec(&spec("GET", &srv.url("/go"))).unwrap();
    assert_eq!(r.status, 302);
    assert!(r.headers.contains(&("location".to_string(), "/target".to_string())));
    assert!(srv.reqs.lock().unwrap().iter().all(|q| q.path() != "/target"));
    // fetch_bytes follows, checking every hop
    let (st, b) = fetch_bytes(&spec("GET", &srv.url("/go")), 3, 1 << 20).unwrap();
    assert_eq!((st, b.as_slice()), (200, &b"arrived"[..]));
    let e = fetch_bytes(&spec("GET", &srv.url("/meta")), 3, 1 << 20).unwrap_err();
    assert!(e.contains("SSRF") && e.contains("169.254.169.254"), "{e}");
    let e = fetch_bytes(&spec("GET", &srv.url("/loop")), 3, 1 << 20).unwrap_err();
    assert!(e.contains("too many redirects"), "{e}");
}

#[test]
fn sse_streams_arrive_as_they_are_sent() {
    let srv = Server::start(|_, s, _| {
        let _ =
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n");
        for w in ["Hello", " streaming", " world"] {
            let ev = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n\n", w);
            let _ = s.write_all(format!("{:x}\r\n{}\r\n", ev.len(), ev).as_bytes());
            let _ = s.flush();
            std::thread::sleep(Duration::from_millis(300));
        }
        let done = "data: [DONE]\n\n";
        let _ = s.write_all(format!("{:x}\r\n{}\r\n0\r\n\r\n", done.len(), done).as_bytes());
        true
    });
    use killer_native::llm_stream::{build_plan, StreamSource};
    use killer_native::value::{SharedDict, Value};
    let o = SharedDict::from_pairs(
        [
            ("provider", "openai_compatible"),
            ("model", "m"),
            ("base_url", &format!("http://127.0.0.1:{}/v1", srv.port)),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), Value::Str(v.to_string().into())))
        .collect(),
    );
    let before = curl_spawns();
    let plan = build_plan(&o, &[("user".to_string(), "hi".to_string())]).unwrap();
    let t = Instant::now();
    let mut src = StreamSource::start(plan).unwrap();
    let first = src.next_chunk().unwrap();
    let first_at = t.elapsed();
    let mut all = first.clone().unwrap_or_default();
    while let Some(c) = src.next_chunk().unwrap() {
        all.push_str(&c);
    }
    assert_eq!(first.as_deref(), Some("Hello"));
    assert_eq!(all, "Hello streaming world");
    assert!(
        first_at < Duration::from_millis(500),
        "first chunk only after {:?}",
        first_at
    );
    assert!(t.elapsed() >= Duration::from_millis(800), "{:?}", t.elapsed());
    assert_eq!(curl_spawns(), before, "a stream must not start curl");
    assert!(srv.reqs.lock().unwrap()[0].path().ends_with("/chat/completions"));
}

#[test]
fn an_api_key_travels_only_on_the_socket_and_no_process_is_started() {
    let srv = echo();
    let before = curl_spawns();
    let mut s = spec("POST", &srv.url("/v1/embeddings"));
    s.headers
        .push(("Authorization".into(), "Bearer sk-test-NEVER-IN-ARGV".into()));
    s.headers.push(("Content-Type".into(), "application/json".into()));
    s.body = Some("{\"input\":[\"x\"]}".into());
    let r = exec(&s).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(curl_spawns(), before, "no curl process may be started");
    let seen = srv.reqs.lock().unwrap()[0].clone();
    assert_eq!(
        seen.header("authorization").as_deref(),
        Some("Bearer sk-test-NEVER-IN-ARGV")
    );
    assert_eq!(seen.header("accept-encoding").as_deref(), Some("identity"));
    assert_eq!(seen.header("user-agent").as_deref(), Some("KillerLang/2.1"));
}

#[test]
fn the_ssrf_guard_and_header_checks_still_run_first() {
    let srv = echo();
    let mut s = spec("GET", &srv.url("/"));
    s.allow_private = false;
    let e = exec(&s).unwrap_err();
    assert!(e.contains("SSRF"), "{e}");
    let mut s = spec("GET", &srv.url("/"));
    s.headers.push(("X-A".into(), "v\r\nEvil: 1".into()));
    assert!(exec(&s).unwrap_err().contains("invalid header"));
    assert!(exec(&spec("GET", "http://example.com/"))
        .unwrap_err()
        .contains("HTTPS is required"));
    assert_eq!(srv.count(), 0);
}

// ------------------------------------------------------------------------------------- tests through the CLI

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!(
        "killer_hn_{}_{}_{}",
        tag,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// Run a script with `killer_super`; proxy / CA / curl-switch variables are cleared first, then `env` applied.
fn killer(src: &str, env: &[(&str, &str)]) -> (bool, String, String) {
    let d = temp_dir("run");
    let path = d.0.join("t.killer");
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in [
        "https_proxy",
        "HTTPS_PROXY",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
        "no_proxy",
        "NO_PROXY",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "KILLER_HTTP_CURL",
        "KILLER_CURL",
    ] {
        cmd.env_remove(k);
    }
    cmd.env("KILLER_ALLOW_PRIVATE_NET", "1")
        .env("KILLER_CACHE_DIR", d.0.join("cache"));
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    let norm = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n").trim().to_string();
    (o.status.success(), norm(&o.stdout), norm(&o.stderr))
}

fn get_script(url: &str, extra: &str) -> String {
    format!(
        "try {{\n  r = http_request({{\"url\": \"{}\", \"timeout\": 10{}}})\n  println(r[\"status\"], r[\"body\"])\n}} catch e {{\n  println(\"ERR \" + str(e))\n}}\n",
        url, extra
    )
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg(if tool == "openssl" { "version" } else { "--version" })
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// A test CA (ca.pem) and a server certificate it signed for localhost, 127.0.0.1, proxied.killer.invalid and the
/// provider hosts the #95 tests reach through a proxy. `.curlrc` / `_curlrc` name the CA for curl (schannel curl
/// ignores CURL_CA_BUNDLE): point CURL_HOME at the directory.
fn pki() -> Option<Dir> {
    if !have("openssl") {
        eprintln!("openssl not found: skipping");
        return None;
    }
    let d = temp_dir("pki");
    std::fs::write(
        d.0.join("o.cnf"),
        "[req]\ndistinguished_name = dn\nprompt = no\n[dn]\nCN = unused\n[leaf]\nbasicConstraints = CA:FALSE\n\
         keyUsage = critical,digitalSignature,keyEncipherment\nextendedKeyUsage = serverAuth\n\
         subjectAltName = DNS:localhost,DNS:proxied.killer.invalid,DNS:api.duckduckgo.com,DNS:api.openai.com,\
         DNS:api.anthropic.com,IP:127.0.0.1\n",
    )
    .unwrap();
    let ossl = |args: &[&str]| {
        let o = Command::new("openssl")
            .env("MSYS_NO_PATHCONV", "1")
            .env("OPENSSL_CONF", d.0.join("o.cnf"))
            .current_dir(&d.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "openssl {:?}: {}",
            args,
            String::from_utf8_lossy(&o.stderr)
        );
    };
    let ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"];
    let mut a = vec!["req", "-x509"];
    a.extend(ec);
    a.extend([
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "3650",
        "-subj",
        "/CN=Killer Test CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]);
    ossl(&a);
    let mut a = vec!["req"];
    a.extend(ec);
    a.extend(["-keyout", "leaf.key", "-out", "leaf.csr", "-subj", "/CN=localhost"]);
    ossl(&a);
    ossl(&[
        "x509",
        "-req",
        "-in",
        "leaf.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "leaf.pem",
        "-days",
        "365",
        "-extfile",
        "o.cnf",
        "-extensions",
        "leaf",
    ]);
    let ca = d.0.join("ca.pem").to_string_lossy().replace('\\', "/");
    for rc in [".curlrc", "_curlrc"] {
        std::fs::write(d.0.join(rc), format!("cacert = \"{}\"\n", ca)).unwrap();
    }
    Some(d)
}

/// An HTTPS echo server (rustls) with the leaf certificate of `pki`; counts TCP connections.
fn tls_server(pki: &Path) -> (u16, Arc<AtomicUsize>) {
    tls_server_with(pki, |req| (200, format!("secure {}", req.path()).into_bytes()))
}

/// An HTTPS server whose `handler` gives (status, body) for each request; counts TCP connections.
fn tls_server_with<F>(pki: &Path, handler: F) -> (u16, Arc<AtomicUsize>)
where
    F: Fn(&Req) -> (u16, Vec<u8>) + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(pki.join("leaf.pem"))
        .unwrap()
        .map(|c| c.unwrap())
        .collect();
    let key = PrivateKeyDer::from_pem_file(pki.join("leaf.key")).unwrap();
    let cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap(),
    );
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let conns = Arc::new(AtomicUsize::new(0));
    let c2 = conns.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            c2.fetch_add(1, Ordering::SeqCst);
            let cfg = cfg.clone();
            let handler = handler.clone();
            std::thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(cfg) else {
                    return;
                };
                let mut tls = rustls::StreamOwned::new(conn, s);
                loop {
                    let mut rd = BufReader::new(&mut tls);
                    let Some(req) = read_req(&mut rd) else { return };
                    drop(rd);
                    let (status, body) = handler(&req);
                    let head = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\n\r\n", status, body.len());
                    if tls
                        .write_all(head.as_bytes())
                        .and_then(|_| tls.write_all(&body))
                        .is_err()
                    {
                        return;
                    }
                    let _ = tls.flush();
                }
            });
        }
    });
    (port, conns)
}

#[test]
fn https_is_verified_against_the_ca_bundle_and_insecure_warns() {
    let Some(p) = pki() else { return };
    let (port, conns) = tls_server(&p.0);
    let ca = p.0.join("ca.pem").to_string_lossy().to_string();
    let url = format!("https://127.0.0.1:{}/a", port);
    // the test CA is in no trust store: refused
    let (_, out, _) = killer(&get_script(&url, ""), &[]);
    assert!(
        out.starts_with("ERR") && out.contains("certificate verify failed"),
        "{out}"
    );
    // CURL_CA_BUNDLE (or SSL_CERT_FILE) adds it
    let (_, out, err) = killer(&get_script(&url, ""), &[("CURL_CA_BUNDLE", &ca)]);
    assert_eq!(out, "200 secure /a", "{err}");
    let (_, out, _) = killer(&get_script(&url, ""), &[("SSL_CERT_FILE", &ca)]);
    assert_eq!(out, "200 secure /a");
    // a CA file that does not exist is an error, not a silent fallback
    let (_, out, _) = killer(&get_script(&url, ""), &[("CURL_CA_BUNDLE", "/no/such/ca.pem")]);
    assert!(out.starts_with("ERR") && out.contains("certificate file"), "{out}");
    // insecure: true works without the CA and names the host on stderr
    let (_, out, err) = killer(&get_script(&url, ", \"insecure\": true"), &[]);
    assert_eq!(out, "200 secure /a");
    assert!(
        err.contains("TLS certificate verification is DISABLED for 127.0.0.1"),
        "{err}"
    );
    // keep-alive over TLS: five requests, one connection
    let before = conns.load(Ordering::SeqCst);
    let src = format!(
        "for i in range(5) {{\n  r = http_request({{\"url\": \"https://127.0.0.1:{}/k\" + str(i), \"timeout\": 10}})\n  println(r[\"body\"])\n}}\n",
        port
    );
    let (_, out, err) = killer(&src, &[("CURL_CA_BUNDLE", &ca)]);
    assert_eq!(
        out, "secure /k0\nsecure /k1\nsecure /k2\nsecure /k3\nsecure /k4",
        "{err}"
    );
    assert_eq!(conns.load(Ordering::SeqCst) - before, 1);
}

/// A tiny proxy: CONNECT is tunnelled to 127.0.0.1:`tls_port` whatever host it names; an absolute-form request is
/// answered by the proxy itself with its request line. Records every request head it receives.
fn proxy(tls_port: u16) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = s2.clone();
            std::thread::spawn(move || {
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let Some(req) = read_req(&mut rd) else { return };
                seen.lock().unwrap().push(req.head.clone());
                let line = req.head.lines().next().unwrap_or("").to_string();
                if line.starts_with("CONNECT ") {
                    let Ok(up) = TcpStream::connect(("127.0.0.1", tls_port)) else {
                        return;
                    };
                    let _ = s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
                    let (mut a, mut b) = (up.try_clone().unwrap(), s.try_clone().unwrap());
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut b, &mut a);
                        let _ = a.shutdown(std::net::Shutdown::Write);
                    });
                    let mut up = up;
                    let _ = std::io::copy(&mut up, &mut s);
                    let _ = s.shutdown(std::net::Shutdown::Write);
                } else {
                    let body = format!("via {}", line);
                    reply(&mut s, "200 OK", "Connection: close\r\n", body.as_bytes());
                }
            });
        }
    });
    (port, seen)
}

#[test]
fn proxies_are_used_with_connect_and_absolute_form_and_no_proxy_is_honoured() {
    let Some(p) = pki() else { return };
    let (tls_port, _) = tls_server(&p.0);
    let (pport, seen) = proxy(tls_port);
    let ca = p.0.join("ca.pem").to_string_lossy().to_string();
    let proxy_url = format!("http://user:pw@127.0.0.1:{}", pport);
    // https through CONNECT; the proxy resolves the name, the certificate is checked for it
    let url = format!("https://proxied.killer.invalid:{}/p", tls_port);
    let (_, out, err) = killer(
        &get_script(&url, ""),
        &[("HTTPS_PROXY", &proxy_url), ("CURL_CA_BUNDLE", &ca)],
    );
    assert_eq!(out, "200 secure /p", "{err}");
    {
        let g = seen.lock().unwrap();
        let h = g.last().unwrap();
        assert!(
            h.starts_with(&format!("CONNECT proxied.killer.invalid:{} HTTP/1.1", tls_port)),
            "{h}"
        );
        assert!(h.contains("Proxy-Authorization: Basic dXNlcjpwdw=="), "{h}");
    }
    // plain http through the proxy: absolute-form request line
    let url = "http://proxied.killer.invalid:81/x?q=1";
    let (_, out, _) = killer(
        &get_script(url, ", \"allow_http\": true"),
        &[("HTTP_PROXY", &proxy_url)],
    );
    assert_eq!(out, "200 via GET http://proxied.killer.invalid:81/x?q=1 HTTP/1.1");
    // NO_PROXY sends it direct (and the name does not resolve)
    let n = seen.lock().unwrap().len();
    let (_, out, _) = killer(
        &get_script(url, ", \"allow_http\": true"),
        &[("HTTP_PROXY", &proxy_url), ("NO_PROXY", "localhost,.killer.invalid")],
    );
    assert!(out.starts_with("ERR") && out.contains("resolve"), "{out}");
    // loopback never goes through a proxy
    let srv = echo();
    let (_, out, _) = killer(&get_script(&srv.url("/direct"), ""), &[("HTTP_PROXY", &proxy_url)]);
    assert_eq!(out, "200 GET /direct");
    assert_eq!(seen.lock().unwrap().len(), n, "the proxy saw no request for these two");
}

/// An OpenAI-compatible embeddings endpoint and a few plain routes.
fn ai_server() -> Server {
    Server::start(|r, s, _| {
        match r.path() {
            p if p.ends_with("/embeddings") => reply(
                s,
                "200 OK",
                "Content-Type: application/json\r\n",
                br#"{"object":"list","data":[{"index":0,"embedding":[0.25,0.5,0.75]}]}"#,
            ),
            "/missing" => reply(s, "404 Not Found", "X-Test: nope\r\n", b"{\"error\":\"missing\"}"),
            _ => {
                let b = format!("{} {}", r.path(), String::from_utf8_lossy(&r.body));
                reply(s, "200 OK", "X-Test: yes\r\n", b.as_bytes());
            }
        }
        true
    })
}

fn embed_script(port: u16) -> String {
    format!(
        "v = llm_embed({{\"provider\": \"openai_compatible\", \"base_url\": \"http://127.0.0.1:{}/v1\", \"model\": \"m\", \"key\": \"sk-test-SECRET-79\", \"cache\": false}}, \"hello\")\nprintln(v)\n",
        port
    )
}

#[test]
fn no_process_is_started_for_a_request_with_an_api_key() {
    // with curl made unavailable the request still works: nothing was started, so no argument list could hold the
    // key; the key reached the server in the Authorization header
    let srv = ai_server();
    let nocurl = std::env::temp_dir().join("killer_no_such_curl_79.exe");
    let nocurl = nocurl.to_string_lossy().to_string();
    let (_, out, err) = killer(&embed_script(srv.port), &[("KILLER_CURL", &nocurl)]);
    assert_eq!(out, "[0.25, 0.5, 0.75]", "{err}");
    let seen = srv.reqs.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        seen.header("authorization").as_deref(),
        Some("Bearer sk-test-SECRET-79")
    );
    // the switch really selects curl: the same run now fails for want of it
    let (_, out, err) = killer(
        &embed_script(srv.port),
        &[("KILLER_CURL", &nocurl), ("KILLER_HTTP_CURL", "1")],
    );
    assert!(format!("{out}{err}").contains("curl"), "{out} {err}");
    assert!(
        !format!("{out}{err}").contains("sk-test-SECRET-79"),
        "the key leaked into a message"
    );
}

#[test]
fn killer_http_curl_gives_the_same_results() {
    if !have("curl") {
        eprintln!("curl not found: skipping");
        return;
    }
    let srv = ai_server();
    let base = format!("http://127.0.0.1:{}", srv.port);
    let src = format!(
        "r = http_request({{\"url\": \"{b}/get?x=1\", \"timeout\": 10}})\nprintln(r[\"status\"], r[\"body\"], r[\"headers\"][\"x-test\"])\n\
         r = http_request({{\"method\": \"POST\", \"url\": \"{b}/post\", \"body\": {{\"a\": 1}}, \"timeout\": 10}})\nprintln(r[\"status\"], r[\"body\"])\n\
         r = http_request({{\"url\": \"{b}/missing\", \"timeout\": 10}})\nprintln(r[\"status\"], r[\"body\"], r[\"headers\"][\"x-test\"])\n\
         println(http_get(\"{b}/plain\"))\nprintln(http_status(\"{b}/missing\"))\n\
         println(http_post_json(\"{b}/pj\", {{\"k\": \"v\"}}))\n{e}",
        b = base,
        e = embed_script(srv.port)
    );
    let (_, native, e1) = killer(&src, &[]);
    let (_, curl, e2) = killer(&src, &[("KILLER_HTTP_CURL", "1")]);
    assert!(native.contains("200 /get?x=1"), "{native} {e1}");
    assert_eq!(native, curl, "native:\n{native}\n{e1}\ncurl:\n{curl}\n{e2}");
}

// ------------------------------------------------------------------------------------------- #95: stream idle limit

/// Sends the head and one event, then nothing for `stall_ms` (the connection stays open).
fn stalling_sse_server(stall_ms: u64) -> Server {
    Server::start(move |_, s, _| {
        let _ =
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n");
        let ev = "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\n";
        let _ = s.write_all(format!("{:x}\r\n{}\r\n", ev.len(), ev).as_bytes());
        let _ = s.flush();
        std::thread::sleep(Duration::from_millis(stall_ms));
        false
    })
}

/// `bound_ms`: the native read fails after the 1 s limit; curl averages the rate over a window of a few seconds,
/// so its `--speed-time 1` fires after about 7 s.
fn stall_script(port: u16, bound_ms: u64) -> String {
    format!(
        "t = time_ms()\ngot = []\ntry {{\n  for c in llm_stream({{\"provider\": \"compat\", \"base_url\": \"http://127.0.0.1:{}/v1\", \"timeout\": 60, \"idle_timeout\": 1}}, \"x\") {{\n    push(got, c)\n  }}\n  println(\"no error\")\n}} catch e {{\n  println(got, str(e))\n}}\nprintln(time_ms() - t < {})\n",
        port, bound_ms
    )
}

#[test]
fn a_stream_that_stalls_fails_at_the_idle_limit_not_the_whole_timeout() {
    let srv = stalling_sse_server(15_000);
    use killer_native::llm_stream::{build_plan, StreamSource};
    use killer_native::value::{SharedDict, Value};
    let base = format!("http://127.0.0.1:{}/v1", srv.port);
    let o = SharedDict::from_pairs(vec![
        ("provider".to_string(), Value::Str("openai_compatible".into())),
        ("model".to_string(), Value::Str("m".into())),
        ("base_url".to_string(), Value::Str(base.as_str().into())),
        ("timeout".to_string(), Value::Number(60.0)),
        ("idle_timeout".to_string(), Value::Number(1.0)),
    ]);
    let plan = build_plan(&o, &[("user".to_string(), "hi".to_string())]).unwrap();
    let before = curl_spawns();
    let t = Instant::now();
    let mut src = StreamSource::start(plan).unwrap();
    assert_eq!(src.next_chunk().unwrap().as_deref(), Some("one"));
    let e = src.next_chunk().unwrap_err();
    let took = t.elapsed();
    assert!(e.contains("Operation too slow"), "{e}");
    assert!(
        took >= Duration::from_millis(900) && took < Duration::from_secs(5),
        "failed after {took:?}"
    );
    assert_eq!(curl_spawns(), before, "a stream must not start curl");
}

#[test]
fn the_idle_limit_is_the_same_through_the_script_and_with_killer_http_curl() {
    let srv = stalling_sse_server(15_000);
    let (_, out, err) = killer(&stall_script(srv.port, 5000), &[]);
    assert!(
        out.starts_with("[one] HTTP request failed: Operation too slow"),
        "{out} {err}"
    );
    assert!(out.ends_with("true"), "{out} {err}");
    if !have("curl") {
        eprintln!("curl not found: skipping the curl half");
        return;
    }
    let srv = stalling_sse_server(30_000);
    let (_, out, err) = killer(&stall_script(srv.port, 20000), &[("KILLER_HTTP_CURL", "1")]);
    assert!(
        out.starts_with("[one] HTTP request failed:") && out.contains("Operation too slow"),
        "{out} {err}"
    );
    assert!(out.ends_with("true"), "{out} {err}");
}

// ------------------------------------------------------------------------------------------- #95: http_download

const BIG: usize = 5 * 1024 * 1024;

fn big_body() -> Vec<u8> {
    (0..BIG).map(|i| (i % 251) as u8).collect()
}

/// Routes for the download tests (see each arm).
fn file_server() -> Server {
    let big = Arc::new(big_body());
    let srv_port = Arc::new(Mutex::new(0u16));
    let p2 = srv_port.clone();
    let srv = Server::start(move |r, s, _| {
        let port = *p2.lock().unwrap();
        match r.path() {
            "/big" => reply(s, "200 OK", "Content-Type: application/octet-stream\r\n", &big),
            "/chunked" => {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                for _ in 0..3 {
                    let _ = s.write_all(format!("{:x}\r\n{}\r\n", 1000, "c".repeat(1000)).as_bytes());
                }
                let _ = s.write_all(b"0\r\n\r\n");
            }
            "/r1" => reply(s, "302 Found", "Location: /r2\r\n", b"moved"),
            "/r2" => reply(
                s,
                "301 Moved Permanently",
                &format!("Location: http://127.0.0.1:{}/file\r\n", port),
                b"",
            ),
            "/file" => reply(s, "200 OK", "", b"hello file"),
            "/meta" => reply(
                s,
                "302 Found",
                "Location: http://169.254.169.254/latest/meta-data/\r\n",
                b"",
            ),
            "/loop" => reply(s, "302 Found", "Location: /loop\r\n", b""),
            "/stall" => {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");
                let _ = s.flush();
                std::thread::sleep(Duration::from_secs(6));
                return false;
            }
            "/huge" => {
                // claims 2 GiB, more than http_download's 1 GiB limit
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2147483648\r\n\r\nxyz");
                return false;
            }
            _ => reply(s, "404 Not Found", "", b"no such file"),
        }
        true
    });
    *srv_port.lock().unwrap() = srv.port;
    srv
}

fn part_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".part"))
        .collect()
}

use killer_native::http_req::download;

#[test]
fn download_writes_a_temp_file_and_renames_it_without_starting_curl() {
    let srv = file_server();
    let d = temp_dir("dl");
    let dest = d.0.join("out.bin");
    std::fs::write(&dest, b"old").unwrap();
    let before = curl_spawns();
    let n = download(&spec("GET", &srv.url("/big")), &dest.to_string_lossy(), 5, 1 << 30).unwrap();
    assert_eq!(n as usize, BIG);
    assert!(
        std::fs::read(&dest).unwrap() == big_body(),
        "the file differs from the body"
    );
    let n = download(&spec("GET", &srv.url("/chunked")), &dest.to_string_lossy(), 5, 1 << 30).unwrap();
    assert_eq!((n, std::fs::read(&dest).unwrap().len()), (3000, 3000));
    assert!(part_files(&d.0).is_empty(), "{:?}", part_files(&d.0));
    assert_eq!(curl_spawns(), before, "no curl process may be started");
}

#[test]
fn download_size_limit_leaves_the_destination_untouched() {
    let srv = file_server();
    let d = temp_dir("dlmax");
    let dest = d.0.join("out.bin");
    let dest_s = dest.to_string_lossy().to_string();
    std::fs::write(&dest, b"old").unwrap();
    // declared too large: refused before the body is read
    let e = download(&spec("GET", &srv.url("/big")), &dest_s, 5, 1000).unwrap_err();
    assert_eq!(e, "response larger than 1000 bytes");
    // chunked: refused once the count passes the limit
    let e = download(&spec("GET", &srv.url("/chunked")), &dest_s, 5, 1500).unwrap_err();
    assert_eq!(e, "response larger than 1500 bytes");
    assert_eq!(std::fs::read(&dest).unwrap(), b"old");
    assert!(part_files(&d.0).is_empty(), "{:?}", part_files(&d.0));
}

#[test]
fn download_follows_redirects_through_the_ssrf_guard() {
    let srv = file_server();
    let d = temp_dir("dlr");
    let dest = d.0.join("f.txt");
    let dest_s = dest.to_string_lossy().to_string();
    download(&spec("GET", &srv.url("/r1")), &dest_s, 5, 1 << 20).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello file");
    let seen = srv.count();
    // to the metadata address: refused before anything connects to it (allow_private does not unlock it)
    let e = download(&spec("GET", &srv.url("/meta")), &dest_s, 5, 1 << 20).unwrap_err();
    assert!(e.contains("169.254.169.254") && e.contains("blocked (SSRF)"), "{e}");
    assert_eq!(srv.count(), seen + 1);
    let e = download(&spec("GET", &srv.url("/loop")), &dest_s, 5, 1 << 20).unwrap_err();
    assert_eq!(e, "too many redirects (more than 5)");
    // a private address without allow_private (and without KILLER_ALLOW_PRIVATE_NET)
    let mut s = spec("GET", "http://10.255.255.1/x");
    s.allow_private = false;
    s.allow_http = true;
    let t = Instant::now();
    let e = download(&s, &dest_s, 5, 1 << 20).unwrap_err();
    assert!(e.contains("10.255.255.1") && e.contains("blocked (SSRF)"), "{e}");
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "it tried to connect: {:?}",
        t.elapsed()
    );
    assert_eq!(
        std::fs::read(&dest).unwrap(),
        b"hello file",
        "a failed download changed the file"
    );
    assert!(part_files(&d.0).is_empty(), "{:?}", part_files(&d.0));
}

#[test]
fn download_timeout_is_a_deadline() {
    let srv = file_server();
    let d = temp_dir("dlt");
    let dest = d.0.join("f.txt");
    let mut s = spec("GET", &srv.url("/stall"));
    s.timeout_s = 1.0;
    let t = Instant::now();
    let e = download(&s, &dest.to_string_lossy(), 5, 1 << 20).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert!(!dest.exists() && part_files(&d.0).is_empty());
}

fn download_script(base: &str, dir: &str) -> String {
    let mut s = String::new();
    for (path, file) in [
        ("/big", "big.bin"),
        ("/huge", "huge.bin"),
        ("/meta", "meta.bin"),
        ("/r1", "r.txt"),
        ("/missing", "404.txt"),
    ] {
        s.push_str(&format!("println(http_download(\"{base}{path}\", \"{dir}/{file}\"))\n"));
    }
    s.push_str(&format!(
        "r = http_download(\"{base}/stall\", \"{dir}/stall.txt\", 1)\nprintln(contains(r, \"timed out\"))\n"
    ));
    s
}

#[test]
fn http_download_is_in_process_and_killer_http_curl_gives_the_same_results() {
    let srv = file_server();
    let base = format!("http://127.0.0.1:{}", srv.port);
    let run = |env: &[(&str, &str)]| {
        let d = temp_dir("dlcli");
        let dir = d.0.to_string_lossy().replace('\\', "/");
        let (_, out, err) = killer(&download_script(&base, &dir), env);
        let files: Vec<(String, Vec<u8>)> = ["big.bin", "huge.bin", "meta.bin", "r.txt", "404.txt", "stall.txt"]
            .iter()
            .map(|f| (f.to_string(), std::fs::read(d.0.join(f)).unwrap_or_default()))
            .collect();
        (out.replace(&dir, "D"), err, files, part_files(&d.0))
    };
    let nocurl = std::env::temp_dir().join("killer_no_such_curl_95.exe");
    let nocurl = nocurl.to_string_lossy().to_string();
    // curl made unavailable: still works, so nothing was started
    let (native, err, files, parts) = run(&[("KILLER_CURL", &nocurl)]);
    assert_eq!(
        native,
        "Downloaded to: D/big.bin\n\
         HTTP Error: response larger than 1073741824 bytes\n\
         HTTP Error: Security: 169.254.169.254 is a link-local / cloud-metadata address and is blocked (SSRF). Set KILLER_ALLOW_METADATA_NET=1 only if you really mean it.\n\
         Downloaded to: D/r.txt\n\
         Downloaded to: D/404.txt\n\
         true",
        "{err}"
    );
    assert!(files[0].1 == big_body(), "big.bin differs");
    assert_eq!(files[3].1, b"hello file");
    assert_eq!(
        files[4].1, b"no such file",
        "as before, an error page is saved like any body"
    );
    assert!(files[1].1.is_empty() && files[2].1.is_empty() && files[5].1.is_empty());
    assert!(parts.is_empty(), "{parts:?}");
    // the switch really selects curl: the same run now fails for want of it
    let (out, _, _, _) = run(&[("KILLER_CURL", &nocurl), ("KILLER_HTTP_CURL", "1")]);
    assert!(out.starts_with("HTTP Error: curl"), "{out}");
    if !have("curl") {
        eprintln!("curl not found: skipping the curl comparison");
        return;
    }
    let (curl, err, cfiles, parts) = run(&[("KILLER_HTTP_CURL", "1")]);
    assert_eq!(native, curl, "native:\n{native}\ncurl:\n{curl}\n{err}");
    assert!(files == cfiles, "the files differ between the two paths");
    assert!(parts.is_empty(), "{parts:?}");
}

// ------------------------------------------------------------------------------------------- #95: web lookups

use killer_native::llm::{web_fetch, web_spec, WEB_MAX_BYTES};

fn web_local(srv: &Server, path: &str, form: Option<&str>) -> ReqSpec {
    let mut s = web_spec(&srv.url(path), form, 10, "KillerTest/95");
    s.allow_private = true;
    s
}

#[test]
fn web_lookups_are_in_process_and_keep_the_guards_and_limits() {
    let srv = file_server();
    let before = curl_spawns();
    assert_eq!(web_fetch(&web_local(&srv, "/file", None)).unwrap(), "hello file");
    let seen = srv.reqs.lock().unwrap().last().unwrap().clone();
    assert_eq!(seen.header("user-agent").as_deref(), Some("KillerTest/95"));
    assert_eq!(seen.header("accept-language").as_deref(), Some("en-US,en;q=0.9"));
    assert_eq!(seen.header("accept-encoding").as_deref(), Some("identity"));
    // redirects are followed; the body is returned whatever the status (as curl --fail-with-body printed it)
    assert_eq!(web_fetch(&web_local(&srv, "/r1", None)).unwrap(), "hello file");
    assert_eq!(web_fetch(&web_local(&srv, "/missing", None)).unwrap(), "no such file");
    // the size limit
    let e = web_fetch(&web_local(&srv, "/huge", None)).unwrap_err();
    assert_eq!(e, format!("response larger than {} bytes", WEB_MAX_BYTES));
    // the SSRF guard: a redirect to the metadata address, a private address, plain http to a public host
    let e = web_fetch(&web_local(&srv, "/meta", None)).unwrap_err();
    assert!(e.contains("169.254.169.254") && e.contains("blocked (SSRF)"), "{e}");
    let mut p = web_spec("http://10.255.255.1/", None, 10, "x");
    p.allow_http = true;
    let t = Instant::now();
    let e = web_fetch(&p).unwrap_err();
    assert!(e.contains("10.255.255.1") && e.contains("blocked (SSRF)"), "{e}");
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "it tried to connect: {:?}",
        t.elapsed()
    );
    let e = web_fetch(&web_spec("http://example.com/", None, 10, "x")).unwrap_err();
    assert!(e.contains("HTTPS is required"), "{e}");
    // the timeout
    let mut s = web_local(&srv, "/stall", None);
    s.timeout_s = 1.0;
    let t = Instant::now();
    let e = web_fetch(&s).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert_eq!(curl_spawns(), before, "no curl process may be started");
}

/// "<method> <body> auth=<Authorization>" for /echo; /form 303s to /echo; /keep 307s to `other`'s /echo.
fn form_server(other: Option<u16>) -> Server {
    Server::start(move |r, s, _| {
        match r.path() {
            "/form" => reply(s, "303 See Other", "Location: /echo\r\n", b""),
            "/keep" => reply(
                s,
                "307 Temporary Redirect",
                &format!("Location: http://127.0.0.1:{}/echo\r\n", other.unwrap_or(1)),
                b"",
            ),
            _ => {
                let m = r.head.split_whitespace().next().unwrap_or("").to_string();
                let b = format!(
                    "{} {} auth={}",
                    m,
                    String::from_utf8_lossy(&r.body),
                    r.header("authorization").unwrap_or_default()
                );
                reply(s, "200 OK", "", b.as_bytes());
            }
        }
        true
    })
}

#[test]
fn web_form_posts_follow_curl_redirect_rules_and_drop_credentials_across_hosts() {
    let other = form_server(None);
    let srv = form_server(Some(other.port));
    let auth = ("Authorization".to_string(), "Bearer k95".to_string());
    let mut f = web_local(&srv, "/form", Some("q=a+b"));
    f.headers.push(auth.clone());
    // 303 after a POST: a GET without the body; same host, so the header stays
    assert_eq!(web_fetch(&f).unwrap(), "GET  auth=Bearer k95");
    let first = srv.reqs.lock().unwrap()[0].clone();
    assert!(first.head.starts_with("POST /form "), "{}", first.head);
    assert_eq!(first.body, b"q=a+b");
    assert_eq!(
        first.header("content-type").as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    // 307 to another server: method and body kept, the credential dropped
    let mut k = web_local(&srv, "/keep", Some("q=1"));
    k.headers.push(auth);
    assert_eq!(web_fetch(&k).unwrap(), "POST q=1 auth=");
}

/// A DuckDuckGo instant-answer mock for `native_think` (each lookup is one request).
fn ddg_tls(pki: &Path) -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let (port, _) = tls_server_with(pki, move |req| {
        h2.fetch_add(1, Ordering::SeqCst);
        if req.path().starts_with("/?q=") {
            (
                200,
                br#"{"AbstractText":"Zorblax Quentin is a test person. Nothing more is known."}"#.to_vec(),
            )
        } else {
            (404, b"{}".to_vec())
        }
    });
    (port, hits)
}

#[test]
fn web_lookups_through_a_proxy_start_no_process_and_match_killer_http_curl() {
    let Some(p) = pki() else { return };
    let (tls_port, hits) = ddg_tls(&p.0);
    let (pport, seen) = proxy(tls_port);
    let ca = p.0.join("ca.pem").to_string_lossy().to_string();
    let home = p.0.to_string_lossy().to_string();
    let proxy_url = format!("http://127.0.0.1:{}", pport);
    let src = "for i in range(3) {\n  println(native_think(\"Who is Zorblax Quentin\" + str(i) + \"?\"))\n}\n";
    let nocurl = std::env::temp_dir().join("killer_no_such_curl_95w.exe");
    let nocurl = nocurl.to_string_lossy().to_string();
    let env = |extra: &[(&'static str, String)]| {
        let mut v = vec![
            ("HTTPS_PROXY", proxy_url.clone()),
            ("CURL_CA_BUNDLE", ca.clone()),
            ("CURL_HOME", home.clone()),
        ];
        v.extend(extra.iter().cloned());
        v
    };
    let run = |e: Vec<(&str, String)>| {
        let e: Vec<(&str, &str)> = e.iter().map(|(k, v)| (*k, v.as_str())).collect();
        killer(src, &e)
    };
    let (_, native, err) = run(env(&[("KILLER_CURL", nocurl.clone())]));
    let answers = native
        .lines()
        .filter(|l| *l == "Zorblax Quentin is a test person. Nothing more is known.")
        .count();
    assert_eq!(answers, 3, "{native}\n{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 3, "one lookup per question");
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|h| h.starts_with("CONNECT api.duckduckgo.com:443 ")),
        "{:?}",
        seen.lock().unwrap()
    );
    if !have("curl") {
        eprintln!("curl not found: skipping the curl comparison");
        return;
    }
    let (_, curl, err) = run(env(&[("KILLER_HTTP_CURL", "1".to_string())]));
    assert_eq!(native, curl, "native:\n{native}\ncurl:\n{curl}\n{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 6);
}

// ------------------------------------------------------------------------------------------- #95: image / vision

/// The OpenAI images and chat endpoints and the Anthropic messages endpoint, answering only with the right key.
fn api_tls(pki: &Path) -> (u16, Arc<Mutex<Vec<Req>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let (port, _) = tls_server_with(pki, move |req| {
        s2.lock().unwrap().push(req.clone());
        let bearer = req.header("authorization").unwrap_or_default();
        let body: &[u8] = match req.path() {
            "/v1/images/generations" if bearer == "Bearer sk-test-SECRET-95img" => {
                br#"{"created":1,"data":[{"url":"https://img.test/fox.png","revised_prompt":"a red fox"}]}"#
            }
            "/v1/chat/completions" if bearer == "Bearer sk-test-SECRET-95vo" => {
                br#"{"choices":[{"message":{"role":"assistant","content":"It is blue."}}]}"#
            }
            "/v1/messages" if req.header("x-api-key").as_deref() == Some("sk-ant-SECRET-95va") => {
                br#"{"content":[{"type":"text","text":"A red square."}]}"#
            }
            _ => return (401, br#"{"error":{"message":"bad key"}}"#.to_vec()),
        };
        (200, body.to_vec())
    });
    (port, seen)
}

/// A 1x1 PNG.
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8,
    2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE, 0, 0, 0, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0,
    0, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn image_and_vision_calls_start_no_process_and_match_killer_http_curl() {
    let Some(p) = pki() else { return };
    let (tls_port, seen) = api_tls(&p.0);
    let (pport, _) = proxy(tls_port);
    let img = p.0.join("one.png");
    std::fs::write(&img, PNG_1X1).unwrap();
    let img = img.to_string_lossy().replace('\\', "/");
    let src = format!(
        "r = kala_generate_image(\"a red fox\")\nprintln(contains(r, \"https://img.test/fox.png\"), contains(r, \"DALL-E 3\"))\n\
         kala_set_llm(\"openai\", \"sk-test-SECRET-95vo\", \"gpt-4o\")\nprintln(khlm_vision(\"{img}\", \"What colour?\"))\n\
         kala_set_llm(\"anthropic\", \"sk-ant-SECRET-95va\", \"claude-x\")\nprintln(khlm_vision(\"{img}\", \"What colour?\"))\n"
    );
    let nocurl = std::env::temp_dir().join("killer_no_such_curl_95i.exe");
    let nocurl = nocurl.to_string_lossy().to_string();
    let proxy_url = format!("http://127.0.0.1:{}", pport);
    let ca = p.0.join("ca.pem").to_string_lossy().to_string();
    let home = p.0.to_string_lossy().to_string();
    let base = [
        ("HTTPS_PROXY", proxy_url.as_str()),
        ("CURL_CA_BUNDLE", ca.as_str()),
        ("CURL_HOME", home.as_str()),
        ("OPENAI_API_KEY", "sk-test-SECRET-95img"),
        ("STABILITY_API_KEY", ""),
        ("RUNWAY_API_KEY", ""),
    ];
    let mut env = base.to_vec();
    env.push(("KILLER_CURL", nocurl.as_str()));
    let (_, native, err) = killer(&src, &env);
    assert!(native.starts_with("true true\n"), "{native}\n{err}");
    assert!(
        native.contains("Vision (openai)") && native.contains("It is blue."),
        "{native}"
    );
    assert!(
        native.contains("Vision (anthropic)") && native.contains("A red square."),
        "{native}"
    );
    {
        let g = seen.lock().unwrap();
        assert_eq!(g.len(), 3, "{g:?}");
        // the image went in the request body, base64
        assert!(String::from_utf8_lossy(&g[2].body).contains("\"media_type\":\"image/png\""));
    }
    for secret in ["sk-test-SECRET-95img", "sk-test-SECRET-95vo", "sk-ant-SECRET-95va"] {
        assert!(!native.contains(secret) && !err.contains(secret), "{secret} leaked");
    }
    if !have("curl") {
        eprintln!("curl not found: skipping the curl comparison");
        return;
    }
    let mut env = base.to_vec();
    env.push(("KILLER_HTTP_CURL", "1"));
    let (_, curl, err) = killer(&src, &env);
    assert_eq!(native, curl, "native:\n{native}\ncurl:\n{curl}\n{err}");
    assert_eq!(seen.lock().unwrap().len(), 6);
}

#[test]
fn the_moved_helpers_start_no_process_of_their_own() {
    // every HTTP call of these modules goes through http_req (in-process, or curl with its config on stdin and
    // build_argv's fixed flags, unit-tested to hold no secret): none builds a command line itself
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for f in ["llm.rs", "image_gen.rs", "vision.rs", "http_client.rs"] {
        let text = std::fs::read_to_string(dir.join(f)).unwrap();
        for needle in ["Command::new", "tool_path::curl"] {
            assert!(!text.contains(needle), "src/{f} contains {needle}");
        }
    }
}
