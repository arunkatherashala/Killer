//! In-process HTTP/1.1 client behind `http_req::exec`, `http_req::fetch_bytes` and `llm_stream` (#79).
//!
//! Every AI call used to start a `curl` process (about 220 ms on Windows). This client talks HTTP/1.1 itself:
//! `http://` over `std::net::TcpStream`, `https://` over rustls (see `http_native_tls.rs`), with a keep-alive pool
//! per host, so a loop of `llm_embed` calls reuses one connection. It is only built with the default `tls-rustls`
//! feature; `KILLER_HTTP_CURL=1` (or a build without that feature) keeps the curl path.
//!
//! It keeps the properties of the curl path (src/http_req.rs):
//! - the same checks run first: scheme policy, SSRF guard (and it connects only to the addresses the guard checked),
//!   header validation; no process is started, so no URL, key or body can reach a command line;
//! - TLS certificates are verified (bundled Mozilla roots, the OS store as curl/schannel uses it, plus the file in
//!   `CURL_CA_BUNDLE` / `SSL_CERT_FILE`); only `insecure: true` turns checks off, with the same stderr warning;
//! - `timeout` is a deadline for the whole request, like `curl --max-time`; retries and backoff stay in `exec`;
//! - redirects are never followed by `exec` (as curl without `-L`); `fetch_bytes` follows them hop by hop through
//!   the guard; `fetch_bytes` stops reading at its byte limit;
//! - `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY` are honoured (CONNECT for https, absolute-form requests
//!   for http). Loopback targets never go through a proxy. A `socks*://` or `https://` proxy falls back to curl.
//!
//! Bodies: `Content-Length`, chunked, or read to the end of the connection. `Accept-Encoding: identity` is sent
//! (curl sent no Accept-Encoding and decoded nothing either), so responses arrive uncompressed.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::http_req::{Dial, ReqSpec, Resp};

/// Most idle connections kept per pool key.
const MAX_IDLE_PER_KEY: usize = 4;
/// An idle connection older than this is closed instead of reused (servers commonly drop idle ones after 60 s+).
const IDLE_LIMIT: Duration = Duration::from_secs(30);
/// Longest response head accepted.
const MAX_HEAD: usize = 256 * 1024;

static OPENED: AtomicUsize = AtomicUsize::new(0);

/// Connections this process has opened through the native client (tests: keep-alive reuse).
pub fn connections_opened() -> usize {
    OPENED.load(Ordering::SeqCst)
}

/// True when `KILLER_HTTP_CURL` asks for the old curl path.
pub fn curl_forced() -> bool {
    matches!(
        std::env::var("KILLER_HTTP_CURL").as_deref().map(str::trim),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

/// Whether the native client handles `spec` (else the caller uses curl).
pub fn handles(spec: &ReqSpec) -> bool {
    if curl_forced() || spec.output.is_some() {
        return false;
    }
    match Url::parse(&spec.url) {
        Some(u) => !u.zoned && proxy_for(&u).is_ok(),
        None => false,
    }
}

// --- URL ------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    pub https: bool,
    /// lower-case, no brackets
    pub host: String,
    pub port: u16,
    /// path and query, never empty, no fragment
    pub target: String,
    /// `user:password` (percent-decoded) from the authority, if any
    pub userinfo: Option<String>,
    /// value of the Host header
    pub host_header: String,
    /// an IPv6 literal with a zone id (left to curl)
    pub zoned: bool,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(b[i + 1]) << 4 | hex(b[i + 2]));
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Url {
    pub fn parse(url: &str) -> Option<Url> {
        let (scheme, rest) = url.trim().split_once("://")?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(i) => (Some(pct_decode(&authority[..i])), &authority[i + 1..]),
            None => (None, authority),
        };
        let host = crate::http_req::url_host(url)?;
        let port = crate::http_req::url_port(url);
        let bracketed = hostport.starts_with('[');
        let default_port = if https { 443 } else { 80 };
        let shown = if bracketed { format!("[{}]", host) } else { host.clone() };
        let host_header = if port == default_port {
            shown
        } else {
            format!("{}:{}", shown, port)
        };
        let mut path = &rest[end..];
        if let Some(h) = path.find('#') {
            path = &path[..h];
        }
        let mut target = String::with_capacity(path.len() + 1);
        if !path.starts_with('/') {
            target.push('/');
        }
        for b in path.bytes() {
            if b >= 0x80 {
                target.push_str(&format!("%{:02X}", b));
            } else {
                target.push(b as char);
            }
        }
        Some(Url {
            https,
            zoned: bracketed && host.contains('%'),
            host,
            port,
            target,
            userinfo,
            host_header,
        })
    }
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// --- proxy ----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    /// `Basic ...` value for Proxy-Authorization
    pub auth: Option<String>,
}

/// A proxy setting this client does not speak (`socks*://`, `https://`): such requests go through curl.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnsupportedProxy;

fn env_nonempty(names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// Parse a proxy setting (`host:port`, `http://user:pw@host:port/`). `Err` for a kind this client does not speak.
pub fn parse_proxy(v: &str) -> Result<Proxy, UnsupportedProxy> {
    let v = v.trim();
    let rest = match v.split_once("://") {
        Some((s, r)) if s.eq_ignore_ascii_case("http") => r,
        Some(_) => return Err(UnsupportedProxy), // https://, socks4://, socks5h:// ... stay with curl
        None => v,
    };
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let fake = format!("http://{}/", authority);
    let host = crate::http_req::url_host(&fake).ok_or(UnsupportedProxy)?;
    let explicit = authority.rsplit('@').next().unwrap_or("");
    let has_port = if explicit.starts_with('[') {
        explicit.contains("]:")
    } else {
        explicit.contains(':')
    };
    let port = if has_port {
        crate::http_req::url_port(&fake)
    } else {
        1080
    }; // curl's default proxy port
    let auth = authority
        .rfind('@')
        .map(|i| format!("Basic {}", base64(pct_decode(&authority[..i]).as_bytes())));
    Ok(Proxy { host, port, auth })
}

fn ip_in_cidr(ip: IpAddr, net: &str) -> bool {
    let Some((addr, bits)) = net.split_once('/') else {
        return false;
    };
    let Ok(bits) = bits.parse::<u32>() else { return false };
    match (ip, addr.parse::<IpAddr>()) {
        (IpAddr::V4(a), Ok(IpAddr::V4(n))) if bits <= 32 => {
            let m = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            u32::from(a) & m == u32::from(n) & m
        }
        (IpAddr::V6(a), Ok(IpAddr::V6(n))) if bits <= 128 => {
            let m = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            u128::from(a) & m == u128::from(n) & m
        }
        _ => false,
    }
}

/// `NO_PROXY` semantics as curl reads them: `*` matches all, entries are host names (matching the name and its
/// sub-domains, a leading `.` or `*.` allowed), IP addresses, or CIDR ranges.
pub fn no_proxy_matches(list: &str, host: &str) -> bool {
    let ip = host.parse::<IpAddr>().ok();
    list.split([',', ' '])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .any(|e| {
            if e == "*" {
                return true;
            }
            let e = e.to_ascii_lowercase();
            if let Some(ip) = ip {
                if e.contains('/') {
                    return ip_in_cidr(ip, &e);
                }
                return e.trim_start_matches('[').trim_end_matches(']') == host;
            }
            let e = e.trim_start_matches("*.").trim_start_matches('.');
            let e = e.split(':').next().unwrap_or(e).trim_end_matches('.');
            let h = host.trim_end_matches('.');
            h == e || (h.ends_with(e) && h[..h.len() - e.len()].ends_with('.'))
        })
}

fn is_loopback(host: &str) -> bool {
    crate::http_req::is_loopback_host(host)
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        || host.ends_with(".localhost")
}

/// The proxy for `u`: `Ok(None)` for a direct connection, `Err` when the configured proxy is one curl must handle.
pub fn proxy_for(u: &Url) -> Result<Option<Proxy>, UnsupportedProxy> {
    if is_loopback(&u.host) {
        return Ok(None); // a proxy can never reach this machine's loopback services
    }
    let names: &[&str] = if u.https {
        &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
    } else {
        &["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"]
    };
    let Some(p) = env_nonempty(names) else { return Ok(None) };
    if let Some(np) = env_nonempty(&["no_proxy", "NO_PROXY"]) {
        if no_proxy_matches(&np, &u.host) {
            return Ok(None);
        }
    }
    parse_proxy(&p).map(Some)
}

// --- transport and pool ---------------------------------------------------------------------------------------

enum Io {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Io {
    fn tcp(&self) -> &TcpStream {
        match self {
            Io::Plain(s) => s,
            Io::Tls(t) => &t.sock,
        }
    }
}

/// One connection with its read buffer and the deadline of the request it is serving.
pub struct Conn {
    io: Io,
    buf: Vec<u8>,
    pos: usize,
    key: String,
    idle_since: Instant,
    deadline: Instant,
    timeout: Duration,
    /// longest wait for the next bytes (streams), within `deadline`
    idle: Option<Duration>,
    /// any byte of the current response has arrived
    got_bytes: bool,
}

/// The message of an idle stream, in curl's words (`--speed-limit 1 --speed-time n`).
fn too_slow(idle: Duration) -> io::Error {
    io::Error::new(
        ErrorKind::TimedOut,
        format!(
            "Operation too slow. Less than 1 bytes/sec transferred the last {} seconds",
            idle.as_secs_f64().ceil().max(1.0) as u64
        ),
    )
}

/// The message of a timeout, in curl's words.
fn timed_out(timeout: Duration) -> io::Error {
    io::Error::new(
        ErrorKind::TimedOut,
        format!("Operation timed out after {} milliseconds", timeout.as_millis()),
    )
}

impl Conn {
    fn remaining(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(timed_out(self.timeout))
        } else {
            Ok(left.max(Duration::from_millis(1)))
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }

    /// Read more bytes into the buffer; 0 at the end of the stream.
    fn fill(&mut self) -> io::Result<usize> {
        let left = self.remaining()?;
        // a stream also has an idle limit: a server that sends nothing for that long fails the read before the
        // whole-request deadline, so a stuck server cannot hold a client for all of `timeout`
        let idle = self.idle.filter(|i| *i < left);
        self.io.tcp().set_read_timeout(Some(idle.unwrap_or(left)))?;
        let mut tmp = [0u8; 16 * 1024];
        let r = match &mut self.io {
            Io::Plain(s) => s.read(&mut tmp),
            Io::Tls(t) => t.read(&mut tmp),
        };
        match r {
            Ok(n) => {
                if n > 0 {
                    self.got_bytes = true;
                }
                self.buf.extend_from_slice(&tmp[..n]);
                Ok(n)
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Err(match idle {
                Some(i) => too_slow(i),
                None => timed_out(self.timeout),
            }),
            // a TLS peer that closes without close_notify: the end of the stream
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let left = self.remaining()?;
        self.io.tcp().set_write_timeout(Some(left))?;
        let r = match &mut self.io {
            Io::Plain(s) => s.write_all(data).and_then(|_| s.flush()),
            Io::Tls(t) => t.write_all(data).and_then(|_| t.flush()),
        };
        r.map_err(|e| match e.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => timed_out(self.timeout),
            _ => e,
        })
    }

    /// Bytes up to and including the next `\n` (at most `limit`).
    fn line(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        loop {
            if let Some(i) = self.buffered().iter().position(|&b| b == b'\n') {
                let l = self.buffered()[..=i].to_vec();
                self.consume(i + 1);
                return Ok(l);
            }
            if self.buffered().len() > limit {
                return Err(io::Error::new(ErrorKind::InvalidData, "line too long in the response"));
            }
            if self.fill()? == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "connection closed in the middle of the response",
                ));
            }
        }
    }

    /// Still usable after sitting in the pool: nothing to read and not closed by the peer.
    fn alive(&self) -> bool {
        let tcp = self.io.tcp();
        if tcp.set_nonblocking(true).is_err() {
            return false;
        }
        let mut b = [0u8; 1];
        let r = tcp.peek(&mut b);
        let back = tcp.set_nonblocking(false).is_ok();
        back && matches!(r, Err(e) if e.kind() == ErrorKind::WouldBlock)
    }
}

fn pool() -> &'static Mutex<HashMap<String, Vec<Conn>>> {
    static P: OnceLock<Mutex<HashMap<String, Vec<Conn>>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pool_take(key: &str) -> Option<Conn> {
    let mut g = pool().lock().ok()?;
    let list = g.get_mut(key)?;
    while let Some(c) = list.pop() {
        if c.idle_since.elapsed() < IDLE_LIMIT && c.alive() {
            return Some(c);
        }
    }
    None
}

fn pool_put(mut c: Conn) {
    if !c.buffered().is_empty() {
        return; // bytes nobody asked for: the connection is out of step, close it
    }
    c.buf = Vec::new();
    c.pos = 0;
    c.idle_since = Instant::now();
    if let Ok(mut g) = pool().lock() {
        let list = g.entry(c.key.clone()).or_default();
        if list.len() >= MAX_IDLE_PER_KEY {
            list.remove(0);
        }
        list.push(c);
    }
}

/// Close every idle pooled connection (tests; also handy after a network change).
pub fn clear_pool() {
    if let Ok(mut g) = pool().lock() {
        g.clear();
    }
}

// --- connecting -----------------------------------------------------------------------------------------------

/// A failed attempt: the message, and whether `exec` may retry it (curl's exit codes 6/7/28/35/52/55/56).
#[derive(Debug)]
pub struct Fail {
    pub msg: String,
    pub retry: bool,
}

fn fail(msg: impl Into<String>, retry: bool) -> Fail {
    Fail {
        msg: format!("HTTP request failed: {}", msg.into()),
        retry,
    }
}

fn io_fail(e: &io::Error) -> Fail {
    match e.kind() {
        ErrorKind::TimedOut => fail(e.to_string(), true),
        ErrorKind::UnexpectedEof => fail(format!("Recv failure: {}", e), true),
        _ => match crate::http_native_tls::rustls_error(e) {
            Some((msg, retry)) => fail(msg, retry),
            None => fail(format!("Recv failure: {}", e), true),
        },
    }
}

fn pool_key(u: &Url, proxy: &Option<Proxy>, spec: &ReqSpec) -> String {
    let via = proxy
        .as_ref()
        .map(|p| format!("{}:{}:{}", p.host, p.port, p.auth.as_deref().unwrap_or("")))
        .unwrap_or_default();
    let tls = if u.https {
        crate::http_native_tls::profile(spec.insecure)
    } else {
        String::new()
    };
    format!("{}|{}|{}|{}|{}", u.https, u.host, u.port, via, tls)
}

fn tcp_connect(
    addrs: &[SocketAddr],
    name: &str,
    port: u16,
    deadline: Instant,
    timeout: Duration,
) -> Result<TcpStream, Fail> {
    let started = Instant::now();
    let mut last = String::from("no address");
    for a in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(fail(timed_out(timeout).to_string(), true));
        }
        match TcpStream::connect_timeout(a, left) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                OPENED.fetch_add(1, Ordering::SeqCst);
                return Ok(s);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(fail(
        format!(
            "Failed to connect to {} port {} after {} ms: {}",
            name,
            port,
            started.elapsed().as_millis(),
            last
        ),
        true,
    ))
}

fn resolve(host: &str, port: u16, what: &str) -> Result<Vec<SocketAddr>, Fail> {
    match (host, port).to_socket_addrs() {
        Ok(it) => {
            let v: Vec<SocketAddr> = it.collect();
            if v.is_empty() {
                Err(fail(format!("Could not resolve {}: {}", what, host), what == "host"))
            } else {
                Ok(v)
            }
        }
        Err(_) => Err(fail(format!("Could not resolve {}: {}", what, host), what == "host")),
    }
}

fn bracket(host: &str) -> String {
    if host.contains(':') {
        format!("[{}]", host)
    } else {
        host.to_string()
    }
}

/// A new connection to `u` (through `proxy` if set), TLS-wrapped for https.
fn open(
    u: &Url,
    dial: &Dial,
    proxy: &Option<Proxy>,
    spec: &ReqSpec,
    key: &str,
    deadline: Instant,
) -> Result<Conn, Fail> {
    let timeout = Duration::from_secs_f64(spec.timeout_s.max(0.1));
    let tcp = match proxy {
        Some(p) => {
            let addrs = resolve(&p.host, p.port, "proxy")?;
            tcp_connect(&addrs, &p.host, p.port, deadline, timeout)?
        }
        None => {
            let addrs: Vec<SocketAddr> = match dial {
                Dial::Literal(ip) => vec![SocketAddr::new(*ip, u.port)],
                Dial::Resolved(ips) => ips.iter().map(|ip| SocketAddr::new(*ip, u.port)).collect(),
                // the guard left the name to a proxy, but NO_PROXY sends it direct: resolve it now, and check it
                Dial::ByProxy => {
                    let addrs = resolve(&u.host, u.port, "host")?;
                    for a in &addrs {
                        crate::http_req::check_ip(a.ip(), &u.host, spec).map_err(|e| fail(e, false))?;
                    }
                    addrs
                }
            };
            tcp_connect(&addrs, &u.host, u.port, deadline, timeout)?
        }
    };
    let mut conn = Conn {
        io: Io::Plain(tcp),
        buf: Vec::new(),
        pos: 0,
        key: key.to_string(),
        idle_since: Instant::now(),
        deadline,
        timeout,
        idle: None,
        got_bytes: false,
    };
    if !u.https {
        return Ok(conn);
    }
    if let Some(p) = proxy {
        let authority = format!("{}:{}", bracket(&u.host), u.port);
        let mut req = format!(
            "CONNECT {a} HTTP/1.1\r\nHost: {a}\r\nUser-Agent: KillerLang/2.1\r\n",
            a = authority
        );
        if let Some(a) = &p.auth {
            req.push_str(&format!("Proxy-Authorization: {}\r\n", a));
        }
        req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
        conn.send(req.as_bytes()).map_err(|e| io_fail(&e))?;
        let head = read_head(&mut conn, true).map_err(|e| io_fail(&e))?;
        if !(200..300).contains(&head.status) {
            return Err(fail(format!("CONNECT tunnel failed, response {}", head.status), true));
        }
        if !conn.buffered().is_empty() {
            return Err(fail("the proxy sent data after its CONNECT reply", false));
        }
    }
    let Io::Plain(mut tcp) = conn.io else {
        return Err(fail("internal: TLS over TLS", false));
    };
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    let _ = tcp.set_read_timeout(Some(left));
    let _ = tcp.set_write_timeout(Some(left));
    let tls = crate::http_native_tls::handshake(&mut tcp, &u.host, spec.insecure).map_err(|e| match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => fail(timed_out(timeout).to_string(), true),
        _ => match crate::http_native_tls::rustls_error(&e) {
            Some((msg, retry)) => fail(msg, retry),
            None => fail(format!("SSL connect error: {}", e), true),
        },
    })?;
    conn.io = Io::Tls(Box::new(rustls::StreamOwned::new(tls, tcp)));
    Ok(conn)
}

// --- response -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Framing {
    None,
    Length,
    Chunked,
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ChunkState {
    Size,
    Data,
    DataEnd,
    Trailers,
}

/// A parsed response head (the final one: 1xx blocks are skipped).
#[derive(Debug)]
pub struct Head {
    pub status: u16,
    /// lower-case names, trimmed values (as `http_req::parse_response` gives them)
    pub headers: Vec<(String, String)>,
    /// status line and header lines, without the blank line
    pub raw_head: String,
    framing: Framing,
    length: u64,
    keep_alive: bool,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn read_head(conn: &mut Conn, no_body: bool) -> io::Result<Head> {
    loop {
        let mut raw: Vec<u8> = Vec::new();
        loop {
            let l = match conn.line(MAX_HEAD) {
                Ok(l) => l,
                Err(e) if e.kind() == ErrorKind::UnexpectedEof && raw.is_empty() && !conn.got_bytes => {
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, "Empty reply from server"))
                }
                Err(e) => return Err(e),
            };
            if l == b"\r\n" || l == b"\n" {
                if raw.is_empty() {
                    continue; // stray blank line before a status line
                }
                break;
            }
            raw.extend_from_slice(&l);
            if raw.len() > MAX_HEAD {
                return Err(io::Error::new(ErrorKind::InvalidData, "response head too large"));
            }
        }
        let text = String::from_utf8_lossy(&raw).into_owned();
        let mut lines = text.lines();
        let status_line = lines.next().unwrap_or("");
        let mut parts = status_line.split_whitespace();
        let version = parts.next().unwrap_or("");
        let status: u16 = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, format!("bad status line: {}", status_line)))?;
        if !version.starts_with("HTTP/") {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("bad status line: {}", status_line),
            ));
        }
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| {
                l.split_once(':')
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            })
            .collect();
        let raw_head = text.trim_end_matches(['\r', '\n']).to_string();
        let mut h = Head {
            status,
            headers,
            raw_head,
            framing: Framing::Eof,
            length: 0,
            keep_alive: false,
        };
        let conn_hdr = h.header("connection").unwrap_or("").to_ascii_lowercase();
        h.keep_alive = if version == "HTTP/1.0" {
            conn_hdr.contains("keep-alive")
        } else {
            !conn_hdr.contains("close")
        };
        if no_body || status == 204 || status == 304 || status == 101 {
            h.framing = Framing::None;
        } else if h
            .header("transfer-encoding")
            .is_some_and(|t| t.to_ascii_lowercase().contains("chunked"))
        {
            h.framing = Framing::Chunked;
        } else if let Some(cl) = h.header("content-length") {
            let n: u64 = cl
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .parse()
                .map_err(|_| io::Error::new(ErrorKind::InvalidData, format!("bad Content-Length: {}", cl)))?;
            h.framing = Framing::Length;
            h.length = n;
        } else {
            h.framing = Framing::Eof;
            h.keep_alive = false;
        }
        if status == 101 {
            h.keep_alive = false;
        }
        return Ok(h);
    }
}

/// The body of a response, read incrementally. Once it has been read to its end, a keep-alive connection goes back
/// to the pool; dropping it earlier closes the connection.
pub struct Body {
    conn: Option<Conn>,
    framing: Framing,
    left: u64,
    chunk: ChunkState,
    keep: bool,
    done: bool,
}

fn take(conn: &mut Conn, out: &mut [u8], max: u64) -> io::Result<usize> {
    if conn.buffered().is_empty() && conn.fill()? == 0 {
        return Ok(0);
    }
    let n = out
        .len()
        .min(conn.buffered().len())
        .min(max.min(usize::MAX as u64) as usize);
    out[..n].copy_from_slice(&conn.buffered()[..n]);
    conn.consume(n);
    Ok(n)
}

fn short(what: &str) -> io::Error {
    io::Error::new(
        ErrorKind::UnexpectedEof,
        format!("transfer closed with {} remaining to read", what),
    )
}

/// A broken chunk line is a short transfer; a timeout stays a timeout (its message names the limit).
fn short_unless_timeout(e: io::Error, what: &str) -> io::Error {
    if e.kind() == ErrorKind::TimedOut {
        e
    } else {
        short(what)
    }
}

impl Body {
    fn new(conn: Conn, h: &Head) -> Body {
        Body {
            conn: Some(conn),
            framing: h.framing,
            left: h.length,
            chunk: ChunkState::Size,
            keep: h.keep_alive,
            done: false,
        }
    }

    fn finish(&mut self) {
        self.done = true;
        if let Some(c) = self.conn.take() {
            if self.keep {
                pool_put(c);
            }
        }
    }

    /// The body as bytes, refusing more than `max` (when given).
    pub fn read_all(&mut self, max: Option<u64>) -> io::Result<Vec<u8>> {
        if let (Some(m), Framing::Length) = (max, self.framing) {
            if self.left > m {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("response larger than {} bytes", m),
                ));
            }
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = self.read(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n]);
            if max.is_some_and(|m| out.len() as u64 > m) {
                self.keep = false;
                self.conn = None;
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("response larger than {} bytes", max.unwrap_or(0)),
                ));
            }
        }
    }
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.done || out.is_empty() {
                return Ok(0);
            }
            let Some(conn) = self.conn.as_mut() else { return Ok(0) };
            let mut end = false;
            let mut got = 0;
            match self.framing {
                Framing::None => end = true,
                Framing::Length => {
                    if self.left == 0 {
                        end = true;
                    } else {
                        got = take(conn, out, self.left)?;
                        if got == 0 {
                            return Err(short(&format!("{} bytes", self.left)));
                        }
                        self.left -= got as u64;
                        end = self.left == 0;
                    }
                }
                Framing::Eof => {
                    got = take(conn, out, u64::MAX)?;
                    if got == 0 {
                        self.keep = false;
                        end = true;
                    }
                }
                Framing::Chunked => match self.chunk {
                    ChunkState::Size => {
                        let l = conn.line(4096).map_err(|e| short_unless_timeout(e, "a chunk"))?;
                        let s = String::from_utf8_lossy(&l);
                        let hex = s.split(';').next().unwrap_or("").trim();
                        let n = u64::from_str_radix(hex, 16)
                            .map_err(|_| io::Error::new(ErrorKind::InvalidData, format!("bad chunk size '{}'", hex)))?;
                        if n == 0 {
                            self.chunk = ChunkState::Trailers;
                        } else {
                            self.left = n;
                            self.chunk = ChunkState::Data;
                        }
                    }
                    ChunkState::Data => {
                        got = take(conn, out, self.left)?;
                        if got == 0 {
                            return Err(short("a chunk"));
                        }
                        self.left -= got as u64;
                        if self.left == 0 {
                            self.chunk = ChunkState::DataEnd;
                        }
                    }
                    ChunkState::DataEnd => {
                        let l = conn.line(64).map_err(|e| short_unless_timeout(e, "a chunk"))?;
                        if l != b"\r\n" && l != b"\n" {
                            return Err(io::Error::new(ErrorKind::InvalidData, "chunk not followed by CRLF"));
                        }
                        self.chunk = ChunkState::Size;
                    }
                    ChunkState::Trailers => {
                        let l = conn.line(8192).map_err(|e| short_unless_timeout(e, "the trailers"))?;
                        end = l == b"\r\n" || l == b"\n";
                    }
                },
            }
            if end {
                self.finish();
            }
            if got > 0 || end {
                return Ok(got);
            }
        }
    }
}

// --- requests -------------------------------------------------------------------------------------------------

fn has(h: &[(String, String)], name: &str) -> bool {
    h.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

/// The request bytes. `absolute` is the proxy for a plain-http request sent through it (absolute-form target).
pub fn request_bytes(spec: &ReqSpec, u: &Url, absolute: Option<&Proxy>) -> Vec<u8> {
    let method = if spec.head { "HEAD" } else { spec.method.as_str() };
    let target = match absolute {
        Some(_) => format!("http://{}{}", u.host_header, u.target),
        None => u.target.clone(),
    };
    let mut s = format!("{} {} HTTP/1.1\r\n", method, target);
    let h = &spec.headers;
    if !has(h, "host") {
        s.push_str(&format!("Host: {}\r\n", u.host_header));
    }
    for (k, v) in h {
        let lk = k.to_ascii_lowercase();
        // framing is this client's job: a caller's value could desynchronise a kept-alive connection
        if matches!(
            lk.as_str(),
            "content-length" | "transfer-encoding" | "connection" | "proxy-connection"
        ) {
            continue;
        }
        s.push_str(&format!("{}: {}\r\n", k, v));
    }
    if !has(h, "user-agent") {
        s.push_str("User-Agent: KillerLang/2.1\r\n");
    }
    if !has(h, "accept") {
        s.push_str("Accept: */*\r\n");
    }
    if !has(h, "accept-encoding") {
        s.push_str("Accept-Encoding: identity\r\n");
    }
    if let Some(ui) = u.userinfo.as_deref().filter(|x| !x.is_empty()) {
        if !has(h, "authorization") {
            s.push_str(&format!("Authorization: Basic {}\r\n", base64(ui.as_bytes())));
        }
    }
    if let Some(a) = absolute.and_then(|p| p.auth.as_ref()) {
        s.push_str(&format!("Proxy-Authorization: {}\r\n", a));
    }
    let body = if spec.head { None } else { spec.body.as_deref() };
    match body {
        Some(b) => {
            if !has(h, "content-type") {
                s.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
                // what curl's data-raw sends
            }
            s.push_str(&format!("Content-Length: {}\r\n", b.len()));
        }
        None if matches!(method, "POST" | "PUT" | "PATCH") => s.push_str("Content-Length: 0\r\n"),
        None => {}
    }
    s.push_str("\r\n");
    let mut out = s.into_bytes();
    if let Some(b) = body {
        out.extend_from_slice(b.as_bytes());
    }
    out
}

/// The same checks the curl path runs before it starts curl: scheme policy, headers, SSRF guard.
fn prepare(spec: &ReqSpec) -> Result<(Url, Dial, Option<Proxy>), String> {
    crate::http_req::validate_url(&spec.url, spec.allow_http)?;
    crate::http_req::check_headers(spec)?;
    let dial = crate::http_req::check_target_dial(spec)?;
    let u = Url::parse(&spec.url).ok_or_else(|| "Invalid URL".to_string())?;
    let proxy = proxy_for(&u).map_err(|_| "unsupported proxy setting".to_string())?;
    Ok((u, dial, proxy))
}

/// Send the request and read the response head, on a pooled connection when there is one. A pooled connection the
/// server has closed meanwhile fails before any response byte arrives: the request then goes once more on a new one.
fn exchange(spec: &ReqSpec, u: &Url, dial: &Dial, proxy: &Option<Proxy>) -> Result<(Head, Body), Fail> {
    let timeout = Duration::from_secs_f64(spec.timeout_s.max(0.1));
    let deadline = Instant::now() + timeout;
    let key = pool_key(u, proxy, spec);
    let absolute = if u.https { None } else { proxy.as_ref() };
    let req = request_bytes(spec, u, absolute);
    let mut fresh = false;
    loop {
        let pooled = if fresh { None } else { pool_take(&key) };
        let reused = pooled.is_some();
        let mut conn = match pooled {
            Some(c) => c,
            None => open(u, dial, proxy, spec, &key, deadline)?,
        };
        conn.deadline = deadline;
        conn.timeout = timeout;
        conn.idle = spec
            .idle_s
            .filter(|s| *s > 0.0)
            .map(|s| Duration::from_secs_f64(s.max(0.01)));
        conn.got_bytes = false;
        let r = match conn.send(&req) {
            Ok(()) => read_head(&mut conn, spec.head).map_err(|e| io_fail(&e)),
            Err(e) => Err(io_fail(&e)),
        };
        match r {
            Ok(head) => {
                let body = Body::new(conn, &head);
                return Ok((head, body));
            }
            Err(f) => {
                if reused && !conn.got_bytes && Instant::now() < deadline {
                    fresh = true;
                    continue;
                }
                return Err(f);
            }
        }
    }
}

/// One attempt of `http_req::exec`: `Err((message, worth retrying))` as the curl path reports it.
pub fn exec_once(spec: &ReqSpec) -> Result<Resp, (String, bool)> {
    let (u, dial, proxy) = prepare(spec).map_err(|e| (e, false))?;
    let (head, mut body) = exchange(spec, &u, &dial, &proxy).map_err(|f| (f.msg, f.retry))?;
    let bytes = body.read_all(None).map_err(|e| {
        let f = io_fail(&e);
        (f.msg, f.retry)
    })?;
    Ok(Resp {
        status: head.status,
        headers: head.headers,
        raw_head: head.raw_head,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// One hop of `http_req::fetch_bytes`: (status, headers, body) with at most `max_bytes` of body.
pub fn fetch_once(spec: &ReqSpec, max_bytes: u64) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let (u, dial, proxy) = prepare(spec)?;
    let (head, mut body) = exchange(spec, &u, &dial, &proxy).map_err(|f| f.msg)?;
    let redirect = matches!(head.status, 301 | 302 | 303 | 307 | 308);
    // a redirect's own body is never used: do not let it count against the limit
    let limit = if redirect {
        Some(max_bytes.max(1 << 20))
    } else {
        Some(max_bytes)
    };
    let bytes = body.read_all(limit).map_err(|e| {
        let m = e.to_string();
        if m.starts_with("response larger than") {
            m
        } else {
            io_fail(&e).msg
        }
    })?;
    Ok((head.status, head.headers, bytes))
}

/// One hop of `http_req::download`: the body is written to `out` as it arrives (at most `max_bytes`; a declared
/// larger Content-Length fails before any byte is read). A redirect's body is read and dropped.
pub fn download_once(
    spec: &ReqSpec,
    out: &mut dyn Write,
    max_bytes: u64,
) -> Result<(u16, Vec<(String, String)>, u64), String> {
    let larger = || format!("response larger than {} bytes", max_bytes);
    let (u, dial, proxy) = prepare(spec)?;
    let (head, mut body) = exchange(spec, &u, &dial, &proxy).map_err(|f| f.msg)?;
    if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
        body.read_all(Some(1 << 20)).map_err(|e| io_fail(&e).msg)?;
        return Ok((head.status, head.headers, 0));
    }
    if body.framing == Framing::Length && body.left > max_bytes {
        return Err(larger());
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0u64;
    loop {
        let k = body.read(&mut buf).map_err(|e| io_fail(&e).msg)?;
        if k == 0 {
            return Ok((head.status, head.headers, n));
        }
        n += k as u64;
        if n > max_bytes {
            return Err(larger()); // dropping `body` closes the connection
        }
        out.write_all(&buf[..k])
            .map_err(|e| format!("cannot write the download: {}", e))?;
    }
}

/// Start a streaming request (llm_stream): the response body, read as it arrives. The status is not checked, as
/// with curl without `-f`: an error body reaches the stream parser, which reports it. `spec.timeout_s` bounds the
/// whole stream (curl `--max-time`); `spec.idle_s` bounds each wait for more bytes (curl `--speed-time`).
pub fn open_stream(spec: &ReqSpec) -> Result<Body, String> {
    let (u, dial, proxy) = prepare(spec)?;
    exchange(spec, &u, &dial, &proxy).map(|(_, b)| b).map_err(|f| f.msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_split_into_host_port_target_and_host_header() {
        let u = Url::parse("https://User:p%40ss@API.Example.com/v1/x?q=1#frag").unwrap();
        assert_eq!((u.https, u.host.as_str(), u.port), (true, "api.example.com", 443));
        assert_eq!(u.target, "/v1/x?q=1");
        assert_eq!(u.host_header, "api.example.com");
        assert_eq!(u.userinfo.as_deref(), Some("User:p@ss"));
        let u = Url::parse("http://[::1]:8080").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.target.as_str()), ("::1", 8080, "/"));
        assert_eq!(u.host_header, "[::1]:8080");
        let u = Url::parse("http://h/?a=1").unwrap();
        assert_eq!(u.target, "/?a=1");
        assert_eq!(Url::parse("http://h/caf\u{e9}").unwrap().target, "/caf%C3%A9");
        assert!(Url::parse("ftp://h/").is_none());
    }

    #[test]
    fn proxy_settings_parse_like_curl() {
        let p = parse_proxy("http://u:p%3Aw@proxy.corp:8080/").unwrap();
        assert_eq!((p.host.as_str(), p.port), ("proxy.corp", 8080));
        assert_eq!(p.auth.as_deref(), Some("Basic dTpwOnc="));
        let p = parse_proxy("proxy.corp").unwrap();
        assert_eq!((p.port, p.auth.clone()), (1080, None));
        assert_eq!(parse_proxy("[fd00::1]:3128").unwrap().host, "fd00::1");
        assert!(parse_proxy("socks5h://p:1080").is_err());
        assert!(parse_proxy("https://p:443").is_err());
    }

    #[test]
    fn no_proxy_matches_names_suffixes_ips_and_ranges() {
        let l = "localhost, .corp.example,internal.net:8080,10.0.0.0/8,192.168.1.5,[fd00::1]";
        for h in [
            "localhost",
            "a.corp.example",
            "corp.example",
            "x.internal.net",
            "10.2.3.4",
            "192.168.1.5",
            "fd00::1",
        ] {
            assert!(no_proxy_matches(l, h), "{h}");
        }
        for h in [
            "api.openai.com",
            "notcorp.example",
            "11.0.0.1",
            "192.168.1.6",
            "fd00::2",
        ] {
            assert!(!no_proxy_matches(l, h), "{h}");
        }
        assert!(no_proxy_matches("*", "anything"));
    }

    #[test]
    fn loopback_targets_never_use_a_proxy() {
        for url in [
            "http://127.0.0.1:1/",
            "http://localhost/",
            "http://[::1]/",
            "http://127.5.5.5/",
        ] {
            assert_eq!(proxy_for(&Url::parse(url).unwrap()), Ok(None), "{url}");
        }
    }

    #[test]
    fn requests_carry_framing_and_defaults_and_drop_caller_framing_headers() {
        let mut s = ReqSpec::new("POST", "http://u:p@h:81/x");
        s.headers.push(("Content-Length".into(), "999".into()));
        s.headers.push(("Transfer-Encoding".into(), "chunked".into()));
        s.headers.push(("X-K".into(), "v".into()));
        s.body = Some("abc".into());
        let u = Url::parse(&s.url).unwrap();
        let t = String::from_utf8(request_bytes(&s, &u, None)).unwrap();
        assert!(t.starts_with("POST /x HTTP/1.1\r\nHost: h:81\r\n"), "{t}");
        assert!(
            t.contains("\r\nContent-Length: 3\r\n") && !t.contains("999") && !t.contains("chunked"),
            "{t}"
        );
        assert!(
            t.contains("X-K: v\r\n") && t.contains("Authorization: Basic dTpw\r\n"),
            "{t}"
        );
        assert!(t.contains("Content-Type: application/x-www-form-urlencoded\r\n"), "{t}");
        assert!(
            t.contains("Accept-Encoding: identity\r\n") && t.ends_with("\r\n\r\nabc"),
            "{t}"
        );
        // absolute form through a proxy, with its credentials
        let p = parse_proxy("http://a:b@px:3128").unwrap();
        let g = ReqSpec::new("GET", "http://h/y");
        let t = String::from_utf8(request_bytes(&g, &Url::parse(&g.url).unwrap(), Some(&p))).unwrap();
        assert!(
            t.starts_with("GET http://h/y HTTP/1.1\r\n") && t.contains("Proxy-Authorization: Basic YTpi"),
            "{t}"
        );
        assert!(!t.contains("Content-Length"), "{t}");
    }

    #[test]
    fn proxy_credentials_are_part_of_the_pool_identity() {
        let u = Url::parse("http://target.example/x").unwrap();
        let spec = ReqSpec::new("GET", &u.target);
        let first = Some(parse_proxy("http://alice:one@proxy.example:3128").unwrap());
        let second = Some(parse_proxy("http://bob:two@proxy.example:3128").unwrap());

        assert_ne!(pool_key(&u, &first, &spec), pool_key(&u, &second, &spec));
        assert_eq!(pool_key(&u, &first, &spec), pool_key(&u, &first, &spec));
    }

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"user:pw"), "dXNlcjpwdw==");
    }

    #[test]
    fn the_curl_switch_is_read_from_the_environment() {
        // only reads: setting the variable here would race other tests
        let v = std::env::var("KILLER_HTTP_CURL").unwrap_or_default();
        assert_eq!(curl_forced(), matches!(v.trim(), "1" | "true" | "yes"));
    }
}
