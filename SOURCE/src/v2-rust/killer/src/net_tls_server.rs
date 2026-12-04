//! TLS server side, built the same way as the TLS client in `net_sock.rs`: no crates, the system `openssl` tool does
//! the cryptography. With `--features tls-rustls` the credentials check and the `serve` front use `net_rustls.rs`
//! instead (in-process, no helper processes).
//!
//! For every accepted TCP connection one `openssl s_server -naccept 1` child process is started on a private
//! loopback port. A bridge thread copies the raw (encrypted) bytes between the client socket and that port, and the
//! plain text travels through the child's stdin and stdout. The caller therefore gets three plain pipes
//! (`Terminated`) and never sees any TLS. Each connection has its own child, so connections are independent and a
//! failed handshake only affects that connection.
use crate::error::VmError;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Terminated {
    pub child: Child,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

pub fn dbg_on() -> bool {
    std::env::var_os("KILLER_TLS_DEBUG").is_some()
}

fn t_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 1_000_000).unwrap_or(0)
}

macro_rules! tdbg {
    ($($a:tt)*) => { if dbg_on() { eprintln!("[tls {} pid{}] {}", t_ms(), std::process::id(), format!($($a)*)); } };
}

fn fail<T>(msg: String) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg))
}

fn openssl_path(who: &str) -> Result<std::path::PathBuf, VmError> {
    crate::tool_path::openssl().map_err(|e| VmError::runtime_error(format!("{}(): TLS needs the `openssl` command-line tool: {}", who, e)))
}

#[cfg_attr(feature = "tls-rustls", allow(dead_code))]
fn run_openssl(args: &[&str], who: &str) -> Result<std::process::Output, VmError> {
    run_openssl_env(args, &[], who)
}

/// `envs` carries secrets (for example a password read through `-passout env:NAME`); they never go in `args`.
fn run_openssl_env(args: &[&str], envs: &[(&str, &str)], who: &str) -> Result<std::process::Output, VmError> {
    let mut c = Command::new(openssl_path(who)?);
    c.args(args).stdin(Stdio::null());
    for (k, v) in envs {
        c.env(k, v);
    }
    match c.output() {
        Ok(o) => Ok(o),
        Err(e) => fail(format!("{}(): TLS cannot start the `openssl` command-line tool ({})", who, e)),
    }
}

/// Check up front that the certificate and private key files are readable, valid and belong together (and, for the
/// default backend, that `openssl` exists), so that mistakes show up as one clear error instead of connections that
/// silently fail.
pub fn check_credentials(cert: &str, key: &str, who: &str) -> Result<(), VmError> {
    #[cfg(feature = "tls-rustls")]
    return crate::net_rustls::check_credentials(cert, key, who);
    #[cfg(not(feature = "tls-rustls"))]
    check_credentials_openssl(cert, key, who)
}

#[cfg(not(feature = "tls-rustls"))]
fn check_credentials_openssl(cert: &str, key: &str, who: &str) -> Result<(), VmError> {
    for (what, f) in [("certificate", cert), ("private key", key)] {
        if !std::path::Path::new(f).is_file() {
            return fail(format!("{}(): the {} file '{}' does not exist", who, what, f));
        }
    }
    let c = run_openssl(&["x509", "-in", cert, "-noout", "-pubkey"], who)?;
    if !c.status.success() {
        return fail(format!("{}(): '{}' is not a valid PEM certificate: {}", who, cert, last_line(&c.stderr)));
    }
    let k = run_openssl(&["pkey", "-in", key, "-pubout"], who)?;
    if !k.status.success() {
        return fail(format!("{}(): '{}' is not a valid unencrypted PEM private key: {}", who, key, last_line(&k.stderr)));
    }
    let norm = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n").trim().to_string();
    if norm(&c.stdout) != norm(&k.stdout) {
        return fail(format!("{}(): the private key '{}' does not match the certificate '{}'", who, key, cert));
    }
    Ok(())
}

fn last_line(b: &[u8]) -> String {
    String::from_utf8_lossy(b).lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").trim().to_string()
}

/// Held while a TLS helper's port is picked and the helper is started (see [`terminate`]).
#[cfg(not(windows))]
static HELPER_SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn free_loopback_port() -> std::io::Result<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

fn pump(mut from: TcpStream, mut to: TcpStream, tag: &str) {
    let mut b = [0u8; 16384];
    let mut total = 0usize;
    loop {
        match from.read(&mut b) {
            Ok(0) => {
                tdbg!("{} EOF after {} bytes", tag, total);
                break;
            }
            Ok(n) => {
                total += n;
                if let Err(e) = to.write_all(&b[..n]) {
                    tdbg!("{} write error {:?} after {} bytes", tag, e, total);
                    break;
                }
            }
            Err(e) => {
                tdbg!("{} read error {:?} after {} bytes", tag, e, total);
                break;
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
    let _ = from.shutdown(Shutdown::Read);
}

/// The command that terminates TLS for one connection: it listens on 127.0.0.1:`port`, takes one connection, speaks TLS
/// to it, and passes the plain text through its stdin (to the client) and stdout (from the client).
///
/// Everywhere but Windows this is `openssl s_server`. On Windows the `openssl s_server` build was found to block on its
/// piped standard input (it only handles the network while stdin delivers data), so a small PowerShell script using
/// .NET `SslStream` does the TLS work there; `openssl` converts the PEM files to a one-off PKCS#12 file, which the script
/// deletes as soon as it has loaded it.
#[cfg(not(windows))]
fn terminator_command(port: u16, cert: &str, key: &str, _who: &str) -> Result<Command, VmError> {
    let mut cmd = Command::new(openssl_path(_who)?);
    cmd.arg("s_server").arg("-quiet").arg("-no_ign_eof").arg("-naccept").arg("1");
    cmd.arg("-accept").arg(format!("127.0.0.1:{}", port)).arg("-cert").arg(cert).arg("-key").arg(key);
    Ok(cmd)
}

#[cfg(windows)]
fn terminator_command(port: u16, cert: &str, key: &str, who: &str) -> Result<Command, VmError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let pfx = std::env::temp_dir().join(format!("killer_tls_{}_{}.pfx", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let pfx_s = pfx.to_string_lossy().to_string();
    // one-off password for the temporary PKCS#12 file, handed over through the environment (not argv)
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let pw = format!("k{}-{}-{}", std::process::id(), nanos, SEQ.load(Ordering::SeqCst));
    let made = run_openssl_env(&["pkcs12", "-export", "-inkey", key, "-in", cert, "-out", &pfx_s, "-passout", "env:KILLER_PFX_PW"], &[("KILLER_PFX_PW", &pw)], who)?;
    if !made.status.success() {
        let _ = std::fs::remove_file(&pfx);
        return fail(format!("{}(): cannot prepare the certificate for TLS: {}", who, last_line(&made.stderr)));
    }
    let q = pfx_s.replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
$cert=New-Object System.Security.Cryptography.X509Certificates.X509Certificate2('{q}',$env:KILLER_PFX_PW)
Remove-Item -LiteralPath '{q}' -Force -ErrorAction SilentlyContinue
$l=New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback,{port})
$l.Start()
$c=$l.AcceptTcpClient()
$l.Stop()
$ssl=New-Object System.Net.Security.SslStream($c.GetStream(),$false)
try {{
  $ssl.AuthenticateAsServer($cert)
}} catch {{
  $c.Client.Shutdown([System.Net.Sockets.SocketShutdown]::Send)
  $c.Client.ReceiveTimeout=1000
  $b=New-Object byte[] 4096
  try {{ while ($c.Client.Receive($b) -gt 0) {{}} }} catch {{}}
  $c.Close()
  exit 1
}}
$in=[Console]::OpenStandardInput()
$out=[Console]::OpenStandardOutput()
$up=$ssl.CopyToAsync($out)
$down=$in.CopyToAsync($ssl)
$first=[System.Threading.Tasks.Task]::WaitAny([System.Threading.Tasks.Task[]]@($up,$down))
if ($first -eq 1) {{
  $ssl.Flush()
  $c.Client.Shutdown([System.Net.Sockets.SocketShutdown]::Send)
  [void]$up.Wait(3000)
}}
$ssl.Dispose()
$c.Close()
"
    );
    let mut utf16 = Vec::with_capacity(script.len() * 2);
    for u in script.encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    let ps = crate::tool_path::powershell().map_err(|e| VmError::runtime_error(format!("{}(): cannot find PowerShell for TLS: {}", who, e)))?;
    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &base64(&utf16)]);
    cmd.env("KILLER_PFX_PW", &pw);
    Ok(cmd)
}

#[cfg(windows)]
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Start TLS termination for an accepted connection. Returns at once; the handshake happens in the background and the
/// first read on `stdout` waits for it.
pub fn terminate(raw: TcpStream, cert: &str, key: &str, who: &str) -> Result<Terminated, VmError> {
    // Picking the port and starting the helper happen under one lock (Unix). Where a new socket gets its
    // close-on-exec flag only after it was created (macOS: no SOCK_CLOEXEC), a helper started by another thread
    // at that moment inherits the listening probe socket of `free_loopback_port`. That copy keeps listening on
    // the port after the probe is dropped: this connection's `s_server` then cannot bind it, the bridge below
    // connects into the copy's backlog instead, and the connection is reset when the other helper exits (curl:
    // "SSL_ERROR_SYSCALL" during the handshake).
    #[cfg(not(windows))]
    let spawn_guard = HELPER_SPAWN.lock().unwrap_or_else(|p| p.into_inner());
    let port = match free_loopback_port() {
        Ok(p) => p,
        Err(e) => return fail(format!("{}(): cannot find a free local port for TLS: {}", who, e)),
    };
    let mut cmd = terminator_command(port, cert, key, who)?;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("{}(): cannot start the TLS helper process ({})", who, e)),
    };
    #[cfg(not(windows))]
    drop(spawn_guard);
    let (stdin, stdout, stderr) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let _ = raw.set_nonblocking(false);
    let _ = raw.set_read_timeout(None);
    let (r1, r2) = match (raw.try_clone(), raw.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return fail(format!("{}(): cannot duplicate the client socket", who));
        }
    };
    drop(raw);
    std::thread::spawn(move || {
        // wait for s_server to start listening
        let deadline = Instant::now() + Duration::from_secs(15);
        let inner = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(s) => break s,
                Err(e) if Instant::now() < deadline => { let _ = e; std::thread::sleep(Duration::from_millis(15)) }
                Err(_) => {
                    let _ = r1.shutdown(Shutdown::Both);
                    return;
                }
            }
        };
        let _ = inner.set_nodelay(true);
        let inner2 = match inner.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let r1b = r1.try_clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            pump(r2, inner2, "client->helper"); // client -> openssl
            let _ = done_tx.send(());
        });
        pump(inner, r1, "helper->client"); // openssl -> client; ends with a FIN (shutdown Write) towards the client
        // Closing a TCP socket that still has unread incoming data makes the stack send RST, and an RST discards the
        // reply the client has not read yet (curl exit 56). So only half-close towards the client and wait for the
        // client's own FIN (it sends it after reading the reply and its close_notify) before closing for good.
        let waited = done_rx.recv_timeout(Duration::from_secs(10));
        if let Ok(r) = r1b {
            tdbg!("bridge closing client socket (client finished: {})", waited.is_ok());
            let _ = r.shutdown(Shutdown::Both);
        }
    });
    Ok(Terminated { child, stdin, stdout, stderr })
}

/// Give a child that was told to finish (its stdin closed) a moment to flush and exit, then kill it.
pub fn reap(child: &mut Child, grace: Duration) {
    let end = Instant::now() + grace;
    while Instant::now() < end {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// How one front connection ends: `done(grace)` is called after the plain-text writer was dropped.
trait Finish {
    fn done(&mut self, grace: Duration);
}

#[cfg(not(feature = "tls-rustls"))]
struct ReapChild(Child);
#[cfg(not(feature = "tls-rustls"))]
impl Finish for ReapChild {
    fn done(&mut self, grace: Duration) {
        reap(&mut self.0, grace);
    }
}

/// TLS for one `serve` front connection: (plain text to the client, plain text from the client, finisher).
type FrontTls = (Box<dyn Write + Send>, Box<dyn Read + Send>, Box<dyn Finish + Send>);

#[cfg(not(feature = "tls-rustls"))]
fn open_front_tls(raw: TcpStream, cert: &str, key: &str) -> Option<FrontTls> {
    let t = terminate(raw, cert, key, "serve").ok()?;
    let Terminated { child, stdin, stdout, stderr } = t;
    if dbg_on() {
        std::thread::spawn(move || {
            let mut e = stderr;
            let mut t = String::new();
            let _ = e.read_to_string(&mut t);
            if !t.trim().is_empty() {
                tdbg!("helper stderr: {}", t.trim());
            }
        });
    } else {
        drop(stderr);
    }
    Some((Box::new(stdin), Box::new(stdout), Box::new(ReapChild(child))))
}

#[cfg(feature = "tls-rustls")]
struct CloseTls(std::sync::Arc<std::sync::Mutex<crate::net_rustls::WriteHalf>>);
#[cfg(feature = "tls-rustls")]
impl Finish for CloseTls {
    fn done(&mut self, grace: Duration) {
        if let Ok(mut w) = self.0.lock() {
            w.close(Some(grace.min(Duration::from_secs(10))));
        }
    }
}
#[cfg(feature = "tls-rustls")]
struct SharedWriter(std::sync::Arc<std::sync::Mutex<crate::net_rustls::WriteHalf>>);
#[cfg(feature = "tls-rustls")]
impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().map_err(|_| std::io::Error::other("TLS state lost"))?.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().map_err(|_| std::io::Error::other("TLS state lost"))?.flush()
    }
}

#[cfg(feature = "tls-rustls")]
fn open_front_tls(raw: TcpStream, cert: &str, key: &str) -> Option<FrontTls> {
    let (r, w) = match crate::net_rustls::server(raw, cert, key, "serve") {
        Ok(rw) => rw,
        Err(e) => {
            tdbg!("TLS setup failed: {}", e);
            return None;
        }
    };
    let w = std::sync::Arc::new(std::sync::Mutex::new(w));
    Some((Box::new(SharedWriter(w.clone())), Box::new(r), Box::new(CloseTls(w))))
}

/// Most simultaneous TLS client connections `spawn_front` serves; further ones are dropped at once.
pub const MAX_TLS_CONNECTIONS: usize = 128;
/// A client must deliver its first request bytes (handshake included) within this long.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// A connection with no traffic for this long is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Reserve a connection slot; false when `max` are already in use.
pub fn admit(active: &std::sync::atomic::AtomicUsize, max: usize) -> bool {
    use std::sync::atomic::Ordering;
    active.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| if n >= max { None } else { Some(n + 1) }).is_ok()
}

/// A TLS front for plain-text servers: listens on `front`, and for every connection terminates TLS and forwards the
/// plain text to `backend` (a loopback address). Used by `serve(..., {tls: {cert, key}})`. Stops when `stop` is set;
/// `active` counts the connections still being served, so the caller can let them finish before it exits.
pub fn spawn_front(front: TcpListener, backend: std::net::SocketAddr, cert: String, key: String, stop: std::sync::Arc<std::sync::atomic::AtomicBool>, active: std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::Ordering;
    let _ = front.set_nonblocking(true);
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match front.accept() {
                Ok((raw, _)) => {
                    if !admit(&active, MAX_TLS_CONNECTIONS) {
                        tdbg!("too many TLS connections; dropping one");
                        drop(raw);
                        continue;
                    }
                    let (cert, key) = (cert.clone(), key.clone());
                    struct Active(std::sync::Arc<std::sync::atomic::AtomicUsize>);
                    impl Drop for Active {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let token = Active(active.clone());
                    // watchdog: closes the client socket when the handshake stalls or the connection goes idle
                    let last = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)); // ms since `born` of the last traffic
                    let got_first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let born = Instant::now();
                    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    if let Ok(wd) = raw.try_clone() {
                        let (last, got_first, finished) = (last.clone(), got_first.clone(), finished.clone());
                        std::thread::spawn(move || {
                            while !finished.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(500));
                                let now = born.elapsed();
                                let quiet = now.saturating_sub(Duration::from_millis(last.load(Ordering::SeqCst)));
                                let limit = if got_first.load(Ordering::SeqCst) { IDLE_TIMEOUT } else { HANDSHAKE_TIMEOUT };
                                if quiet > limit {
                                    let _ = wd.shutdown(Shutdown::Both);
                                    return;
                                }
                            }
                        });
                    }
                    let (w_last, w_first) = (last.clone(), got_first.clone());
                    std::thread::spawn(move || {
                        let _token = token;
                        struct Fin(std::sync::Arc<std::sync::atomic::AtomicBool>);
                        impl Drop for Fin {
                            fn drop(&mut self) {
                                self.0.store(true, Ordering::SeqCst);
                            }
                        }
                        let _fin = Fin(finished);
                        let Some((mut stdin, mut stdout, mut finish)) = open_front_tls(raw, &cert, &key) else { return };
                        // Wait for the first plain-text bytes before touching the backend: the helper start-up and the
                        // handshake can take seconds under load, and a backend connection that sits idle meanwhile holds
                        // up the (single-threaded) HTTP loop and runs into its request timeout (408).
                        let mut first = [0u8; 16384];
                        let first_n = match stdout.read(&mut first) {
                            Ok(n) if n > 0 => n,
                            _ => {
                                tdbg!("no request arrived (handshake failed or client left)");
                                drop(stdin);
                                finish.done(Duration::from_millis(200));
                                return;
                            }
                        };
                        w_first.store(true, Ordering::SeqCst);
                        w_last.store(born.elapsed().as_millis() as u64, Ordering::SeqCst);
                        let back = match TcpStream::connect(backend) {
                            Ok(b) => b,
                            Err(_) => {
                                drop(stdin);
                                finish.done(Duration::from_millis(200));
                                return;
                            }
                        };
                        let mut back_r = match back.try_clone() {
                            Ok(b) => b,
                            Err(_) => return,
                        };
                        let mut back_w = back;
                        if back_w.write_all(&first[..first_n]).is_err() {
                            drop(stdin);
                            finish.done(Duration::from_millis(200));
                            return;
                        }
                        // client -> backend
                        let up_last = w_last.clone();
                        let up = std::thread::spawn(move || {
                            let mut b = [0u8; 16384];
                            while let Ok(n) = stdout.read(&mut b) {
                                if n == 0 || back_w.write_all(&b[..n]).is_err() {
                                    break;
                                }
                                up_last.store(born.elapsed().as_millis() as u64, Ordering::SeqCst);
                            }
                            let _ = back_w.shutdown(Shutdown::Write);
                        });
                        // backend -> client
                        let mut b = [0u8; 16384];
                        while let Ok(n) = back_r.read(&mut b) {
                            if n == 0 || stdin.write_all(&b[..n]).is_err() || stdin.flush().is_err() {
                                break;
                            }
                            w_last.store(born.elapsed().as_millis() as u64, Ordering::SeqCst);
                        }
                        drop(stdin); // EOF: s_server finishes the connection
                        finish.done(Duration::from_secs(20));
                        let _ = up.join();
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    });
}

#[cfg(test)]
mod conn_cap_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn admit_caps_concurrent_connections() {
        let n = AtomicUsize::new(0);
        for _ in 0..3 {
            assert!(super::admit(&n, 3));
        }
        assert!(!super::admit(&n, 3));
        assert_eq!(n.load(Ordering::SeqCst), 3);
        n.fetch_sub(1, Ordering::SeqCst);
        assert!(super::admit(&n, 3));
        assert!(super::MAX_TLS_CONNECTIONS > 0);
    }
}

#[cfg(all(test, windows))]
mod b64_rfc4648_vectors {
    /// RFC 4648 section 10 test vectors, plus high bytes and padding, for this module's own encoder.
    #[test]
    fn encoder_matches_rfc_4648() {
        for (plain, enc) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(plain.as_bytes()), enc);
        }
        assert_eq!(super::base64(&[0xfb, 0xff, 0xfe]), "+//+");
        assert_eq!(super::base64(&[0, 0, 0, 0]), "AAAAAA==");
    }
}
