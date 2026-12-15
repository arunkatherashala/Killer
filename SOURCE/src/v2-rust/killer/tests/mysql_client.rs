//! MySQL / MariaDB client (`src/mysql_client.rs`) against an in-test FAKE server that speaks the Client/Server
//! protocol on 127.0.0.1 (ports 20000-32000): handshake, auth switch, COM_QUERY result sets (EOF and DEPRECATE_EOF
//! framing), prepared statements with their binary protocol, ERR packets, and hostile servers. The fake asserts the
//! exact bytes the client sends. No real MySQL is needed; the live test at the end runs only when KILLER_MYSQL_URL
//! points at a real server (and is `#[ignore]`d).
use killer_native::mysql_client::{self, MysqlConn};
use killer_native::parquet::{Column, ColumnData};
use killer_native::value::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT_PORT: AtomicU32 = AtomicU32::new(0);
static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A listener on a free port in 20000-32000 (the range CI allows).
fn listen() -> (TcpListener, u16) {
    let span = 12000u32;
    let seed = (std::process::id().wrapping_mul(6007)) % span;
    for _ in 0..2000 {
        let k = NEXT_PORT.fetch_add(1, Ordering::SeqCst);
        let port = 20000 + ((seed + k * 41) % span) as u16;
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            return (l, port);
        }
    }
    panic!("no free port in 20000-32000");
}

const LONG_PASSWORD: u32 = 1;
const LONG_FLAG: u32 = 1 << 2;
const CONNECT_WITH_DB: u32 = 1 << 3;
const LOCAL_FILES: u32 = 1 << 7;
const PROTOCOL_41: u32 = 1 << 9;
const TRANSACTIONS: u32 = 1 << 13;
const SECURE_CONNECTION: u32 = 1 << 15;
const MULTI_STATEMENTS: u32 = 1 << 16;
const MULTI_RESULTS: u32 = 1 << 17;
const PS_MULTI_RESULTS: u32 = 1 << 18;
const PLUGIN_AUTH: u32 = 1 << 19;
const CONNECT_ATTRS: u32 = 1 << 20;
const DEPRECATE_EOF: u32 = 1 << 24;

const T_LONG: u8 = 3;
const T_DOUBLE: u8 = 5;
const T_LONGLONG: u8 = 8;
const T_VAR_STRING: u8 = 253;

const MORE_RESULTS: u16 = 0x0008;

const NONCE: &[u8; 20] = b"abcdefghijklmnopqrst";
const NONCE2: &[u8; 20] = b"ABCDEFGHIJKLMNOPQRST";
// SCRAMBLES FOR THE PASSWORD "secret": derived with Python's hashlib (SHA-1 / SHA-256), not with the client's code
const NATIVE_SECRET: &str = "8817c50fa779daef010ee7577825b0847df9842e";
const NATIVE_SECRET_NONCE2: &str = "28441590674285e7d03cae7af237504797f70e91";
const SHA2_SECRET: &str = "c76e2898612a4cf042c77fa8c4702c4c64c0c2c557c53c4d75595aaa6abae809";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn lenenc(out: &mut Vec<u8>, n: usize) {
    match n {
        0..=250 => out.push(n as u8),
        251..=0xFFFF => {
            out.push(0xFC);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        _ => {
            out.push(0xFD);
            out.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
        }
    }
}

fn lenenc_str(out: &mut Vec<u8>, s: &[u8]) {
    lenenc(out, s.len());
    out.extend_from_slice(s);
}

// ---------------------------------------------------------------------------------------------------------------
// the fake server

struct Col {
    name: &'static str,
    ty: u8,
    flags: u16,
    charset: u16,
}

fn col(name: &'static str, ty: u8) -> Col {
    Col {
        name,
        ty,
        flags: 0,
        charset: 45,
    }
}

struct Login {
    caps: u32,
    charset: u8,
    user: String,
    auth: Vec<u8>,
    db: Option<String>,
    plugin: String,
}

/// The fake's side of the socket: plain, or (after an SSLRequest) TLS through the crate's rustls server.
enum Chan {
    Plain(TcpStream),
    // only built by upgrade_tls (TLS feature); kept for the match arms when that feature is off
    #[allow(dead_code)]
    Taken,
    #[cfg(feature = "tls-rustls")]
    Tls(
        killer_native::net_rustls::ReadHalf,
        killer_native::net_rustls::WriteHalf,
    ),
}

impl Read for Chan {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Chan::Plain(s) => s.read(buf),
            Chan::Taken => Err(std::io::Error::other("the socket was handed to TLS")),
            #[cfg(feature = "tls-rustls")]
            Chan::Tls(r, _) => r.read(buf),
        }
    }
}

impl Write for Chan {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Chan::Plain(s) => s.write(buf),
            Chan::Taken => Err(std::io::Error::other("the socket was handed to TLS")),
            #[cfg(feature = "tls-rustls")]
            Chan::Tls(_, w) => w.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Chan::Plain(s) => s.flush(),
            Chan::Taken => Ok(()),
            #[cfg(feature = "tls-rustls")]
            Chan::Tls(_, w) => w.flush(),
        }
    }
}

impl Chan {
    fn shutdown(&mut self) {
        match self {
            Chan::Plain(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            Chan::Taken => {}
            #[cfg(feature = "tls-rustls")]
            Chan::Tls(_, w) => w.close(None),
        }
    }

    fn set_read_timeout(&mut self, d: Option<Duration>) -> std::io::Result<()> {
        match self {
            Chan::Plain(s) => s.set_read_timeout(d),
            Chan::Taken => Ok(()),
            #[cfg(feature = "tls-rustls")]
            Chan::Tls(r, _) => {
                r.set_timeout(d);
                Ok(())
            }
        }
    }
}

struct Fake {
    s: Chan,
    seq: u8,
    deprecate: bool,
}

impl Fake {
    fn new(s: TcpStream) -> Fake {
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.set_nodelay(true).unwrap();
        Fake {
            s: Chan::Plain(s),
            seq: 0,
            deprecate: false,
        }
    }

    /// Start TLS on this connection (after the client's SSLRequest), with a PEM certificate and key.
    #[cfg(feature = "tls-rustls")]
    fn upgrade_tls(&mut self, cert: &str, key: &str) {
        let Chan::Plain(sock) = std::mem::replace(&mut self.s, Chan::Taken) else {
            panic!("not a plain connection");
        };
        let (r, w) = killer_native::net_rustls::server(sock, cert, key, "fake mysql").unwrap();
        self.s = Chan::Tls(r, w);
        self.s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    }

    /// One packet from the client; its sequence number must be the expected one.
    fn read(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut h = [0u8; 4];
            self.s.read_exact(&mut h).expect("a packet from the client");
            let len = h[0] as usize | (h[1] as usize) << 8 | (h[2] as usize) << 16;
            assert_eq!(h[3], self.seq, "sequence number of the client's packet");
            self.seq = self.seq.wrapping_add(1);
            let mut body = vec![0u8; len];
            self.s.read_exact(&mut body).expect("the body of a client packet");
            out.extend_from_slice(&body);
            if len < 0xFF_FFFF {
                return out;
            }
        }
    }

    /// The next command (the sequence number restarts at 0).
    fn command(&mut self) -> Vec<u8> {
        self.seq = 0;
        self.read()
    }

    /// True when the client has closed the connection and sent nothing more.
    fn at_eof(&mut self) -> bool {
        let mut b = [0u8; 1];
        matches!(self.s.read(&mut b), Ok(0) | Err(_))
    }

    fn send(&mut self, p: &[u8]) {
        let mut buf = (p.len() as u32).to_le_bytes()[..3].to_vec();
        buf.push(self.seq);
        self.seq = self.seq.wrapping_add(1);
        buf.extend_from_slice(p);
        self.s.write_all(&buf).unwrap();
    }

    fn send_ok(&mut self, affected: usize, last_id: usize, status: u16) {
        let mut p = vec![0x00];
        lenenc(&mut p, affected);
        lenenc(&mut p, last_id);
        p.extend_from_slice(&status.to_le_bytes());
        p.extend_from_slice(&[0, 0]);
        self.send(&p);
    }

    fn send_err(&mut self, code: u16, state: &str, msg: &str) {
        let mut p = vec![0xFF];
        p.extend_from_slice(&code.to_le_bytes());
        p.push(b'#');
        p.extend_from_slice(state.as_bytes());
        p.extend_from_slice(msg.as_bytes());
        self.send(&p);
    }

    fn greeting(&mut self, caps: u32, plugin: &str, nonce: &[u8; 20]) {
        self.seq = 0;
        let mut p = vec![10];
        p.extend_from_slice(b"8.4.0-fake\0");
        p.extend_from_slice(&77u32.to_le_bytes());
        p.extend_from_slice(&nonce[..8]);
        p.push(0);
        p.extend_from_slice(&(caps as u16).to_le_bytes());
        p.push(255);
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&((caps >> 16) as u16).to_le_bytes());
        p.push(21);
        p.extend_from_slice(&[0u8; 10]);
        p.extend_from_slice(&nonce[8..]);
        p.push(0);
        p.extend_from_slice(plugin.as_bytes());
        p.push(0);
        self.send(&p);
    }

    /// The HandshakeResponse41, parsed to its last byte.
    fn login(&mut self) -> Login {
        fn cstr(p: &[u8], i: &mut usize) -> String {
            let end = p[*i..].iter().position(|b| *b == 0).unwrap() + *i;
            let s = String::from_utf8(p[*i..end].to_vec()).unwrap();
            *i = end + 1;
            s
        }
        let p = self.read();
        let caps = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
        assert_eq!(
            u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
            64 << 20,
            "max packet size"
        );
        assert!(p[9..32].iter().all(|b| *b == 0), "23 reserved bytes");
        let mut i = 32;
        let user = cstr(&p, &mut i);
        assert_ne!(caps & SECURE_CONNECTION, 0, "CLIENT_SECURE_CONNECTION");
        let n = p[i] as usize;
        let auth = p[i + 1..i + 1 + n].to_vec();
        i += 1 + n;
        let db = (caps & CONNECT_WITH_DB != 0).then(|| cstr(&p, &mut i));
        let plugin = if caps & PLUGIN_AUTH != 0 {
            cstr(&p, &mut i)
        } else {
            String::new()
        };
        assert_eq!(i, p.len(), "the response has no trailing bytes");
        Login {
            caps,
            charset: p[8],
            user,
            auth,
            db,
            plugin,
        }
    }

    /// Greeting plus login with the checks every login must pass. The server offers LOCAL INFILE, multi-statements
    /// and connect attributes: the client must not ask for any of them.
    fn greet_and_login(&mut self, plugin: &str, deprecate: bool) -> Login {
        let mut caps = LONG_PASSWORD
            | LONG_FLAG
            | CONNECT_WITH_DB
            | LOCAL_FILES
            | PROTOCOL_41
            | TRANSACTIONS
            | SECURE_CONNECTION
            | MULTI_STATEMENTS
            | MULTI_RESULTS
            | PS_MULTI_RESULTS
            | PLUGIN_AUTH
            | CONNECT_ATTRS;
        if deprecate {
            caps |= DEPRECATE_EOF;
        }
        self.greeting(caps, plugin, NONCE);
        let login = self.login();
        for need in [PROTOCOL_41, SECURE_CONNECTION, PLUGIN_AUTH, TRANSACTIONS] {
            assert_ne!(login.caps & need, 0, "client capability {need:#x}");
        }
        for never in [LOCAL_FILES, MULTI_STATEMENTS, CONNECT_ATTRS] {
            assert_eq!(login.caps & never, 0, "client capability {never:#x} must not be set");
        }
        assert_eq!(login.caps & DEPRECATE_EOF != 0, deprecate);
        assert_eq!(login.charset, 45, "utf8mb4");
        self.deprecate = deprecate;
        login
    }

    fn send_cols(&mut self, cols: &[Col]) {
        let mut p = Vec::new();
        lenenc(&mut p, cols.len());
        self.send(&p);
        for c in cols {
            self.send_col_def(c);
        }
        if !self.deprecate {
            self.send_eof(2);
        }
    }

    fn send_col_def(&mut self, c: &Col) {
        let mut d = Vec::new();
        for s in ["def", "shop", "t", "t"] {
            lenenc_str(&mut d, s.as_bytes());
        }
        lenenc_str(&mut d, c.name.as_bytes());
        lenenc_str(&mut d, c.name.as_bytes());
        d.push(0x0C);
        d.extend_from_slice(&c.charset.to_le_bytes());
        d.extend_from_slice(&255u32.to_le_bytes());
        d.push(c.ty);
        d.extend_from_slice(&c.flags.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0]);
        self.send(&d);
    }

    fn send_eof(&mut self, status: u16) {
        let mut p = vec![0xFE];
        if self.deprecate {
            p.extend_from_slice(&[0, 0]);
            p.extend_from_slice(&status.to_le_bytes());
            p.extend_from_slice(&[0, 0]);
        } else {
            p.extend_from_slice(&[0, 0]);
            p.extend_from_slice(&status.to_le_bytes());
        }
        self.send(&p);
    }

    fn send_text_result(&mut self, cols: &[Col], rows: &[Vec<Option<&str>>], more: bool) {
        self.send_cols(cols);
        for r in rows {
            let mut p = Vec::new();
            for cell in r {
                match cell {
                    Some(s) => lenenc_str(&mut p, s.as_bytes()),
                    None => p.push(0xFB),
                }
            }
            self.send(&p);
        }
        self.send_eof(2 | if more { MORE_RESULTS } else { 0 });
    }

    fn send_binary_result(&mut self, cols: &[Col], rows: &[Vec<u8>]) {
        self.send_cols(cols);
        for r in rows {
            self.send(r);
        }
        self.send_eof(2);
    }

    fn send_prepare_ok(&mut self, id: u32, cols: &[Col], params: usize) {
        let mut p = vec![0x00];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&(cols.len() as u16).to_le_bytes());
        p.extend_from_slice(&(params as u16).to_le_bytes());
        p.extend_from_slice(&[0, 0, 0]);
        self.send(&p);
        for _ in 0..params {
            self.send_col_def(&col("?", T_VAR_STRING));
        }
        if params > 0 && !self.deprecate {
            self.send_eof(2);
        }
        for c in cols {
            self.send_col_def(c);
        }
        if !cols.is_empty() && !self.deprecate {
            self.send_eof(2);
        }
    }

    fn expect_close(&mut self, id: u32) {
        let mut want = vec![0x19];
        want.extend_from_slice(&id.to_le_bytes());
        assert_eq!(self.command(), want, "COM_STMT_CLOSE");
    }
}

/// Run `handler` as the server for one connection; the closure's assertions fail the test through `join`.
struct Server {
    port: u16,
    handle: std::thread::JoinHandle<()>,
}

fn serve(handler: impl FnOnce(Fake) + Send + 'static) -> Server {
    let (l, port) = listen();
    l.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(30);
        let s = loop {
            match l.accept() {
                Ok((s, _)) => break s,
                Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("the client never connected: {e}"),
            }
        };
        s.set_nonblocking(false).unwrap();
        handler(Fake::new(s));
    });
    Server { port, handle }
}

impl Server {
    fn finish(self) {
        if let Err(e) = self.handle.join() {
            let text = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            panic!("the fake server saw something unexpected: {text}");
        }
    }
    fn url(&self, query: &str) -> String {
        format!("mysql://bob:secret@127.0.0.1:{}/shop{}", self.port, query)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// running Killer scripts

fn run_script(src: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_mysql_{}_{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

/// Serve with `handler`, run the script (its `PORT` placeholder replaced), then check the server's assertions.
fn scripted(handler: impl FnOnce(Fake) + Send + 'static, script: &str) -> (bool, String, String) {
    let server = serve(handler);
    let out = run_script(&script.replace("PORT", &server.port.to_string()));
    server.finish();
    out
}

// ---------------------------------------------------------------------------------------------------------------
// logins

#[test]
fn native_password_login_text_queries_ping_and_quit_with_classic_eof() {
    let (ok, out, err) = scripted(
        |mut f| {
            let login = f.greet_and_login("mysql_native_password", false);
            assert_eq!(login.user, "bob");
            assert_eq!(login.db.as_deref(), Some("shop"));
            assert_eq!(login.plugin, "mysql_native_password");
            assert_eq!(hex(&login.auth), NATIVE_SECRET);
            f.send_ok(0, 0, 2);

            assert_eq!(f.command(), b"\x03SELECT id, name, score, big FROM t");
            let mut big = col("big", T_LONGLONG);
            big.flags = 32; // UNSIGNED
            f.send_text_result(
                &[
                    col("id", T_LONG),
                    col("name", T_VAR_STRING),
                    col("score", T_DOUBLE),
                    big,
                ],
                &[
                    vec![Some("1"), Some("ann"), Some("1.5"), Some("18446744073709551615")],
                    vec![Some("2"), None, Some("-2.25"), Some("7")],
                ],
                false,
            );
            assert_eq!(f.command(), b"\x03UPDATE t SET n = 1");
            f.send_ok(3, 42, 2);
            assert_eq!(f.command(), [0x0E], "COM_PING");
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01], "COM_QUIT");
            assert!(f.at_eof());
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
rows = mysql_query(c, "SELECT id, name, score, big FROM t")
println(len(rows), rows[0]["id"], rows[0]["name"], rows[0]["score"], rows[0]["big"])
println(rows[1]["id"] + 1, rows[1]["name"] == null, rows[1]["score"], rows[1]["big"])
r = mysql_exec(c, "UPDATE t SET n = 1")
println(r["affected"], r["last_insert_id"])
println(mysql_ping(c))
println(mysql_close(c), mysql_close(c))
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "2 1 ann 1.5 18446744073709551615\n3 true -2.25 7\n3 42\ntrue\ntrue false\n"
    );
}

#[test]
fn caching_sha2_fast_authentication_and_deprecate_eof_framing() {
    let (ok, out, err) = scripted(
        |mut f| {
            let login = f.greet_and_login("caching_sha2_password", true);
            assert_eq!(login.plugin, "caching_sha2_password");
            assert_eq!(hex(&login.auth), SHA2_SECRET);
            f.send(&[0x01, 0x03]); // fast authentication succeeded
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), b"\x03SELECT 1 AS one, 'x' AS s");
            f.send_text_result(
                &[col("one", T_LONGLONG), col("s", T_VAR_STRING)],
                &[vec![Some("1"), Some("x")]],
                false,
            );
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
r = mysql_query(c, "SELECT 1 AS one, 'x' AS s")
println(r[0]["one"], r[0]["s"])
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(out, "1 x\n");
}

#[test]
fn the_server_can_switch_from_caching_sha2_to_native_password() {
    let (ok, out, err) = scripted(
        |mut f| {
            let login = f.greet_and_login("caching_sha2_password", false);
            assert_eq!(hex(&login.auth), SHA2_SECRET);
            let mut switch = vec![0xFE];
            switch.extend_from_slice(b"mysql_native_password\0");
            switch.extend_from_slice(NONCE2);
            switch.push(0);
            f.send(&switch);
            assert_eq!(
                hex(&f.read()),
                NATIVE_SECRET_NONCE2,
                "the native scramble of the new nonce"
            );
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
println("switched")
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(out, "switched\n");
}

#[test]
fn an_unsupported_plugin_or_a_switch_loop_is_refused() {
    let (ok, out, _) = scripted(
        |mut f| {
            f.greet_and_login("mysql_native_password", false);
            let mut switch = vec![0xFE];
            switch.extend_from_slice(b"client_ed25519\0");
            switch.extend_from_slice(NONCE2);
            f.send(&switch);
            assert!(f.at_eof());
        },
        r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop") } catch e { println(e) }
"#,
    );
    assert!(ok);
    assert!(out.contains("client_ed25519") && out.contains("not support"), "{out}");

    let (ok, out, _) = scripted(
        |mut f| {
            f.greet_and_login("mysql_native_password", false);
            for _ in 0..5 {
                let mut switch = vec![0xFE];
                switch.extend_from_slice(b"mysql_native_password\0");
                switch.extend_from_slice(NONCE2);
                f.send(&switch);
                if f.s.set_read_timeout(Some(Duration::from_secs(5))).is_err() {
                    return;
                }
                let mut h = [0u8; 4];
                if f.s.read_exact(&mut h).is_err() {
                    return;
                }
                let n = h[0] as usize;
                let mut body = vec![0u8; n];
                if f.s.read_exact(&mut body).is_err() {
                    return;
                }
                f.seq = f.seq.wrapping_add(1);
            }
        },
        r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop") } catch e { println(e) }
"#,
    );
    assert!(ok);
    assert!(out.contains("keeps switching"), "{out}");
}

#[test]
fn wrong_passwords_and_early_errors_show_the_server_message() {
    let (ok, out, _) = scripted(
        |mut f| {
            f.greet_and_login("mysql_native_password", false);
            f.send_err(
                1045,
                "28000",
                "Access denied for user 'bob'@'localhost' (using password: YES)",
            );
        },
        r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop") } catch e { println(e) }
"#,
    );
    assert!(ok);
    assert_eq!(
        out,
        "mysql_connect(): ERROR 1045 (28000): Access denied for user 'bob'@'localhost' (using password: YES)\n"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// caching_sha2_password full authentication

/// RSAES-OAEP decryption (RFC 8017 7.1.2) with a 1024-bit key made with `openssl genrsa` only for this test.
mod rsa {
    use killer_native::bigint::BigInt;
    use killer_native::net_sock::sha1;

    pub const N: &str = "d7d96293f25547f9c800a54d1bb84d0d98a91821cdfeb23e72d1876feeefc9d170545332b5540c95c6dd8d888c8789c5da6a4ad16b47c2ba3edacb12751813a15ff27a100af63729fdabb8bf45ca6adce60c47c0d0896c0965603bbb0e2f97fa55781c5e9c70f9918367b2bd107cbdc4864d584b40f8126390ef90da8e57723b";
    const D: &str = "a6f76238bd40d8bf4fc5a8188073cd2ed2432306ab38f49a37e8fa924c4ab25bcf3f7b680339f3ce3c198f6cebffc0440b1323b2e1008e91d1231fe8b4291eacce09a48f402e98c4535ccfc023e3280952dfd56cd9393c0a0a015bbd43f759d7b49e9ba8286b7088d39e4673e87cee447f11f2c5fcacfc21229984adb869ecb1";
    pub const PUB: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDX2WKT8lVH+cgApU0buE0NmKkY\nIc3+sj5y0Ydv7u/J0XBUUzK1VAyVxt2NiIyHicXaakrRa0fCuj7ayxJ1GBOhX/J6\nEAr2Nyn9q7i/Rcpq3OYMR8DQiWwJZWA7uw4vl/pVeBxenHD5kYNnsr0QfL3Ehk1Y\nS0D4EmOQ75DajldyOwIDAQAB\n-----END PUBLIC KEY-----\n";

    fn mgf(seed: &[u8], len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut c = 0u32;
        while out.len() < len {
            let mut b = seed.to_vec();
            b.extend_from_slice(&c.to_be_bytes());
            out.extend_from_slice(&sha1(&b));
            c += 1;
        }
        out.truncate(len);
        out
    }

    pub fn decrypt(ct: &[u8]) -> Vec<u8> {
        assert_eq!(ct.len(), 128, "the ciphertext is as long as the modulus");
        let n = BigInt::parse(&format!("0x{N}")).unwrap();
        let d = BigInt::parse(&format!("0x{D}")).unwrap();
        let hex: String = ct.iter().map(|b| format!("{:02x}", b)).collect();
        let m = BigInt::parse(&format!("0x{hex}")).unwrap().powmod(&d, &n).unwrap();
        let digits = m.to_hex().trim_start_matches("0x").to_string();
        let padded = format!("{}{}", "0".repeat(256 - digits.len()), digits);
        let em: Vec<u8> = (0..128)
            .map(|i| u8::from_str_radix(&padded[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        assert_eq!(em[0], 0);
        let seed: Vec<u8> = em[1..21].iter().zip(mgf(&em[21..], 20)).map(|(a, b)| a ^ b).collect();
        let db: Vec<u8> = em[21..].iter().zip(mgf(&seed, 107)).map(|(a, b)| a ^ b).collect();
        assert_eq!(&db[..20], &sha1(b"")[..]);
        let one = db[20..].iter().position(|b| *b == 1).unwrap();
        db[21 + one..].to_vec()
    }
}

/// What the client must encrypt: the password and a NUL, XORed with the nonce.
fn xored_password(pw: &str) -> Vec<u8> {
    let mut v = pw.as_bytes().to_vec();
    v.push(0);
    v.iter().enumerate().map(|(i, b)| b ^ NONCE[i % NONCE.len()]).collect()
}

#[test]
fn full_authentication_without_tls_or_a_key_says_what_to_do() {
    let (ok, out, err) = scripted(
        |mut f| {
            f.greet_and_login("caching_sha2_password", false);
            f.send(&[0x01, 0x04]); // full authentication needed
            assert!(f.at_eof(), "the client must not send the password");
        },
        r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop") } catch e { println(e) }
"#,
    );
    assert!(ok, "{err}");
    assert!(
        out.contains("full authentication") && out.contains("tls=true") && out.contains("server_public_key"),
        "{out}"
    );
}

#[test]
fn full_authentication_encrypts_the_password_with_the_key_the_server_sends() {
    let (ok, out, err) = scripted(
        |mut f| {
            f.greet_and_login("caching_sha2_password", false);
            f.send(&[0x01, 0x04]);
            assert_eq!(f.read(), [0x02], "the request for the public key");
            let mut key = vec![0x01];
            key.extend_from_slice(rsa::PUB.as_bytes());
            f.send(&key);
            let ct = f.read();
            assert_eq!(rsa::decrypt(&ct), xored_password("secret"));
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop?get_server_public_key=true")
println("logged in")
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(out, "logged in\n");
}

#[test]
fn full_authentication_with_a_pinned_key_file_never_asks_the_server_for_one() {
    let dir = std::env::temp_dir().join(format!("killer_mysql_key_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("public_key.pem");
    std::fs::write(&key, rsa::PUB).unwrap();
    let path = key.display().to_string().replace('\\', "/");
    let (ok, out, err) = scripted(
        |mut f| {
            f.greet_and_login("caching_sha2_password", false);
            f.send(&[0x01, 0x04]);
            let ct = f.read();
            assert_eq!(rsa::decrypt(&ct), xored_password("secret"));
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01]);
        },
        &format!(
            r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop", {{"server_public_key": "{path}"}})
println("logged in")
mysql_close(c)
"#
        ),
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}");
    assert_eq!(out, "logged in\n");
}

#[test]
fn tls_is_refused_when_the_server_does_not_offer_it() {
    let (ok, out, _) = scripted(
        |mut f| {
            f.greeting(
                PROTOCOL_41 | SECURE_CONNECTION | PLUGIN_AUTH,
                "mysql_native_password",
                NONCE,
            );
            assert!(f.at_eof());
        },
        r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop?tls=true") } catch e { println(e) }
"#,
    );
    assert!(ok);
    assert!(out.contains("does not offer TLS"), "{out}");
}

// ---------------------------------------------------------------------------------------------------------------
// statements

fn prepared_statements_use_the_binary_protocol(deprecate: bool) {
    let (ok, out, err) = scripted(
        move |mut f| {
            f.greet_and_login("mysql_native_password", deprecate);
            f.send_ok(0, 0, 2);

            // SELECT with two parameters: an integer and a string
            assert_eq!(f.command(), b"\x16SELECT id, name FROM t WHERE id = ? AND name = ?");
            f.send_prepare_ok(5, &[col("id", T_LONGLONG), col("name", T_VAR_STRING)], 2);
            let mut want = vec![0x17, 5, 0, 0, 0, 0, 1, 0, 0, 0, 0x00, 1, 8, 0, 253, 0];
            want.extend_from_slice(&7i64.to_le_bytes());
            want.extend_from_slice(b"\x07o'brien");
            assert_eq!(f.command(), want, "COM_STMT_EXECUTE");
            let mut row = vec![0x00, 0x00];
            row.extend_from_slice(&7i64.to_le_bytes());
            row.extend_from_slice(b"\x07o'brien");
            let mut null_row = vec![0x00, 0b0000_1000]; // the name (bit 3) is NULL
            null_row.extend_from_slice(&8i64.to_le_bytes());
            f.send_binary_result(&[col("id", T_LONGLONG), col("name", T_VAR_STRING)], &[row, null_row]);
            f.expect_close(5);

            // INSERT with NULL, a boolean and a double
            assert_eq!(f.command(), b"\x16INSERT INTO t (a, b, c) VALUES (?, ?, ?)");
            f.send_prepare_ok(6, &[], 3);
            let mut want = vec![0x17, 6, 0, 0, 0, 0, 1, 0, 0, 0, 0b0000_0001, 1, 6, 0, 1, 0, 5, 0, 1];
            want.extend_from_slice(&2.5f64.to_le_bytes());
            assert_eq!(f.command(), want);
            f.send_ok(1, 99, 2);
            f.expect_close(6);

            // too few parameters: the statement is prepared, refused, and closed without being executed
            assert_eq!(f.command(), b"\x16SELECT ?, ?");
            f.send_prepare_ok(7, &[col("a", T_VAR_STRING), col("b", T_VAR_STRING)], 2);
            f.expect_close(7);

            // the connection still works
            assert_eq!(f.command(), [0x0E]);
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
rows = mysql_query(c, "SELECT id, name FROM t WHERE id = ? AND name = ?", [7, "o'brien"])
println(len(rows), rows[0]["id"] + 1, rows[0]["name"], rows[1]["id"], rows[1]["name"] == null)
r = mysql_exec(c, "INSERT INTO t (a, b, c) VALUES (?, ?, ?)", [null, true, 2.5])
println(r["affected"], r["last_insert_id"])
try { mysql_query(c, "SELECT ?, ?", [1]) } catch e { println(e) }
println(mysql_ping(c))
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "2 8 o'brien 8 true\n1 99\nmysql_query(): the statement has 2 placeholders but 1 parameters were given\ntrue\n"
    );
}

#[test]
fn prepared_statements_with_deprecate_eof() {
    prepared_statements_use_the_binary_protocol(true);
}

#[test]
fn prepared_statements_with_classic_eof() {
    prepared_statements_use_the_binary_protocol(false);
}

#[test]
fn server_errors_carry_code_and_sqlstate_and_keep_the_connection_usable() {
    let (ok, out, err) = scripted(
        |mut f| {
            f.greet_and_login("mysql_native_password", false);
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), b"\x03SELECT * FROM nope");
            f.send_err(1146, "42S02", "Table 'shop.nope' doesn't exist");
            assert_eq!(f.command(), b"\x16INSERT INTO t VALUES (?)");
            f.send_err(1064, "42000", "You have an error in your SQL syntax");
            assert_eq!(f.command(), b"\x03SELECT 2");
            f.send_text_result(&[col("2", T_LONGLONG)], &[vec![Some("2")]], false);
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
try { mysql_query(c, "SELECT * FROM nope") } catch e { println(e) }
try { mysql_exec(c, "INSERT INTO t VALUES (?)", [1]) } catch e { println(e) }
println(mysql_query(c, "SELECT 2")[0]["2"])
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "mysql_query(): ERROR 1146 (42S02): Table 'shop.nope' doesn't exist\n\
         mysql_exec(): ERROR 1064 (42000): You have an error in your SQL syntax\n2\n"
    );
}

#[test]
fn several_result_sets_are_refused_but_drained_and_one_with_a_trailing_ok_is_fine() {
    let (ok, out, err) = scripted(
        |mut f| {
            f.greet_and_login("mysql_native_password", true);
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), b"\x03CALL two()");
            f.send_text_result(&[col("a", T_LONG)], &[vec![Some("1")]], true);
            f.send_text_result(&[col("b", T_LONG)], &[vec![Some("2")]], true);
            f.send_ok(0, 0, 2);
            // the connection is in step again
            assert_eq!(f.command(), b"\x03CALL one()");
            f.send_text_result(&[col("a", T_LONG)], &[vec![Some("7")]], true);
            f.send_ok(0, 0, 2);
            assert_eq!(f.command(), [0x01]);
        },
        r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop")
try { mysql_query(c, "CALL two()") } catch e { println(e) }
println(mysql_query(c, "CALL one()")[0]["a"])
mysql_close(c)
"#,
    );
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "mysql_query(): the statement returned 2 result sets; this client reads one\n7\n"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// the Rust API: script, load, hostile servers

fn login_ok(f: &mut Fake, deprecate: bool) {
    f.greet_and_login("mysql_native_password", deprecate);
    f.send_ok(0, 0, 2);
}

fn connect(server: &Server) -> MysqlConn {
    mysql_client::connect(&server.url("")).unwrap()
}

#[test]
fn script_turns_multi_statements_on_for_that_call_only() {
    for deprecate in [false, true] {
        let server = serve(move |mut f| {
            login_ok(&mut f, deprecate);
            assert_eq!(f.command(), [0x1B, 0, 0], "COM_SET_OPTION: multi-statements on");
            f.send_eof(2);
            assert_eq!(f.command(), b"\x03CREATE TABLE a (x INT); INSERT INTO a VALUES (1)");
            f.send_ok(0, 0, 2 | MORE_RESULTS);
            f.send_ok(1, 0, 2);
            assert_eq!(f.command(), [0x1B, 1, 0], "COM_SET_OPTION: multi-statements off");
            f.send_eof(2);
            // a failing script still switches the option off again
            assert_eq!(f.command(), [0x1B, 0, 0]);
            f.send_eof(2);
            assert_eq!(f.command(), b"\x03SELECT oops; SELECT 1");
            f.send_err(1064, "42000", "syntax");
            assert_eq!(f.command(), [0x1B, 1, 0]);
            f.send_eof(2);
            assert_eq!(f.command(), [0x01]);
        });
        let mut c = connect(&server);
        c.script("CREATE TABLE a (x INT); INSERT INTO a VALUES (1)").unwrap();
        let e = c.script("SELECT oops; SELECT 1").unwrap_err();
        assert!(e.contains("ERROR 1064 (42000)"), "{e}");
        c.close();
        server.finish();
    }
}

fn columns() -> Vec<Column> {
    vec![
        Column {
            name: "id".into(),
            data: ColumnData::Int(vec![Some(1), None]),
        },
        Column {
            name: "score".into(),
            data: ColumnData::Double(vec![Some(1.5), Some(2.5)]),
        },
        Column {
            name: "na`me".into(),
            data: ColumnData::Str(vec![Some("a".into()), None]),
        },
        Column {
            name: "flag".into(),
            data: ColumnData::Bool(vec![Some(true), Some(false)]),
        },
    ]
}

#[test]
fn load_creates_the_table_and_inserts_in_one_transaction_with_prepared_statements() {
    let server = serve(|mut f| {
        login_ok(&mut f, true);
        assert_eq!(
            f.command(),
            b"\x03CREATE TABLE `my``t` (`id` BIGINT, `score` DOUBLE, `na``me` LONGTEXT, `flag` TINYINT(1))"
        );
        f.send_ok(0, 0, 2);
        assert_eq!(f.command(), b"\x03START TRANSACTION");
        f.send_ok(0, 0, 3);
        assert_eq!(
            f.command(),
            b"\x16INSERT INTO `my``t` (`id`, `score`, `na``me`, `flag`) VALUES (?, ?, ?, ?), (?, ?, ?, ?)"
        );
        f.send_prepare_ok(11, &[], 8);
        let mut want = vec![0x17, 11, 0, 0, 0, 0, 1, 0, 0, 0, 0b0101_0000, 1];
        want.extend_from_slice(&[8, 0, 5, 0, 253, 0, 1, 0, 6, 0, 5, 0, 6, 0, 1, 0]);
        want.extend_from_slice(&1i64.to_le_bytes());
        want.extend_from_slice(&1.5f64.to_le_bytes());
        want.extend_from_slice(b"\x01a");
        want.push(1);
        want.extend_from_slice(&2.5f64.to_le_bytes());
        want.push(0);
        assert_eq!(f.command(), want);
        f.send_ok(2, 0, 3);
        f.expect_close(11);
        assert_eq!(f.command(), b"\x03COMMIT");
        f.send_ok(0, 0, 2);
        assert_eq!(f.command(), [0x01]);
    });
    let mut c = connect(&server);
    assert_eq!(c.load("my`t", &columns()).unwrap(), 2.0);
    c.close();
    server.finish();
}

#[test]
fn load_batches_rows_and_rolls_back_when_an_insert_fails() {
    let rows = 2500;
    let big = vec![
        Column {
            name: "a".into(),
            data: ColumnData::Int((0..rows).map(Some).collect()),
        },
        Column {
            name: "b".into(),
            data: ColumnData::Int((0..rows).map(Some).collect()),
        },
    ];
    let server = serve(|mut f| {
        login_ok(&mut f, false);
        assert_eq!(f.command(), b"\x03CREATE TABLE `t` (`a` BIGINT, `b` BIGINT)");
        f.send_ok(0, 0, 2);
        assert_eq!(f.command(), b"\x03START TRANSACTION");
        f.send_ok(0, 0, 3);
        // 2500 rows of 2 columns: batches of 1000 rows (2000 parameters), then the 500 left over
        let p = f.command();
        assert!(p.starts_with(b"\x16INSERT INTO `t` (`a`, `b`) VALUES (?, ?)"));
        assert_eq!(p.iter().filter(|b| **b == b'?').count(), 2000);
        f.send_prepare_ok(3, &[], 2000);
        for k in 0..2 {
            let e = f.command();
            assert_eq!(&e[..5], &[0x17, 3, 0, 0, 0]);
            assert_eq!(e.len(), 10 + 250 + 1 + 4000 + 16000, "2000 integer parameters");
            let first = i64::from_le_bytes(e[10 + 250 + 1 + 4000..][..8].try_into().unwrap());
            assert_eq!(first, 1000 * k, "the first row of batch {k}");
            f.send_ok(1000, 0, 3);
        }
        f.expect_close(3);
        let p = f.command();
        assert_eq!(
            p.iter().filter(|b| **b == b'?').count(),
            1000,
            "500 rows of 2 parameters"
        );
        f.send_prepare_ok(4, &[], 1000);
        let e = f.command();
        assert_eq!(&e[..5], &[0x17, 4, 0, 0, 0]);
        f.send_err(1406, "22001", "Data too long");
        f.expect_close(4);
        assert_eq!(f.command(), b"\x03ROLLBACK");
        f.send_ok(0, 0, 2);
        assert_eq!(f.command(), [0x01]);
    });
    let mut c = connect(&server);
    let e = c.load("t", &big).unwrap_err();
    assert!(e.contains("ERROR 1406 (22001): Data too long"), "{e}");
    c.close();
    server.finish();
}

#[test]
fn load_checks_its_input_before_sending_anything() {
    let server = serve(|mut f| {
        login_ok(&mut f, true);
        assert_eq!(f.command(), [0x01], "nothing but COM_QUIT");
    });
    let mut c = connect(&server);
    assert!(c.load("t", &[]).unwrap_err().contains("no columns"));
    let uneven = vec![
        Column {
            name: "a".into(),
            data: ColumnData::Int(vec![Some(1)]),
        },
        Column {
            name: "b".into(),
            data: ColumnData::Int(vec![]),
        },
    ];
    assert!(c.load("t", &uneven).unwrap_err().contains("different lengths"));
    let named = vec![Column {
        name: String::new(),
        data: ColumnData::Int(vec![Some(1)]),
    }];
    assert!(c.load("t", &named).is_err());
    assert!(c.load("", &columns()).is_err());
    c.close();
    server.finish();
}

fn result_of(server_work: impl FnOnce(&mut Fake) + Send + 'static, sql: &'static str) -> (String, String) {
    let server = serve(move |mut f| {
        login_ok(&mut f, false);
        assert_eq!(f.command(), [&[0x03u8][..], sql.as_bytes()].concat());
        server_work(&mut f);
    });
    let mut c = connect(&server);
    let first = c.query(sql, &[]).unwrap_err();
    let second = c.query("SELECT 1", &[]).unwrap_err();
    c.close();
    server.finish();
    (first, second)
}

#[test]
fn a_wrong_sequence_number_breaks_the_connection_with_a_clear_message() {
    let (first, second) = result_of(
        |f| {
            f.seq = 7;
            f.send(&[0x00, 0, 0, 2, 0, 0, 0]);
        },
        "SELECT 1",
    );
    assert!(first.contains("sequence number 7 where 1"), "{first}");
    assert!(second.contains("broken") && second.contains("sequence"), "{second}");
}

#[test]
fn a_server_that_hangs_up_in_the_middle_of_a_packet_is_an_error() {
    let (first, second) = result_of(
        |f| {
            f.s.write_all(&[50, 0, 0, 1, 1, 2, 3]).unwrap();
            f.s.shutdown();
        },
        "SELECT 1",
    );
    assert!(first.contains("middle of a packet"), "{first}");
    assert!(second.contains("broken"), "{second}");
}

#[test]
fn absurd_column_counts_and_bad_row_lengths_are_errors_not_allocations() {
    let (first, _) = result_of(
        |f| {
            f.send(&[0xFC, 0xFF, 0xFF]); // 65535 columns
        },
        "SELECT many",
    );
    assert!(first.contains("65535 result columns"), "{first}");

    let (first, _) = result_of(
        |f| {
            f.send_cols(&[col("a", T_VAR_STRING)]);
            f.send(&[0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 1]); // a string of 2^63 bytes
        },
        "SELECT huge",
    );
    assert!(first.contains("truncated") || first.contains("malformed"), "{first}");

    let (first, _) = result_of(
        |f| {
            f.send_cols(&[col("a", T_LONG), col("b", T_LONG)]);
            f.send(&[1, b'1']); // one cell where two are due
        },
        "SELECT short",
    );
    assert!(first.contains("truncated"), "{first}");
}

#[test]
fn a_request_for_a_local_file_is_refused_without_sending_any_file() {
    let (first, second) = result_of(
        |f| {
            let mut ask = vec![0xFB];
            ask.extend_from_slice(b"C:/Windows/win.ini");
            f.send(&ask);
            assert!(f.read().is_empty(), "only the empty end-of-file packet may follow");
        },
        "LOAD DATA LOCAL INFILE 'x' INTO TABLE t",
    );
    assert!(first.contains("local file") && first.contains("refuses"), "{first}");
    assert!(second.contains("broken"), "{second}");
}

#[test]
fn a_server_that_sends_an_error_or_an_old_protocol_instead_of_a_greeting_is_reported() {
    let server = serve(|mut f| {
        f.seq = 0;
        let mut p = vec![0xFF, 0x10, 0x04];
        p.extend_from_slice(b"Too many connections");
        f.send(&p);
    });
    let e = mysql_client::connect(&server.url("")).err().unwrap();
    assert_eq!(e, "ERROR 1040: Too many connections");
    server.finish();

    let server = serve(|mut f| {
        f.seq = 0;
        f.send(&[9, b'4', b'.', b'0', 0, 1, 0, 0, 0]);
    });
    let e = mysql_client::connect(&server.url("")).err().unwrap();
    assert!(e.contains("protocol version 9"), "{e}");
    server.finish();
}

#[test]
fn a_server_that_never_greets_times_out() {
    let (l, port) = listen();
    let held = std::thread::spawn(move || {
        let conn = l.accept();
        std::thread::sleep(Duration::from_secs(3));
        drop(conn);
    });
    let (ok, out, _) = run_script(&format!(
        r#"try {{ mysql_connect("mysql://bob@127.0.0.1:{port}/shop", {{"timeout_ms": 300}}) }} catch e {{ println(e) }}
"#
    ));
    let _ = held.join();
    assert!(ok);
    assert!(out.contains("timed out"), "{out}");
}

#[test]
fn a_dropped_connection_between_calls_is_reported_and_close_still_works() {
    let server = serve(|mut f| {
        login_ok(&mut f, true);
        f.s.shutdown();
    });
    let mut c = connect(&server);
    let e = c.exec("DELETE FROM t", &[]).unwrap_err();
    assert!(e.contains("closed") || e.contains("network error"), "{e}");
    let again = c.exec("DELETE FROM t", &[]).unwrap_err();
    assert!(again.contains("broken"), "{again}");
    c.close();
    server.finish();
}

#[test]
fn the_script_surface_rejects_bad_arguments() {
    let (ok, out, err) = run_script(
        r#"try { mysql_connect("postgres://u@h/db") } catch e { println(e) }
try { mysql_connect("mysql://h/db") } catch e { println(e) }
try { mysql_connect(5) } catch e { println(e) }
try { mysql_connect({"user": "u", "bogus": 1}) } catch e { println(e) }
try { mysql_query(99, "SELECT 1") } catch e { println(e) }
try { mysql_close("x") } catch e { println(e) }
println(mysql_close(12345))
"#,
    );
    assert!(ok, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains("must start with mysql://"), "{out}");
    assert!(lines[1].contains("a user name is required"), "{out}");
    assert!(lines[2].contains("expected a mysql:// URL or a dict"), "{out}");
    assert!(lines[3].contains("unknown option 'bogus'"), "{out}");
    assert!(lines[4].contains("not an open MySQL connection"), "{out}");
    assert!(lines[5].contains("must be a connection"), "{out}");
    assert_eq!(lines[6], "false");
}

// ---------------------------------------------------------------------------------------------------------------
// TLS (needs the `openssl` tool to make a certificate, like tests/tls_verify.rs; skipped without it)

#[cfg(feature = "tls-rustls")]
mod tls {
    use super::*;

    fn have_openssl() -> bool {
        Command::new("openssl")
            .arg("version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// A self-signed certificate (marked as a CA, as `openssl req -x509` makes it) for localhost / 127.0.0.1 and its
    /// key, in a scratch directory that is removed on drop.
    struct Pki {
        dir: std::path::PathBuf,
    }

    impl Pki {
        fn new() -> Pki {
            let dir = std::env::temp_dir().join(format!(
                "killer_mysql_pki_{}_{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let conf = dir.join("req.cnf");
            std::fs::write(
                &conf,
                "[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=v3\n[dn]\nCN=localhost\n[v3]\n\
                 subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:TRUE\n",
            )
            .unwrap();
            let out = Command::new("openssl")
                .env("OPENSSL_CONF", &conf)
                .current_dir(&dir)
                .args([
                    "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "key.pem", "-out", "cert.pem", "-days",
                    "2",
                ])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "openssl: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            Pki { dir }
        }
        fn file(&self, name: &str) -> String {
            self.dir.join(name).display().to_string().replace('\\', "/")
        }
    }

    impl Drop for Pki {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const SSL: u32 = 1 << 11;

    #[test]
    fn tls_upgrades_after_the_ssl_request_and_the_password_travels_inside_it() {
        if !have_openssl() {
            return eprintln!("skipped: openssl is not installed");
        }
        let pki = Pki::new();
        let (cert, key) = (pki.file("cert.pem"), pki.file("key.pem"));
        let (ok, out, err) = scripted(
            move |mut f| {
                let caps = LONG_PASSWORD
                    | CONNECT_WITH_DB
                    | PROTOCOL_41
                    | SECURE_CONNECTION
                    | PLUGIN_AUTH
                    | DEPRECATE_EOF
                    | SSL;
                f.greeting(caps, "caching_sha2_password", NONCE);
                let req = f.read();
                assert_eq!(req.len(), 32, "the SSLRequest is the 32 byte header of the response");
                let asked = u32::from_le_bytes([req[0], req[1], req[2], req[3]]);
                assert_ne!(asked & SSL, 0, "CLIENT_SSL");
                assert_eq!(req[8], 45);
                assert!(req[9..].iter().all(|b| *b == 0));
                f.upgrade_tls(&cert, &key);
                f.deprecate = true;
                let login = f.login();
                assert_ne!(login.caps & SSL, 0);
                assert_eq!(hex(&login.auth), SHA2_SECRET);
                f.send(&[0x01, 0x04]); // full authentication: inside TLS the password is sent as it is
                assert_eq!(f.read(), b"secret\0");
                f.send_ok(0, 0, 2);
                assert_eq!(f.command(), b"\x03SELECT 1 AS one");
                f.send_text_result(&[col("one", T_LONGLONG)], &[vec![Some("1")]], false);
                assert_eq!(f.command(), [0x01]);
            },
            &format!(
                r#"c = mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop", {{"tls": true, "tls_ca": "{}"}})
println(mysql_query(c, "SELECT 1 AS one")[0]["one"])
mysql_close(c)
"#,
                pki.file("cert.pem")
            ),
        );
        assert!(ok, "{err}");
        assert_eq!(out, "1\n");
    }

    #[test]
    fn a_certificate_that_is_not_trusted_or_not_for_the_name_stops_the_login() {
        if !have_openssl() {
            return eprintln!("skipped: openssl is not installed");
        }
        let pki = Pki::new();
        let (cert, key) = (pki.file("cert.pem"), pki.file("key.pem"));
        let refuse = |script: String| {
            let (cert, key) = (cert.clone(), key.clone());
            scripted(
                move |mut f| {
                    f.greeting(
                        PROTOCOL_41 | SECURE_CONNECTION | PLUGIN_AUTH | SSL,
                        "mysql_native_password",
                        NONCE,
                    );
                    let _ = f.read();
                    f.upgrade_tls(&cert, &key);
                    // the client aborts the handshake: nothing else arrives
                    let mut b = [0u8; 1];
                    assert!(!matches!(std::io::Read::read(&mut f.s, &mut b), Ok(n) if n > 0));
                },
                &script,
            )
        };
        let (ok, out, _) = refuse(
            r#"try { mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop?tls=true") } catch e { println(e) }
"#
            .to_string(),
        );
        assert!(ok);
        assert!(out.contains("certificate verify failed"), "not trusted: {out}");
        let (ok, out, _) = refuse(format!(
            r#"try {{ mysql_connect("mysql://bob:secret@127.0.0.1:PORT/shop?tls=true&tls_server_name=other.example&tls_ca={}") }} catch e {{ println(e) }}
"#,
            pki.file("cert.pem")
        ));
        assert!(ok);
        assert!(out.contains("hostname mismatch"), "wrong name: {out}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// a real server

/// Needs KILLER_MYSQL_URL=mysql://user:password@host:port/database (a scratch database: the test creates and drops
/// the table `killer_live`). Run with `cargo test --test mysql_client -- --ignored`.
#[test]
#[ignore = "needs a real MySQL or MariaDB server: set KILLER_MYSQL_URL"]
fn live_server_round_trip() {
    let Ok(url) = std::env::var("KILLER_MYSQL_URL") else {
        return eprintln!("skipped: KILLER_MYSQL_URL is not set");
    };
    let script = r#"c = mysql_connect("URL")
mysql_exec(c, "DROP TABLE IF EXISTS killer_live")
mysql_exec(c, "CREATE TABLE killer_live (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(40), score DOUBLE, ok TINYINT(1), d DATE, dt DATETIME, tm TIME, b BLOB, big BIGINT UNSIGNED, dec2 DECIMAL(20,6), fl FLOAT)")
r = mysql_exec(c, "INSERT INTO killer_live (name, score, ok, d, dt, tm, b, big, dec2, fl) VALUES (?,?,?,?,?,?,?,?,?,?)", ["ann", 1.25, true, "2024-05-01", "2024-05-01 12:30:00", "-12:34:56", "hello", "18446744073709551615", "12345.678900", 1.1])
println(r["affected"], r["last_insert_id"])
mysql_exec(c, "INSERT INTO killer_live (name) VALUES (?)", ["Zoë ☃ 日本'; DROP TABLE killer_live; --"])
for sql in ["SELECT * FROM killer_live ORDER BY id"] {
  text = mysql_query(c, sql)
  bin = mysql_query(c, "SELECT * FROM killer_live WHERE id >= ? ORDER BY id", [1])
  println(len(text), len(bin))
  println(text[0]["name"], text[0]["score"], text[0]["ok"], text[0]["d"], text[0]["tm"], text[0]["b"], text[0]["big"], text[0]["dec2"], text[0]["fl"])
  println(bin[0]["name"], bin[0]["score"], bin[0]["ok"], bin[0]["d"], bin[0]["tm"], bin[0]["b"], bin[0]["big"], bin[0]["dec2"], bin[0]["fl"])
  println(text[1]["name"], bin[1]["name"], bin[1]["score"] == null)
}
try { mysql_query(c, "SELECT * FROM killer_missing") } catch e { println(e) }
println(mysql_query(c, "SELECT 1 AS still_ok")[0]["still_ok"])
mysql_exec(c, "DROP TABLE killer_live")
mysql_close(c)
"#
    .replace("URL", &url);
    let (ok, out, err) = run_script(&script);
    assert!(ok, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "1 1", "{out}");
    assert_eq!(lines[1], "2 2", "{out}");
    assert!(
        lines[2].starts_with("ann 1.25 1 2024-05-01 -12:34:56 hello 18446744073709551615 12345.6789 1.1"),
        "{out}"
    );
    assert_eq!(lines[2], lines[3], "text and binary protocols agree: {out}");
    assert!(lines[4].contains("DROP TABLE killer_live"), "{out}");
    assert!(
        lines[5].contains("killer_missing") && lines[5].contains("1146"),
        "{out}"
    );
    assert_eq!(lines[6], "1");
}

fn cell(rows: &Value, row: usize, key: &str) -> Value {
    match rows {
        Value::Array(a) => match a.to_vec().get(row) {
            Some(Value::Dict(d)) => d.get(key).unwrap_or(Value::Null),
            other => panic!("no row {row}: {other:?}"),
        },
        other => panic!("not rows: {other:?}"),
    }
}

fn number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => *n,
        other => panic!("not a number: {other:?}"),
    }
}

/// The same server and variable: `script` (multi-statements on for the call only) and `load` (batched prepared
/// INSERTs in a transaction) through the Rust API that `conn_open("mysql://...")` uses.
#[test]
#[ignore = "needs a real MySQL or MariaDB server: set KILLER_MYSQL_URL"]
fn live_server_script_and_load() {
    let Ok(url) = std::env::var("KILLER_MYSQL_URL") else {
        return eprintln!("skipped: KILLER_MYSQL_URL is not set");
    };
    let mut c = mysql_client::connect(&url).unwrap();
    assert!(!c.server_version().is_empty());
    c.script("DROP TABLE IF EXISTS killer_live_a; DROP TABLE IF EXISTS killer_live_b")
        .unwrap();
    c.script("CREATE TABLE killer_live_a (x INT); INSERT INTO killer_live_a VALUES (1), (2); INSERT INTO killer_live_a VALUES (3)")
        .unwrap();
    let n = c.query("SELECT COUNT(*) AS n FROM killer_live_a", &[]).unwrap();
    assert_eq!(number(&cell(&n, 0, "n")), 3.0);
    assert!(
        c.query("SELECT 1; SELECT 2", &[]).is_err(),
        "multi-statements is off outside script()"
    );
    assert!(c.script("SELECT 1; SELECT no_such_column_here").is_err());
    assert_eq!(
        c.exec("DELETE FROM killer_live_a WHERE x > ?", &[Value::Number(1.0)])
            .unwrap(),
        2.0
    );

    let rows = 2500;
    let cols = vec![
        Column {
            name: "id".into(),
            data: ColumnData::Int((0..rows).map(Some).collect()),
        },
        Column {
            name: "half".into(),
            data: ColumnData::Double(
                (0..rows)
                    .map(|i| if i % 5 == 0 { None } else { Some(i as f64 / 2.0) })
                    .collect(),
            ),
        },
        Column {
            name: "txt".into(),
            data: ColumnData::Str((0..rows).map(|i| Some(format!("row `{i}` 'q' ☃"))).collect()),
        },
        Column {
            name: "flag".into(),
            data: ColumnData::Bool((0..rows).map(|i| Some(i % 2 == 0)).collect()),
        },
    ];
    assert_eq!(c.load("killer_live_b", &cols).unwrap(), rows as f64);
    let r = c
        .query(
            "SELECT COUNT(*) AS n, SUM(id) AS s, SUM(flag) AS f, COUNT(half) AS h FROM killer_live_b",
            &[],
        )
        .unwrap();
    assert_eq!(number(&cell(&r, 0, "n")), 2500.0);
    assert_eq!(number(&cell(&r, 0, "s")), (0..2500).sum::<i64>() as f64);
    assert_eq!(number(&cell(&r, 0, "f")), 1250.0);
    assert_eq!(number(&cell(&r, 0, "h")), 2000.0);
    let one = c
        .query("SELECT txt FROM killer_live_b WHERE id = ?", &[Value::Number(7.0)])
        .unwrap();
    assert!(matches!(cell(&one, 0, "txt"), Value::Str(s) if s.as_str() == "row `7` 'q' ☃"));
    assert!(c.load("killer_live_b", &cols).is_err(), "the table exists already");
    assert!(c.ping().is_ok());
    c.script("DROP TABLE killer_live_a; DROP TABLE killer_live_b").unwrap();
    c.close();
}
