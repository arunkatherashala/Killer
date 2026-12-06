//! TLS through rustls (only with `--features tls-rustls`): the in-process replacement for the `openssl` helper
//! processes used by `net_sock.rs` (tcp_connect_tls, wss://, tls_listen/tls_accept) and `net_tls_server.rs`
//! (serve with `tls`).
//!
//! Client side: certificates are checked against the bundled Mozilla roots (webpki-roots) plus an optional
//! `ca_file`, and the certificate must be valid for the host name that was dialled. There is no way to turn the
//! checks off. Server side: a PEM certificate chain and a PEM private key (PKCS#8, PKCS#1 RSA or SEC1 EC).
//!
//! A connection behaves like the helper process it replaces: a background thread drives the handshake and reads
//! the socket, so a handshake makes progress while the script is busy elsewhere (for example a script that is both
//! client and server of the same listener). Decrypted data reaches the script through a bounded channel; writes are
//! encrypted on the caller's thread. When the handshake or the connection fails, reads see the end of the stream,
//! writes are dropped (as with a helper that has exited: nothing goes out unencrypted), and `errors()` says why.
use crate::error::VmError;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

fn fail<T>(msg: String) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg))
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn roots(ca_file: Option<&str>, who: &str) -> Result<rustls::RootCertStore, VmError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(f) = ca_file {
        let (added, _) = roots.add_parsable_certificates(ca_certs(ca_file, who)?);
        if added == 0 {
            return fail(format!(
                "{}(): the ca_file '{}' holds no usable PEM certificate",
                who, f
            ));
        }
    }
    Ok(roots)
}

/// The certificates in a `ca_file` (empty without one).
fn ca_certs(ca_file: Option<&str>, who: &str) -> Result<Vec<CertificateDer<'static>>, VmError> {
    let Some(f) = ca_file else { return Ok(Vec::new()) };
    match CertificateDer::pem_file_iter(f) {
        Ok(it) => it
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| VmError::runtime_error(format!("{}(): cannot read the ca_file '{}': {}", who, f, e))),
        Err(e) => fail(format!("{}(): cannot read the ca_file '{}': {}", who, f, e)),
    }
}

/// The standard WebPKI verifier, plus one case it refuses on purpose: a self-signed certificate marked as a CA (what a
/// plain `openssl req -x509` makes) that the server presents as its own certificate. `openssl` accepts that when the
/// very same certificate is in the trusted `ca_file`, and so does this verifier, still checking the host name; the
/// validity dates were already checked (webpki checks them before the CA flag), and the handshake signature is
/// verified as usual. Certificates from the bundled roots never get this exception.
#[derive(Debug)]
struct Verifier {
    inner: Arc<rustls::client::WebPkiServerVerifier>,
    pinned: Vec<CertificateDer<'static>>,
}

impl rustls::client::danger::ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        match self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::Other(o)))
                if format!("{:?}", o).contains("CaUsedAsEndEntity")
                    && self.pinned.iter().any(|p| p.as_ref() == end_entity.as_ref()) =>
            {
                let parsed = rustls::server::ParsedCertificate::try_from(end_entity)?;
                rustls::client::verify_server_name(&parsed, server_name)?;
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            }
            other => other,
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn client_config(ca_file: Option<&str>, who: &str) -> Result<Arc<rustls::ClientConfig>, VmError> {
    static DEFAULT: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if ca_file.is_none() {
        if let Some(c) = DEFAULT.get() {
            return Ok(c.clone());
        }
    }
    let p = provider();
    let inner = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots(ca_file, who)?), p.clone())
        .build()
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS setup failed: {}", who, e)))?;
    let verifier = Arc::new(Verifier {
        inner,
        pinned: ca_certs(ca_file, who)?,
    });
    let cfg = rustls::ClientConfig::builder_with_provider(p)
        .with_safe_default_protocol_versions()
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS setup failed: {}", who, e)))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let cfg = Arc::new(cfg);
    if ca_file.is_none() {
        let _ = DEFAULT.set(cfg.clone());
    }
    Ok(cfg)
}

/// Load and check a server certificate chain and private key (both PEM). The messages match the `openssl` backend's.
pub fn server_config(cert: &str, key: &str, who: &str) -> Result<Arc<rustls::ServerConfig>, VmError> {
    for (what, f) in [("certificate", cert), ("private key", key)] {
        if !std::path::Path::new(f).is_file() {
            return fail(format!("{}(): the {} file '{}' does not exist", who, what, f));
        }
    }
    let chain: Vec<CertificateDer<'static>> = match CertificateDer::pem_file_iter(cert) {
        Ok(it) => it.collect::<Result<Vec<_>, _>>().map_err(|e| {
            VmError::runtime_error(format!("{}(): '{}' is not a valid PEM certificate: {}", who, cert, e))
        })?,
        Err(e) => return fail(format!("{}(): '{}' is not a valid PEM certificate: {}", who, cert, e)),
    };
    if chain.is_empty() {
        return fail(format!(
            "{}(): '{}' is not a valid PEM certificate: no CERTIFICATE block",
            who, cert
        ));
    }
    let pk = match PrivateKeyDer::from_pem_file(key) {
        Ok(k) => k,
        Err(e) => {
            return fail(format!(
                "{}(): '{}' is not a valid unencrypted PEM private key: {}",
                who, key, e
            ))
        }
    };
    let builder = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS setup failed: {}", who, e)))?
        .with_no_client_auth();
    match builder.with_single_cert(chain, pk) {
        Ok(c) => Ok(Arc::new(c)),
        Err(rustls::Error::InconsistentKeys(_)) => fail(format!(
            "{}(): the private key '{}' does not match the certificate '{}'",
            who, key, cert
        )),
        Err(e) => fail(format!(
            "{}(): cannot use the certificate '{}' with the key '{}': {}",
            who, cert, key, e
        )),
    }
}

/// The same checks as `server_config`, for `tls_listen` and `serve` before they bind.
pub fn check_credentials(cert: &str, key: &str, who: &str) -> Result<(), VmError> {
    server_config(cert, key, who).map(|_| ())
}

/// A rustls error as a message; certificate problems use the wording of `openssl` ("certificate verify failed",
/// "hostname mismatch", "certificate has expired").
fn describe(e: &rustls::Error) -> String {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => {
            let what = match c {
                C::NotValidForName | C::NotValidForNameContext { .. } => "hostname mismatch",
                C::Expired | C::ExpiredContext { .. } => "certificate has expired",
                C::NotValidYet | C::NotValidYetContext { .. } => "certificate is not yet valid",
                C::UnknownIssuer => "unable to get local issuer certificate (self-signed or unknown CA)",
                C::BadSignature => "certificate signature failure",
                C::Revoked => "certificate revoked",
                _ => "invalid certificate",
            };
            format!("certificate verify failed: {} ({})", what, e)
        }
        other => other.to_string(),
    }
}

struct Shared {
    conn: Mutex<rustls::Connection>,
    sock: TcpStream,
    failed: AtomicBool,
    errors: Mutex<String>,
    /// the reader thread has finished (end of stream, error, or close)
    done: AtomicBool,
}

impl Shared {
    fn fail(&self, msg: String) {
        if let Ok(mut g) = self.errors.lock() {
            if !g.is_empty() {
                g.push('\n');
            }
            g.push_str(&msg);
        }
        self.failed.store(true, Ordering::SeqCst);
    }
}

fn flush_tls(conn: &mut rustls::Connection, mut sock: &TcpStream) -> std::io::Result<()> {
    while conn.wants_write() {
        conn.write_tls(&mut sock)?;
    }
    Ok(())
}

/// The socket reader: feeds received bytes to rustls, sends handshake replies, and passes plain text on.
fn reader(sh: Arc<Shared>, tx: std::sync::mpsc::SyncSender<Vec<u8>>) {
    let mut rsock = match sh.sock.try_clone() {
        Ok(s) => s,
        Err(e) => {
            sh.fail(format!("cannot duplicate the socket: {}", e));
            sh.done.store(true, Ordering::SeqCst);
            return;
        }
    };
    let mut raw = vec![0u8; 16 * 1024];
    let mut plain_buf = vec![0u8; 16 * 1024];
    let mut deliver = true;
    'outer: loop {
        let n = match rsock.read(&mut raw) {
            Ok(0) => {
                let handshaking = sh.conn.lock().map(|c| c.is_handshaking()).unwrap_or(false);
                if handshaking && !sh.failed.load(Ordering::SeqCst) {
                    sh.fail("the peer closed the connection during the TLS handshake".to_string());
                }
                break;
            }
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                let handshaking = sh.conn.lock().map(|c| c.is_handshaking()).unwrap_or(false);
                if handshaking && !sh.failed.load(Ordering::SeqCst) {
                    sh.fail(format!("network error during the TLS handshake: {}", e));
                }
                break;
            }
        };
        let mut plain = Vec::new();
        let mut closed = false;
        {
            let mut g = match sh.conn.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            let mut slice = &raw[..n];
            while !slice.is_empty() {
                if let Err(e) = g.read_tls(&mut slice) {
                    sh.fail(format!("TLS read failed: {}", e));
                    break 'outer;
                }
                if let Err(e) = g.process_new_packets() {
                    let _ = flush_tls(&mut g, &sh.sock); // the alert that tells the peer why
                    sh.fail(describe(&e));
                    break 'outer;
                }
                loop {
                    match g.reader().read(&mut plain_buf) {
                        Ok(0) => {
                            closed = true; // close_notify
                            break;
                        }
                        Ok(k) => plain.extend_from_slice(&plain_buf[..k]),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => {
                            closed = true;
                            break;
                        }
                    }
                }
            }
            if flush_tls(&mut g, &sh.sock).is_err() {
                break;
            }
        }
        if deliver && !plain.is_empty() && tx.send(plain).is_err() {
            // nobody reads any more (the connection was closed): keep draining until the peer closes, so closing the
            // socket does not reset a reply the peer has not read yet
            deliver = false;
        }
        if closed {
            break;
        }
    }
    sh.done.store(true, Ordering::SeqCst);
}

/// The receiving half of a connection: plain text from the reader thread.
pub struct ReadHalf {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    timeout: Option<Duration>,
}

impl ReadHalf {
    pub fn set_timeout(&mut self, d: Option<Duration>) {
        self.timeout = d;
    }
}

impl Read for ReadHalf {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            let got = match self.timeout {
                Some(d) => self.rx.recv_timeout(d),
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match got {
                Ok(v) => self.pending = v,
                Err(RecvTimeoutError::Timeout) => return Err(std::io::Error::new(ErrorKind::TimedOut, "timed out")),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

/// The sending half of a connection; it also owns the close.
pub struct WriteHalf {
    sh: Arc<Shared>,
    closed: bool,
}

/// Longest a write waits for a handshake that has not finished while rustls' send buffer is full.
const HANDSHAKE_WRITE_WAIT: Duration = Duration::from_secs(30);

impl Write for WriteHalf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.closed {
            return Err(std::io::Error::new(
                ErrorKind::BrokenPipe,
                "the TLS connection is closed",
            ));
        }
        let deadline = Instant::now() + HANDSHAKE_WRITE_WAIT;
        loop {
            if self.sh.failed.load(Ordering::SeqCst) {
                return Ok(buf.len()); // dropped, as by a helper that has exited (see the module notes)
            }
            {
                let mut g = self
                    .sh
                    .conn
                    .lock()
                    .map_err(|_| std::io::Error::other("TLS state lost"))?;
                let n = g.writer().write(buf)?;
                flush_tls(&mut g, &self.sh.sock)?;
                if n > 0 || buf.is_empty() {
                    return Ok(n);
                }
            }
            // the handshake is still running and the buffer for data waiting on it is full
            if self.sh.done.load(Ordering::SeqCst) {
                return Ok(buf.len());
            }
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    ErrorKind::TimedOut,
                    "the TLS handshake did not finish",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if self.closed || self.sh.failed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut g = self
            .sh
            .conn
            .lock()
            .map_err(|_| std::io::Error::other("TLS state lost"))?;
        flush_tls(&mut g, &self.sh.sock)
    }
}

impl WriteHalf {
    /// Send close_notify and end the sending direction. With `wait`, give the peer up to that long to finish (read
    /// the rest and close its side) before returning, so a reply still in flight is not cut off by a reset.
    pub fn close(&mut self, wait: Option<Duration>) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Ok(mut g) = self.sh.conn.lock() {
            if !self.sh.failed.load(Ordering::SeqCst) {
                g.send_close_notify();
                let _ = flush_tls(&mut g, &self.sh.sock);
            }
        }
        let _ = self.sh.sock.shutdown(Shutdown::Write);
        // the reader thread ends at the peer's close or after this long of silence
        let _ = self.sh.sock.set_read_timeout(Some(Duration::from_secs(10)));
        if let Some(w) = wait {
            let end = Instant::now() + w;
            while !self.sh.done.load(Ordering::SeqCst) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    pub fn errors(&self) -> String {
        self.sh.errors.lock().map(|g| g.trim().to_string()).unwrap_or_default()
    }
}

impl Drop for WriteHalf {
    fn drop(&mut self) {
        self.close(None);
    }
}

fn start(conn: rustls::Connection, sock: TcpStream, who: &str) -> Result<(ReadHalf, WriteHalf), VmError> {
    let _ = sock.set_nonblocking(false);
    let _ = sock.set_read_timeout(None);
    let _ = sock.set_nodelay(true);
    let sh = Arc::new(Shared {
        conn: Mutex::new(conn),
        sock,
        failed: AtomicBool::new(false),
        errors: Mutex::new(String::new()),
        done: AtomicBool::new(false),
    });
    {
        // a client sends its hello at once
        let mut g = sh
            .conn
            .lock()
            .map_err(|_| VmError::runtime_error(format!("{}(): TLS state lost", who)))?;
        if let Err(e) = flush_tls(&mut g, &sh.sock) {
            return fail(format!("{}(): {}", who, e));
        }
    }
    let (tx, rx) = sync_channel::<Vec<u8>>(64);
    let sh2 = sh.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("killer-tls".to_string())
        .spawn(move || reader(sh2, tx))
    {
        return fail(format!("{}(): cannot start the TLS thread: {}", who, e));
    }
    Ok((
        ReadHalf {
            rx,
            pending: Vec::new(),
            timeout: None,
        },
        WriteHalf { sh, closed: false },
    ))
}

/// A verified TLS client connection over `sock` to `host` (a DNS name or an IP address).
pub fn client(sock: TcpStream, host: &str, ca_file: Option<&str>, who: &str) -> Result<(ReadHalf, WriteHalf), VmError> {
    let cfg = client_config(ca_file, who)?;
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| VmError::runtime_error(format!("{}(): bad host name", who)))?;
    let conn = rustls::ClientConnection::new(cfg, name)
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS setup failed: {}", who, e)))?;
    start(rustls::Connection::Client(conn), sock, who)
}

/// TLS server side for an accepted socket, with the certificate and key files (loaded now, so a renewed certificate
/// is used by the next connection).
pub fn server(sock: TcpStream, cert: &str, key: &str, who: &str) -> Result<(ReadHalf, WriteHalf), VmError> {
    let cfg = server_config(cert, key, who)?;
    let conn = rustls::ServerConnection::new(cfg)
        .map_err(|e| VmError::runtime_error(format!("{}(): TLS setup failed: {}", who, e)))?;
    start(rustls::Connection::Server(conn), sock, who)
}

#[cfg(test)]
mod tests {
    #[test]
    fn certificate_errors_use_the_openssl_wording() {
        use rustls::CertificateError as C;
        let d = |c: C| super::describe(&rustls::Error::InvalidCertificate(c));
        assert!(d(C::NotValidForName).contains("hostname mismatch"));
        assert!(d(C::Expired).contains("certificate has expired"));
        assert!(d(C::UnknownIssuer).starts_with("certificate verify failed"));
        assert!(!super::describe(&rustls::Error::HandshakeNotComplete).contains("verify"));
    }

    #[test]
    fn missing_files_are_reported_before_anything_else() {
        let e = super::server_config("/no/such/cert.pem", "/no/such/key.pem", "tls_listen")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("certificate file") && e.contains("does not exist"), "{e}");
    }
}
