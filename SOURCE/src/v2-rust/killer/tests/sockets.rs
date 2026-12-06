//! Real sockets: TCP, UDP and WebSocket builtins (`src/net_sock.rs`), all on 127.0.0.1 with OS-chosen ports.
mod common;
use common::proc::{self, Proc};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Longest wait for one line of server output, or for a process to exit.
const LIMIT: Duration = Duration::from_secs(180);

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn script(src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_sock_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    file
}

fn run(src: &str) -> (bool, String, String) {
    let file = script(src);
    let (st, out, err) = proc::output(
        Command::new(env!("CARGO_BIN_EXE_killer")).arg("run").arg(&file),
        "killer",
        LIMIT,
    );
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    let s = |t: String| t.replace("\r\n", "\n");
    (st.success(), s(out).trim_end().to_string(), s(err))
}

#[test]
fn tcp_listen_connect_accept_send_and_receive() {
    let (ok, out, err) = run(r#"l = tcp_listen("127.0.0.1:0")
c = tcp_connect(sock_addr(l))
s = tcp_accept(l)
sock_send(c, "hello\nworld")
println(sock_recv_line(s))
println(sock_recv(s, 100, 1000))
println(sock_recv(s, 100, 100))
sock_send(s, "pong")
println(sock_recv(c))
println(tcp_accept(l, 50))
sock_close(c)
println("[" + sock_recv(s) + "]")
"#);
    assert!(ok, "{err}");
    assert_eq!(out, "hello\nworld\nnull\npong\nnull\n[]");
}

#[test]
fn udp_send_and_receive_with_timeout() {
    let (ok, out, err) = run(r#"u = udp_bind("127.0.0.1:0")
v = udp_bind("127.0.0.1:0")
udp_send(u, sock_addr(v), "ping")
r = udp_recv(v, 100, 1000)
println(r["data"], r["from"] == sock_addr(u))
println(udp_recv(v, 100, 50))
"#);
    assert!(ok, "{err}");
    assert_eq!(out, "ping true\nnull");
}

#[test]
fn bad_handles_and_addresses_are_clear_errors() {
    for src in [
        "sock_send(99, \"x\")",
        "tcp_connect(\"not an address\")",
        "ws_connect(\"http://x\")",
        "ws_connect(\"wss://localhost/\")",
        "u = udp_bind(\"127.0.0.1:0\")\nsock_send(u, \"x\")",
    ] {
        let (ok, _, err) = run(src);
        assert!(!ok, "should fail: {src}");
        assert!(!err.is_empty());
    }
}

#[test]
fn websocket_echo_between_two_killer_processes() {
    let server_src = r#"l = tcp_listen("127.0.0.1:0")
println(sock_addr(l))
w = ws_accept(l, 20000)
m = ws_recv(w, 20000)
ws_send(w, "echo:" + m)
ws_send(w, repeat("y", 70000))
println(ws_recv(w, 20000))
"#;
    let file = script(server_src);
    let mut server = Proc::spawn(
        Command::new(env!("CARGO_BIN_EXE_killer"))
            .arg("run")
            .arg(&file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        "websocket server script",
    );
    let addr = server.line(LIMIT).trim().to_string();
    assert!(addr.starts_with("127.0.0.1:"), "server printed {addr:?}");

    let (ok, out, err) = run(&format!(
        r#"c = ws_connect("ws://{addr}/chat")
ws_send(c, "hi")
println(ws_recv(c, 20000))
println(len(ws_recv(c, 20000)))
ws_close(c)
"#
    ));
    assert!(ok, "{err}");
    assert_eq!(out, "echo:hi\n70000");
    // the server sees the close as the end of the conversation (null)
    assert_eq!(server.line(LIMIT).trim(), "null");
    assert!(server.wait(LIMIT).success());
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
}

// ---------------------------------------------------------------------------------------------
// TLS (through the system `openssl`): skipped when the tool is missing

fn have_openssl() -> bool {
    Command::new("openssl")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

struct TlsServer {
    child: std::process::Child,
    port: u16,
    cert: String,
    dir: PathBuf,
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn tls_server() -> TlsServer {
    let dir = std::env::temp_dir().join(format!(
        "killer_tls_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    let made = Command::new("openssl")
        .env("MSYS_NO_PATHCONV", "1")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(made.success(), "openssl could not make a test certificate");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("openssl")
        .args(["s_server", "-quiet", "-www", "-accept", &port.to_string()])
        .arg("-cert")
        .arg(&cert)
        .arg("-key")
        .arg(&key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // poll until openssl accepts (up to 60 s: it may start slowly while the rest of the suite runs)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    TlsServer {
        child,
        port,
        cert: cert.to_string_lossy().replace('\\', "/"),
        dir,
    }
}

#[test]
fn tls_connection_checks_the_certificate() {
    if !have_openssl() {
        eprintln!("skipped: openssl is not installed");
        return;
    }
    let s = tls_server();
    // trusted through ca_file: the request works
    let (ok, out, err) = run(&format!(
        "c = tcp_connect_tls(\"localhost:{}\", {{\"ca_file\": \"{}\"}})\nsock_send(c, \"GET / HTTP/1.0\\r\\n\\r\\n\")\nprintln(sock_recv_line(c, 10000))\nprintln(sock_peer(c))\nsock_close(c)\n",
        s.port, s.cert
    ));
    assert!(ok, "{err}");
    assert!(out.starts_with("HTTP/1.0 200"), "{out}");
    // not trusted: the connection is dropped and tls_error says why
    let (ok, out, err) = run(&format!(
        "c = tcp_connect_tls(\"localhost:{}\")\nsock_send(c, \"GET / HTTP/1.0\\r\\n\\r\\n\")\nprintln(\"[\" + str(sock_recv(c, 100, 10000)) + \"]\")\nprintln(contains(lower(tls_error(c)), \"verif\"))\n",
        s.port
    ));
    assert!(ok, "{err}");
    assert_eq!(out, "[]\ntrue");
}

#[test]
fn wss_to_an_untrusted_server_is_a_clear_error() {
    if !have_openssl() {
        eprintln!("skipped: openssl is not installed");
        return;
    }
    let s = tls_server();
    let (ok, _, err) = run(&format!("ws_connect(\"wss://localhost:{}/\")\n", s.port));
    assert!(!ok);
    assert!(
        err.contains("closed during the handshake") && err.contains("TLS"),
        "{err}"
    );
}

/// `localhost` may resolve to `::1` before `127.0.0.1` (GitHub's runners) or the other way round (many desktops):
/// a connection to `localhost` reaches a server listening on either one, whatever the order.
#[test]
fn connecting_to_localhost_tries_every_address_it_resolves_to() {
    use std::net::ToSocketAddrs;
    let resolved: Vec<_> = ("localhost", 1)
        .to_socket_addrs()
        .map(|a| a.collect())
        .unwrap_or_default();
    for listen in ["127.0.0.1:0", "[::1]:0"] {
        let v6 = listen.starts_with('[');
        if !resolved.iter().any(|a: &std::net::SocketAddr| a.is_ipv6() == v6)
            || std::net::TcpListener::bind(listen).is_err()
        {
            eprintln!("localhost does not resolve to {listen} here: skipping it");
            continue;
        }
        let (ok, out, err) = run(&format!(
            r#"l = tcp_listen("{listen}")
parts = split(sock_addr(l), ":")
c = tcp_connect("localhost:" + parts[len(parts) - 1], 5000)
s = tcp_accept(l, 5000)
sock_send(c, "hi\n")
println(sock_recv_line(s, 5000))
"#
        ));
        assert!(ok, "{listen}: {err}");
        assert_eq!(out, "hi", "{listen}");
    }
}
