//! TLS client certificate checks (`tcp_connect_tls`, `wss://`), for whichever TLS backend this build uses (the system
//! `openssl` helper by default, rustls with `--features tls-rustls`): a wrong host name, an expired certificate and an
//! untrusted self-signed certificate are all refused, a valid chain from a trusted test CA is accepted, and an
//! `insecure` option does not turn the checks off. The test certificates and the TLS server are made with the
//! `openssl` tool (its own minimal config file, so the system config does not matter); every test is skipped when
//! the tool is missing.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn have_openssl() -> bool {
    Command::new("openssl")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn openssl(dir: &Path, args: &[&str]) {
    let o = Command::new("openssl")
        .env("MSYS_NO_PATHCONV", "1")
        .env("OPENSSL_CONF", dir.join("ca.cnf"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "openssl {:?} failed: {}",
        args,
        String::from_utf8_lossy(&o.stderr)
    );
}

/// A test CA (ca.pem) and leaf certificates it signed: `good` (localhost, valid now), `other` (other.example, valid
/// now), `expired` (localhost, valid only in January 2020), and `self` (self-signed for localhost, not from the CA).
struct Pki {
    dir: Dir,
}

impl Pki {
    fn new() -> Pki {
        let dir = std::env::temp_dir().join(format!(
            "killer_tlsv_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let d = slash(&dir);
        let cnf = format!(
            "[req]\ndistinguished_name = dn\nprompt = no\n[dn]\nCN = unused\n[v3_ca]\nbasicConstraints = critical,CA:TRUE\nkeyUsage = critical,keyCertSign,cRLSign\nsubjectKeyIdentifier = hash\n\
             [ca]\ndefault_ca = d\n[d]\ndatabase = {d}/index.txt\nnew_certs_dir = {d}\nserial = {d}/serial\ndefault_md = sha256\npolicy = p\n\
             copy_extensions = copy\nunique_subject = no\nx509_extensions = leaf\n[p]\ncommonName = supplied\n[leaf]\nbasicConstraints = CA:FALSE\n\
             keyUsage = critical,digitalSignature,keyEncipherment\nextendedKeyUsage = serverAuth\n"
        );
        std::fs::write(dir.join("ca.cnf"), cnf).unwrap();
        std::fs::write(dir.join("index.txt"), "").unwrap();
        std::fs::write(dir.join("serial"), "1000\n").unwrap();
        openssl(
            &dir,
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "2",
                "-subj",
                "/CN=Killer Test CA",
                "-extensions",
                "v3_ca",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
            ],
        );
        for (name, host, dates) in [
            ("good", "localhost", None),
            ("other", "other.example", None),
            ("expired", "localhost", Some(("20200101000000Z", "20200102000000Z"))),
        ] {
            let (key, csr, pem) = (format!("{name}.key"), format!("{name}.csr"), format!("{name}.pem"));
            let san = format!("subjectAltName=DNS:{host}");
            let subj = format!("/CN={host}");
            openssl(
                &dir,
                &[
                    "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", &subj, "-addext", &san, "-keyout", &key,
                    "-out", &csr,
                ],
            );
            let mut args = vec![
                "ca", "-batch", "-notext", "-config", "ca.cnf", "-cert", "ca.pem", "-keyfile", "ca.key", "-in", &csr,
                "-out", &pem,
            ];
            match dates {
                Some((a, b)) => args.extend(["-startdate", a, "-enddate", b]),
                None => args.extend(["-days", "2"]),
            }
            openssl(&dir, &args);
        }
        openssl(
            &dir,
            &[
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
                "-keyout",
                "self.key",
                "-out",
                "self.pem",
            ],
        );
        Pki { dir: Dir(dir) }
    }
    fn file(&self, f: &str) -> String {
        slash(&self.dir.0.join(f))
    }
}

/// A port in 20000-32000 that is free right now.
fn free_port() -> u16 {
    let start = 20000 + (std::process::id() as usize * 7 + NEXT.fetch_add(1, Ordering::SeqCst) * 131) % 12000;
    for i in 0..12000 {
        let p = (20000 + (start - 20000 + i) % 12000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
    panic!("no free port in 20000-32000");
}

/// `openssl s_server -www` with certificate `name` from `pki`; killed on drop.
struct Server {
    child: std::process::Child,
    port: u16,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn server(pki: &Pki, name: &str) -> Server {
    let port = free_port();
    let child = Command::new("openssl")
        .env("MSYS_NO_PATHCONV", "1")
        .args(["s_server", "-quiet", "-www", "-accept", &port.to_string()])
        .arg("-cert")
        .arg(pki.file(&format!("{name}.pem")))
        .arg("-key")
        .arg(pki.file(&format!("{name}.key")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Server { child, port }
}

fn run(src: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_tlsv_s_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let s = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (
        out.status.success(),
        s(&out.stdout).trim_end().to_string(),
        s(&out.stderr),
    )
}

/// Connect with `opts` (a Killer dict literal), send a request and print what came back plus `tls_error`.
fn fetch(port: u16, opts: &str) -> (bool, String, String) {
    run(&format!(
        "c = tcp_connect_tls(\"localhost:{port}\", {opts})\nr = sock_recv_line(c, 15000)\nif r == null {{ r = \"\" }}\nprintln(\"[\" + r + \"]\")\nprintln(lower(tls_error(c)))\n"
    ))
}

fn fetch_get(port: u16, opts: &str) -> (bool, String, String) {
    run(&format!(
        "c = tcp_connect_tls(\"localhost:{port}\", {opts})\nsock_send(c, \"GET / HTTP/1.0\\r\\n\\r\\n\")\nr = sock_recv_line(c, 15000)\nif r == null {{ r = \"\" }}\nprintln(\"[\" + r + \"]\")\nsock_close(c)\n"
    ))
}

#[test]
fn a_chain_from_a_trusted_ca_is_accepted() {
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed");
    }
    let pki = Pki::new();
    let s = server(&pki, "good");
    let (ok, out, err) = fetch_get(s.port, &format!("{{\"ca_file\": \"{}\"}}", pki.file("ca.pem")));
    assert!(ok, "{err}");
    assert!(out.starts_with("[HTTP/1.0 200"), "{out}");
}

#[test]
fn a_host_name_mismatch_is_rejected() {
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed");
    }
    let pki = Pki::new();
    let s = server(&pki, "other");
    let (ok, out, err) = fetch(s.port, &format!("{{\"ca_file\": \"{}\"}}", pki.file("ca.pem")));
    assert!(ok, "{err}");
    let (first, why) = out.split_once('\n').unwrap_or((&out, ""));
    assert_eq!(first, "[]", "{out}");
    assert!(
        why.contains("verif") && why.contains("hostname mismatch"),
        "tls_error: {why}"
    );
}

#[test]
fn an_expired_certificate_is_rejected() {
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed");
    }
    let pki = Pki::new();
    let s = server(&pki, "expired");
    let (ok, out, err) = fetch(s.port, &format!("{{\"ca_file\": \"{}\"}}", pki.file("ca.pem")));
    assert!(ok, "{err}");
    let (first, why) = out.split_once('\n').unwrap_or((&out, ""));
    assert_eq!(first, "[]", "{out}");
    assert!(why.contains("verif") && why.contains("expired"), "tls_error: {why}");
}

#[test]
fn a_self_signed_certificate_is_rejected_without_its_ca_and_accepted_with_it() {
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed");
    }
    let pki = Pki::new();
    let s = server(&pki, "self");
    // trusting the test CA does not make an unrelated self-signed certificate trusted
    for opts in ["{}".to_string(), format!("{{\"ca_file\": \"{}\"}}", pki.file("ca.pem"))] {
        let (ok, out, err) = fetch(s.port, &opts);
        assert!(ok, "{err}");
        let (first, why) = out.split_once('\n').unwrap_or((&out, ""));
        assert_eq!(first, "[]", "{opts}: {out}");
        assert!(why.contains("verif"), "{opts}: tls_error: {why}");
    }
    let (ok, _, err) = run(&format!("ws_connect(\"wss://localhost:{}/\")\n", s.port));
    assert!(!ok);
    assert!(
        err.contains("closed during the handshake") && err.contains("TLS"),
        "{err}"
    );
    // the certificate itself as the trusted file: accepted
    let (ok, out, err) = fetch_get(s.port, &format!("{{\"ca_file\": \"{}\"}}", pki.file("self.pem")));
    assert!(ok, "{err}");
    assert!(out.starts_with("[HTTP/1.0 200"), "{out}");
    // ... but only for the name it was made for (dialling 127.0.0.1, which is not in the certificate)
    let (ok, out, err) = run(&format!(
        "c = tcp_connect_tls(\"127.0.0.1:{}\", {{\"ca_file\": \"{}\"}})
r = sock_recv_line(c, 15000)
println(r == null || r == \"\")
println(lower(tls_error(c)))
",
        s.port,
        pki.file("self.pem")
    ));
    assert!(ok, "{err}");
    assert!(
        out.starts_with(
            "true
"
        ) && out.contains("verif")
            && (out.contains("mismatch") || out.contains("ip address")),
        "{out}"
    );
}

#[test]
fn sockets_have_no_insecure_mode() {
    // `insecure: true` turns verification off only for http_request (curl -k, with a warning); for raw TLS sockets
    // it is not an option, so the check stays on and no warning is printed
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed");
    }
    let pki = Pki::new();
    let s = server(&pki, "self");
    let (ok, out, err) = fetch(s.port, "{\"insecure\": true}");
    assert!(ok, "{err}");
    let (first, why) = out.split_once('\n').unwrap_or((&out, ""));
    assert_eq!(first, "[]", "{out}");
    assert!(why.contains("verif"), "tls_error: {why}");
    assert!(!err.contains("DISABLED"), "{err}");
}

#[test]
fn a_missing_ca_file_is_a_clear_error() {
    let (ok, _, err) = run("tcp_connect_tls(\"localhost:20001\", {\"ca_file\": \"/no/such/ca.pem\"})\n");
    assert!(!ok);
    assert!(err.contains("ca_file") && err.contains("does not exist"), "{err}");
}

/// With the rustls backend TLS is done in-process: the client works with no `openssl` tool on the PATH.
#[cfg(feature = "tls-rustls")]
#[test]
fn rustls_client_needs_no_openssl_tool() {
    if !have_openssl() {
        return eprintln!("skipped: openssl is not installed (needed for the test server)");
    }
    let pki = Pki::new();
    let s = server(&pki, "good");
    let dir = std::env::temp_dir().join(format!(
        "killer_tlsv_s_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    let src = format!(
        "c = tcp_connect_tls(\"localhost:{}\", {{\"ca_file\": \"{}\"}})\nsock_send(c, \"GET / HTTP/1.0\\r\\n\\r\\n\")\nprintln(sock_recv_line(c, 15000))\nprintln(tls_error(c))\nsock_close(c)\n",
        s.port,
        pki.file("ca.pem")
    );
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .env("PATH", "")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("HTTP/1.0 200"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
