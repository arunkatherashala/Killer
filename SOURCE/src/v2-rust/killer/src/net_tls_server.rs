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
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Terminated {
    pub child: Child,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    /// The helper's diagnostics (on Windows without the port line it reports first, see [`terminate`]).
    pub stderr: Box<dyn Read + Send>,
}

/// How long the bridge waits for a TLS helper to be ready for the connection. PowerShell and .NET start in well under a
/// second on an idle machine but have been seen to take more than 15 s while a full test suite runs.
const HELPER_START: Duration = Duration::from_secs(120);

pub fn dbg_on() -> bool {
    std::env::var_os("KILLER_TLS_DEBUG").is_some()
}

fn t_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() % 1_000_000)
        .unwrap_or(0)
}

macro_rules! tdbg {
    ($($a:tt)*) => { if dbg_on() { eprintln!("[tls {} pid{}] {}", t_ms(), std::process::id(), format!($($a)*)); } };
}

fn fail<T>(msg: String) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg))
}

fn openssl_path(who: &str) -> Result<std::path::PathBuf, VmError> {
    crate::tool_path::openssl()
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS needs the `openssl` command-line tool: {}", who, e)))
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
        Err(e) => fail(format!(
            "{}(): TLS cannot start the `openssl` command-line tool ({})",
            who, e
        )),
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
        return fail(format!(
            "{}(): '{}' is not a valid PEM certificate: {}",
            who,
            cert,
            last_line(&c.stderr)
        ));
    }
    let k = run_openssl(&["pkey", "-in", key, "-pubout"], who)?;
    if !k.status.success() {
        return fail(format!(
            "{}(): '{}' is not a valid unencrypted PEM private key: {}",
            who,
            key,
            last_line(&k.stderr)
        ));
    }
    let norm = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n").trim().to_string();
    if norm(&c.stdout) != norm(&k.stdout) {
        return fail(format!(
            "{}(): the private key '{}' does not match the certificate '{}'",
            who, key, cert
        ));
    }
    Ok(())
}

#[cfg(any(windows, not(feature = "tls-rustls")))] // the openssl and PKCS#12 helpers
fn last_line(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Held while a TLS helper's port is picked and the helper is started (see [`terminate`]).
#[cfg(not(windows))]
static HELPER_SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(not(windows))]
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

/// The command that terminates TLS for one connection: it listens on a loopback port, takes one connection, speaks TLS
/// to it, and passes the plain text through its stdin (to the client) and stdout (from the client).
///
/// Everywhere but Windows this is `openssl s_server` on 127.0.0.1:`port`. On Windows the `openssl s_server` build was
/// found to block on its piped standard input (it only handles the network while stdin delivers data), so a small
/// PowerShell script using .NET `SslStream` does the TLS work there; `openssl` converts the PEM files to PKCS#12 once
/// per certificate and key ([`pkcs12_bundle`]), and each helper gets a one-off file with those bytes, which the script
/// deletes as soon as it has loaded it. The script listens on a port of its own choice
/// and reports it as the first line `KILLER_TLS_PORT <n>` on stderr once it listens (see [`terminate`]), and it gives
/// up when no connection arrives within [`HELPER_START`].
#[cfg(not(windows))]
fn terminator_command(port: u16, cert: &str, key: &str, _who: &str) -> Result<Command, VmError> {
    let mut cmd = Command::new(openssl_path(_who)?);
    cmd.arg("s_server")
        .arg("-quiet")
        .arg("-no_ign_eof")
        .arg("-naccept")
        .arg("1");
    cmd.arg("-accept")
        .arg(format!("127.0.0.1:{}", port))
        .arg("-cert")
        .arg(cert)
        .arg("-key")
        .arg(key);
    Ok(cmd)
}

/// Which certificate and key files a cached PKCS#12 bundle was made from: the paths plus each file's length and
/// modification time, so that a replaced or edited file makes a new bundle.
#[cfg(windows)]
type PfxKey = (
    String,
    String,
    Option<(u64, std::time::SystemTime)>,
    Option<(u64, std::time::SystemTime)>,
);

/// A PKCS#12 bundle and the password it is encrypted with.
#[cfg(windows)]
type Pfx = std::sync::Arc<(Vec<u8>, String)>;

/// PKCS#12 bundles made by `openssl pkcs12 -export` in this process. Without the cache every connection costs one
/// more `openssl` process (to convert the same PEM files again) before PowerShell can start.
#[cfg(windows)]
static PFX_CACHE: std::sync::Mutex<Vec<(PfxKey, Pfx)>> = std::sync::Mutex::new(Vec::new());

/// At most this many bundles are kept (one per certificate and key pair in use; the oldest is dropped).
#[cfg(windows)]
const PFX_CACHE_MAX: usize = 8;

#[cfg(windows)]
fn file_stamp(path: &str) -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The PKCS#12 bundle of `cert` + `key`, made once per pair of files (again when either file changes).
#[cfg(windows)]
fn pkcs12_bundle(cert: &str, key: &str, who: &str) -> Result<Pfx, VmError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id: PfxKey = (cert.to_string(), key.to_string(), file_stamp(cert), file_stamp(key));
    if let Some((_, b)) = PFX_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .find(|(k, _)| *k == id)
    {
        tdbg!("PKCS#12 bundle from the cache");
        return Ok(b.clone());
    }
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let pfx = std::env::temp_dir().join(format!("killer_tls_mk_{}_{}.pfx", std::process::id(), n));
    let pfx_s = pfx.to_string_lossy().to_string();
    // password for the PKCS#12 data, handed over through the environment (not argv)
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pw = format!("k{}-{}-{}", std::process::id(), nanos, n);
    let made = run_openssl_env(
        &[
            "pkcs12",
            "-export",
            "-inkey",
            key,
            "-in",
            cert,
            "-out",
            &pfx_s,
            "-passout",
            "env:KILLER_PFX_PW",
        ],
        &[("KILLER_PFX_PW", &pw)],
        who,
    );
    let bytes = std::fs::read(&pfx);
    let _ = std::fs::remove_file(&pfx);
    let made = made?;
    if !made.status.success() {
        return fail(format!(
            "{}(): cannot prepare the certificate for TLS: {}",
            who,
            last_line(&made.stderr)
        ));
    }
    let bytes = match bytes {
        Ok(b) if !b.is_empty() => b,
        _ => {
            return fail(format!(
                "{}(): cannot prepare the certificate for TLS: openssl wrote no PKCS#12 data",
                who
            ))
        }
    };
    tdbg!("PKCS#12 bundle made ({} bytes)", bytes.len());
    let bundle: Pfx = std::sync::Arc::new((bytes, pw));
    let mut cache = PFX_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.retain(|(k, _)| !(k.0 == id.0 && k.1 == id.1)); // an older bundle of the same paths is stale
    if cache.len() >= PFX_CACHE_MAX {
        cache.remove(0);
    }
    cache.push((id, bundle.clone()));
    Ok(bundle)
}

#[cfg(windows)]
fn terminator_command(cert: &str, key: &str, who: &str) -> Result<Command, VmError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let bundle = pkcs12_bundle(cert, key, who)?;
    let (pfx_bytes, pw) = (&bundle.0, &bundle.1);
    // one file per connection (the script deletes it once loaded), so concurrent helpers never share one
    let pfx = std::env::temp_dir().join(format!(
        "killer_tls_{}_{}.pfx",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let pfx_s = pfx.to_string_lossy().to_string();
    if let Err(e) = std::fs::write(&pfx, pfx_bytes) {
        let _ = std::fs::remove_file(&pfx);
        return fail(format!("{}(): cannot prepare the certificate for TLS: {}", who, e));
    }
    let q = pfx_s.replace('\'', "''");
    let accept_ms = HELPER_START.as_millis();
    let script = format!(
        "$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
$cert=New-Object System.Security.Cryptography.X509Certificates.X509Certificate2('{q}',$env:KILLER_PFX_PW)
Remove-Item -LiteralPath '{q}' -Force -ErrorAction SilentlyContinue
$l=New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback,0)
$l.Start()
[Console]::Error.WriteLine('{PORT_LINE} '+$l.LocalEndpoint.Port)
[Console]::Error.Flush()
$a=$l.AcceptTcpClientAsync()
if (-not $a.Wait({accept_ms})) {{
  $l.Stop()
  exit 2
}}
$c=$a.Result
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
    let ps = crate::tool_path::powershell()
        .map_err(|e| VmError::runtime_error(format!("{}(): cannot find PowerShell for TLS: {}", who, e)))?;
    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &base64(&utf16)]);
    cmd.env("KILLER_PFX_PW", pw);
    Ok(cmd)
}

#[cfg(windows)]
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n =
            (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// First stderr line of the Windows helper once it listens: `KILLER_TLS_PORT <port>`.
#[cfg(windows)]
const PORT_LINE: &str = "KILLER_TLS_PORT";

/// Reads what another thread forwards (the helper's stderr without its port line).
#[cfg(windows)]
struct ChanReader {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

#[cfg(windows)]
impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Split the helper's stderr: the port from its `KILLER_TLS_PORT <n>` line goes to the returned receiver (which
/// disconnects at once when the helper exits without reporting one), everything else to the returned reader.
#[cfg(windows)]
fn port_from_stderr(mut err: std::process::ChildStderr) -> (std::sync::mpsc::Receiver<u16>, Box<dyn Read + Send>) {
    let (port_tx, port_rx) = std::sync::mpsc::channel::<u16>();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut port_tx = Some(port_tx);
        let mut pending: Vec<u8> = Vec::new();
        let mut b = [0u8; 4096];
        loop {
            let n = match err.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if port_tx.is_none() {
                let _ = tx.send(b[..n].to_vec()); // nobody reading is fine: keep draining the pipe
                continue;
            }
            pending.extend_from_slice(&b[..n]);
            while let Some(i) = pending.iter().position(|c| *c == b'\n') {
                let line: Vec<u8> = pending.drain(..=i).collect();
                let text = String::from_utf8_lossy(&line);
                let port = text
                    .trim()
                    .strip_prefix(PORT_LINE)
                    .and_then(|p| p.trim().parse::<u16>().ok());
                match (port, port_tx.as_ref()) {
                    (Some(p), Some(ptx)) => {
                        tdbg!("helper listens on port {}", p);
                        let _ = ptx.send(p);
                        port_tx = None;
                    }
                    _ => {
                        let _ = tx.send(line);
                    }
                }
            }
            if port_tx.is_none() && !pending.is_empty() {
                let _ = tx.send(std::mem::take(&mut pending));
            }
        }
        if !pending.is_empty() {
            let _ = tx.send(pending);
        }
    });
    (
        port_rx,
        Box::new(ChanReader {
            rx,
            buf: Vec::new(),
            pos: 0,
        }),
    )
}

/// Start TLS termination for an accepted connection. Returns at once; the handshake happens in the background and the
/// first read on `stdout` waits for it.
pub fn terminate(raw: TcpStream, cert: &str, key: &str, who: &str) -> Result<Terminated, VmError> {
    terminate_with(raw, cert, key, who, None)
}

/// Called once the helper is connected to the bridge (ready to read the client's handshake).
type OnReady = Box<dyn FnOnce() + Send>;

/// [`terminate`], calling `on_ready` once the helper took over the connection: until then nothing reads the client's
/// handshake, so a handshake deadline must not run while the helper is still starting.
fn terminate_with(
    raw: TcpStream,
    cert: &str,
    key: &str,
    who: &str,
    on_ready: Option<OnReady>,
) -> Result<Terminated, VmError> {
    // Picking the port and starting the helper happen under one lock (Unix). Where a new socket gets its
    // close-on-exec flag only after it was created (macOS: no SOCK_CLOEXEC), a helper started by another thread
    // at that moment inherits the listening probe socket of `free_loopback_port`. That copy keeps listening on
    // the port after the probe is dropped: this connection's `s_server` then cannot bind it, the bridge below
    // connects into the copy's backlog instead, and the connection is reset when the other helper exits (curl:
    // "SSL_ERROR_SYSCALL" during the handshake).
    //
    // On Windows the helper picks its own port and reports it once it listens. The old way (pick a free port here,
    // release it, let the helper bind it, poll until a connection succeeds, give up after 15 s) failed under load:
    // PowerShell sometimes took longer than that to start, the bridge then closed the client socket with the
    // ClientHello unread (an RST: curl "(35) Recv failure: Connection was reset"), and the helper was left listening
    // for ever, holding the pipes it inherited. A released port can also be taken by another process meanwhile.
    #[cfg(not(windows))]
    let spawn_guard = HELPER_SPAWN.lock().unwrap_or_else(|p| p.into_inner());
    #[cfg(not(windows))]
    let port = match free_loopback_port() {
        Ok(p) => p,
        Err(e) => return fail(format!("{}(): cannot find a free local port for TLS: {}", who, e)),
    };
    #[cfg(not(windows))]
    let mut cmd = terminator_command(port, cert, key, who)?;
    #[cfg(windows)]
    let mut cmd = terminator_command(cert, key, who)?;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("{}(): cannot start the TLS helper process ({})", who, e)),
    };
    #[cfg(not(windows))]
    drop(spawn_guard);
    let (stdin, stdout, stderr) = (
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
        child.stderr.take().unwrap(),
    );
    #[cfg(windows)]
    let (port_rx, stderr) = port_from_stderr(stderr);
    #[cfg(not(windows))]
    let stderr: Box<dyn Read + Send> = Box::new(stderr);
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
        // wait until the helper listens
        #[cfg(windows)]
        let inner = match port_rx.recv_timeout(HELPER_START) {
            Ok(port) => TcpStream::connect(("127.0.0.1", port)).ok(),
            Err(e) => {
                tdbg!("helper not ready: {:?}", e);
                None
            }
        };
        #[cfg(not(windows))]
        let inner = {
            let deadline = Instant::now() + HELPER_START;
            loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(s) => break Some(s),
                    Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
                    Err(_) => break None,
                }
            }
        };
        let Some(inner) = inner else {
            let _ = r1.shutdown(Shutdown::Both);
            return;
        };
        let _ = inner.set_nodelay(true);
        if let Some(f) = on_ready {
            f();
        }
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
    Ok(Terminated {
        child,
        stdin,
        stdout,
        stderr,
    })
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
fn open_front_tls(raw: TcpStream, cert: &str, key: &str, on_ready: OnReady) -> Option<FrontTls> {
    let t = match terminate_with(raw, cert, key, "serve", Some(on_ready)) {
        Ok(t) => t,
        Err(e) => {
            tdbg!("TLS setup failed: {}", e);
            return None;
        }
    };
    let Terminated {
        child,
        stdin,
        stdout,
        stderr,
    } = t;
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
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("TLS state lost"))?
            .write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("TLS state lost"))?
            .flush()
    }
}

#[cfg(feature = "tls-rustls")]
fn open_front_tls(raw: TcpStream, cert: &str, key: &str, on_ready: OnReady) -> Option<FrontTls> {
    on_ready(); // in-process: the handshake is read at once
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
    active
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            if n >= max {
                None
            } else {
                Some(n + 1)
            }
        })
        .is_ok()
}

/// A TLS front for plain-text servers: listens on `front`, and for every connection terminates TLS and forwards the
/// plain text to `backend` (a loopback address). Used by `serve(..., {tls: {cert, key}})`. Stops when `stop` is set;
/// `active` counts the connections still being served, so the caller can let them finish before it exits.
pub fn spawn_front(
    front: TcpListener,
    backend: std::net::SocketAddr,
    cert: String,
    key: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    active: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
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
                    // The handshake deadline runs from the moment the TLS helper is ready, not from the accept: under
                    // load the helper can take longer than the deadline to start, and closing the socket then (with the
                    // ClientHello unread) resets an innocent client (curl: "(35) Recv failure: Connection was reset").
                    // The bridge gives up by itself when the helper never gets ready (HELPER_START).
                    let helper_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let born = Instant::now();
                    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    if let Ok(wd) = raw.try_clone() {
                        let (last, got_first, finished, helper_ready) =
                            (last.clone(), got_first.clone(), finished.clone(), helper_ready.clone());
                        std::thread::spawn(move || {
                            while !finished.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(500));
                                if !helper_ready.load(Ordering::SeqCst) {
                                    continue;
                                }
                                let now = born.elapsed();
                                let quiet = now.saturating_sub(Duration::from_millis(last.load(Ordering::SeqCst)));
                                let limit = if got_first.load(Ordering::SeqCst) {
                                    IDLE_TIMEOUT
                                } else {
                                    HANDSHAKE_TIMEOUT
                                };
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
                        let (r_last, r_ready) = (w_last.clone(), helper_ready);
                        let on_ready: OnReady = Box::new(move || {
                            tdbg!("helper ready {} ms after the accept", born.elapsed().as_millis());
                            r_last.store(born.elapsed().as_millis() as u64, Ordering::SeqCst);
                            r_ready.store(true, Ordering::SeqCst);
                        });
                        let Some((mut stdin, mut stdout, mut finish)) = open_front_tls(raw, &cert, &key, on_ready)
                        else {
                            return;
                        };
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
        const { assert!(super::MAX_TLS_CONNECTIONS > 0) };
    }
}

#[cfg(all(test, windows))]
mod b64_rfc4648_vectors {
    /// RFC 4648 section 10 test vectors, plus high bytes and padding, for this module's own encoder.
    #[test]
    fn encoder_matches_rfc_4648() {
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(plain.as_bytes()), enc);
        }
        assert_eq!(super::base64(&[0xfb, 0xff, 0xfe]), "+//+");
        assert_eq!(super::base64(&[0, 0, 0, 0]), "AAAAAA==");
    }
}

/// The Windows helper's PKCS#12 bundle is made once per certificate and key and made again when a file changes.
#[cfg(all(test, windows))]
mod pkcs12_cache {
    use std::process::Command;

    fn make_pair(dir: &std::path::Path, cn: &str) -> bool {
        Command::new("openssl")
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
                &format!("/CN={}", cn),
            ])
            .arg("-keyout")
            .arg(dir.join("key.pem"))
            .arg("-out")
            .arg(dir.join("cert.pem"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[test]
    fn bundle_is_cached_until_a_file_changes() {
        if crate::tool_path::openssl().is_err() {
            eprintln!("openssl not found: skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("killer_pfx_cache_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if !make_pair(&dir, "one") {
            eprintln!("openssl req failed: skipping");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let (cert, key) = (
            dir.join("cert.pem").to_string_lossy().to_string(),
            dir.join("key.pem").to_string_lossy().to_string(),
        );
        let a = super::pkcs12_bundle(&cert, &key, "test").unwrap();
        let b = super::pkcs12_bundle(&cert, &key, "test").unwrap();
        assert!(std::sync::Arc::ptr_eq(&a, &b), "the second call must reuse the bundle");
        assert!(!a.0.is_empty() && !a.1.is_empty());
        // a new certificate and key at the same paths: a new bundle, and the old one is dropped from the cache
        assert!(make_pair(&dir, "two"));
        let c = super::pkcs12_bundle(&cert, &key, "test").unwrap();
        assert!(!std::sync::Arc::ptr_eq(&a, &c), "a changed file must make a new bundle");
        let same_paths = super::PFX_CACHE
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.0 == cert && k.1 == key)
            .count();
        assert_eq!(same_paths, 1);
        // every helper gets its own file with the cached bytes
        let cmd = super::terminator_command(&cert, &key, "test").unwrap();
        let pw = cmd
            .get_envs()
            .find(|(k, _)| *k == "KILLER_PFX_PW")
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().to_string());
        assert_eq!(pw.as_deref(), Some(c.1.as_str()));
        let written: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| {
                        n.to_string_lossy()
                            .starts_with(&format!("killer_tls_{}_", std::process::id()))
                    })
                    .unwrap_or(false)
            })
            .collect();
        assert!(
            written
                .iter()
                .any(|p| std::fs::read(p).map(|b| b == c.0).unwrap_or(false)),
            "{:?}",
            written
        );
        for p in written {
            let _ = std::fs::remove_file(p);
        }
        // a missing key is still a clear error, not a cached bundle
        assert!(super::pkcs12_bundle(&cert, &dir.join("nope.pem").to_string_lossy(), "test").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
