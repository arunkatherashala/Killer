//! A fake LLM provider server on 127.0.0.1 for the offline provider tests (tests/llm_live.rs,
//! tests/ai_integration_tests.rs). A `TcpListener` in a thread; every request is recorded (method,
//! path, lower-cased headers, body) and answered by a handler closure, so tests assert the exact
//! request a provider client sends and feed it any reply: JSON, SSE/NDJSON streams, chunked
//! bodies, raw bytes (truncated or malformed HTTP), or no reply at all (timeouts).
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Req {
    pub method: String,
    pub path: String,
    /// header names are lower-cased
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub parts: Vec<String>,
    /// pause before each part after the first (lets a streaming client see separate reads)
    pub delay_ms: u64,
    /// `Transfer-Encoding: chunked` (each part is a chunk), else `Content-Length` for one part, or
    /// close-delimited when there are several parts
    pub chunked: bool,
    /// write exactly these bytes (status line, headers and all) and close; `status` etc. unused
    pub raw: Option<Vec<u8>>,
    /// read the request, then send nothing for this long before closing (timeout tests)
    pub hang_ms: u64,
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Reply {
        Reply {
            status,
            content_type: "application/json",
            parts: vec![body.to_string()],
            delay_ms: 0,
            chunked: false,
            raw: None,
            hang_ms: 0,
        }
    }
    pub fn text(status: u16, content_type: &'static str, body: &str) -> Reply {
        Reply {
            content_type,
            ..Reply::json(status, body)
        }
    }
    pub fn sse(parts: Vec<String>) -> Reply {
        Reply {
            status: 200,
            content_type: "text/event-stream",
            parts,
            delay_ms: 20,
            chunked: false,
            raw: None,
            hang_ms: 0,
        }
    }
    pub fn raw(bytes: &[u8]) -> Reply {
        Reply {
            raw: Some(bytes.to_vec()),
            ..Reply::json(200, "")
        }
    }
    pub fn hang(ms: u64) -> Reply {
        Reply {
            hang_ms: ms,
            ..Reply::json(200, "")
        }
    }
}

pub struct Fake {
    pub base: String,
    pub port: u16,
    seen: Arc<Mutex<Vec<Req>>>,
}

impl Fake {
    pub fn start(handler: impl Fn(&Req) -> Reply + Send + Sync + 'static) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake server");
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Req>>> = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { continue };
                let seen = seen2.clone();
                let handler = handler.clone();
                std::thread::spawn(move || serve(conn, &*handler, &seen));
            }
        });
        Fake {
            base: format!("http://127.0.0.1:{}", port),
            port,
            seen,
        }
    }

    pub fn requests(&self) -> Vec<Req> {
        self.seen.lock().unwrap().clone()
    }

    pub fn only_request(&self) -> Req {
        let r = self.requests();
        assert_eq!(r.len(), 1, "expected exactly one request, saw {:?}", r);
        r.into_iter().next().unwrap()
    }
}

/// A 127.0.0.1 port nothing listens on.
///
/// Prefer a low port the OS never hands out for `bind(0)`, checked to refuse a connection right now.
/// "Bind port 0, then release it" is not enough when tests run in parallel: Windows gives the same
/// port to the next fake server, and the "refused" request then lands in another test's server and
/// breaks both tests (seen on CI, killer-native test (windows-latest), ab5784e).
pub fn closed_port() -> u16 {
    for port in [1u16, 9, 13, 17, 19, 47, 61, 71, 87, 97] {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => return port,
            _ => continue,
        }
    }
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn read_request(conn: &mut TcpStream) -> Option<Req> {
    conn.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        let n = conn.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let want: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body: Vec<u8> = buf[head_end + 4..].to_vec();
    while body.len() < want {
        let n = conn.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Some(Req {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

fn serve(mut conn: TcpStream, handler: &(dyn Fn(&Req) -> Reply + Send + Sync), seen: &Mutex<Vec<Req>>) {
    let Some(req) = read_request(&mut conn) else { return };
    seen.lock().unwrap().push(req.clone());
    let r = handler(&req);
    if r.hang_ms > 0 {
        std::thread::sleep(Duration::from_millis(r.hang_ms));
        return;
    }
    if let Some(bytes) = &r.raw {
        let _ = conn.write_all(bytes);
        let _ = conn.flush();
        return;
    }
    let reason = match r.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\n",
        r.status, reason, r.content_type
    );
    if r.chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    } else if r.parts.len() == 1 {
        head.push_str(&format!("Content-Length: {}\r\n", r.parts[0].len()));
    }
    head.push_str("\r\n");
    if conn.write_all(head.as_bytes()).is_err() {
        return;
    }
    for (i, p) in r.parts.iter().enumerate() {
        if i > 0 && r.delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(r.delay_ms));
        }
        let ok = if r.chunked {
            conn.write_all(format!("{:x}\r\n{}\r\n", p.len(), p).as_bytes())
        } else {
            conn.write_all(p.as_bytes())
        };
        if ok.is_err() || conn.flush().is_err() {
            return;
        }
    }
    if r.chunked {
        let _ = conn.write_all(b"0\r\n\r\n");
    }
    let _ = conn.flush();
}
