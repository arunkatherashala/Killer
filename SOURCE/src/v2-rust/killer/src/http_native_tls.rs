//! TLS for the in-process HTTP client (`http_native.rs`): rustls with certificate verification on.
//!
//! Trusted roots, the same set curl used: the bundled Mozilla roots (webpki-roots), the operating system's store
//! (Windows: the ROOT system store that schannel curl trusts, where a company proxy CA is usually installed; Unix: the
//! system CA bundle file), and the PEM file named by `CURL_CA_BUNDLE` or `SSL_CERT_FILE` (for a proxy that replaces
//! certificates). Only `insecure: true` of `http_request` disables the checks; `http_req::exec` prints the warning.
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static P: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone()
}

/// The extra CA file from `CURL_CA_BUNDLE` or `SSL_CERT_FILE`.
pub fn ca_file() -> Option<String> {
    ["CURL_CA_BUNDLE", "SSL_CERT_FILE"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// What the TLS settings of a connection depend on (part of the pool key).
pub fn profile(insecure: bool) -> String {
    format!("{}|{}", insecure, ca_file().unwrap_or_default())
}

/// The certificates of the Windows ROOT system store (crypt32 FFI: the one `unsafe` use in the HTTP client).
#[cfg(windows)]
#[allow(unsafe_code)]
fn os_roots() -> Vec<CertificateDer<'static>> {
    use std::ffi::c_void;
    #[repr(C)]
    struct CertContext {
        encoding: u32,
        data: *const u8,
        len: u32,
        info: *mut c_void,
        store: *mut c_void,
    }
    #[link(name = "crypt32")]
    extern "system" {
        fn CertOpenSystemStoreW(prov: usize, name: *const u16) -> *mut c_void;
        fn CertEnumCertificatesInStore(store: *mut c_void, prev: *const CertContext) -> *const CertContext;
        fn CertCloseStore(store: *mut c_void, flags: u32) -> i32;
    }
    let name: Vec<u16> = "ROOT".encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = Vec::new();
    // SAFETY: the store handle is checked for null; each context returned by CertEnumCertificatesInStore stays valid
    // until the next call, and its bytes are copied before that; the store is closed once.
    unsafe {
        let store = CertOpenSystemStoreW(0, name.as_ptr());
        if store.is_null() {
            return out;
        }
        let mut ctx: *const CertContext = std::ptr::null();
        loop {
            ctx = CertEnumCertificatesInStore(store, ctx);
            if ctx.is_null() {
                break;
            }
            let c = &*ctx;
            // X509_ASN_ENCODING
            if c.encoding & 1 == 1 && !c.data.is_null() && c.len > 0 {
                let bytes = std::slice::from_raw_parts(c.data, c.len as usize).to_vec();
                out.push(CertificateDer::from(bytes));
            }
        }
        CertCloseStore(store, 0);
    }
    out
}

#[cfg(not(windows))]
fn os_roots() -> Vec<CertificateDer<'static>> {
    for f in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/pki/tls/cacert.pem",
        "/etc/ssl/cert.pem",
    ] {
        if let Ok(it) = CertificateDer::pem_file_iter(f) {
            let v: Vec<_> = it.filter_map(|c| c.ok()).collect();
            if !v.is_empty() {
                return v;
            }
        }
    }
    Vec::new()
}

fn cached_os_roots() -> &'static [CertificateDer<'static>] {
    static R: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    R.get_or_init(os_roots)
}

fn bad_config(msg: String) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, msg)
}

/// Accepts any certificate (only for `insecure: true`); handshake signatures are still checked.
#[derive(Debug)]
struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn build(insecure: bool, ca: Option<&str>) -> io::Result<Arc<rustls::ClientConfig>> {
    let p = provider();
    let builder = rustls::ClientConfig::builder_with_provider(p.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| bad_config(format!("TLS setup failed: {}", e)))?;
    let mut cfg = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(p)))
            .with_no_client_auth()
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        roots.add_parsable_certificates(cached_os_roots().iter().cloned());
        if let Some(f) = ca {
            let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(f)
                .and_then(|it| it.collect::<Result<Vec<_>, _>>())
                .map_err(|e| bad_config(format!("error setting certificate file: {} ({})", f, e)))?;
            let (added, _) = roots.add_parsable_certificates(certs);
            if added == 0 {
                return Err(bad_config(format!(
                    "error setting certificate file: {} holds no usable PEM certificate",
                    f
                )));
            }
        }
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// The client config for these settings, built once per (insecure, CA file) and shared (with its session cache).
pub fn config(insecure: bool) -> io::Result<Arc<rustls::ClientConfig>> {
    type Cache = Mutex<HashMap<(bool, Option<String>), Arc<rustls::ClientConfig>>>;
    static C: OnceLock<Cache> = OnceLock::new();
    let ca = if insecure { None } else { ca_file() };
    let key = (insecure, ca.clone());
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(c) = cache.lock().ok().and_then(|g| g.get(&key).cloned()) {
        return Ok(c);
    }
    let c = build(insecure, ca.as_deref())?;
    if let Ok(mut g) = cache.lock() {
        g.insert(key, c.clone());
    }
    Ok(c)
}

/// Run the TLS handshake with `host` over `tcp` (its timeouts already set). Certificate errors come back as an
/// `io::Error` wrapping the `rustls::Error` (see [`rustls_error`]); a bad CA file as `InvalidInput`.
pub fn handshake(tcp: &mut TcpStream, host: &str, insecure: bool) -> io::Result<rustls::ClientConnection> {
    let cfg = config(insecure)?;
    let name =
        ServerName::try_from(host.to_string()).map_err(|_| bad_config(format!("bad TLS host name '{}'", host)))?;
    let mut conn =
        rustls::ClientConnection::new(cfg, name).map_err(|e| bad_config(format!("TLS setup failed: {}", e)))?;
    while conn.is_handshaking() {
        conn.complete_io(tcp)?;
    }
    Ok(conn)
}

/// curl-style text for a rustls failure inside an `io::Error`, and whether it is worth retrying (a certificate
/// problem is not; other handshake failures are, like curl's exit 35).
pub fn rustls_error(e: &io::Error) -> Option<(String, bool)> {
    if e.kind() == ErrorKind::InvalidInput {
        return Some((e.to_string(), false));
    }
    let r = e.get_ref()?.downcast_ref::<rustls::Error>()?;
    use rustls::CertificateError as C;
    Some(match r {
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
            (
                format!("SSL certificate problem: certificate verify failed: {} ({}). Behind a proxy that replaces certificates, point CURL_CA_BUNDLE at its CA file", what, r),
                false,
            )
        }
        other => (format!("SSL connect error: {}", other), true),
    })
}
