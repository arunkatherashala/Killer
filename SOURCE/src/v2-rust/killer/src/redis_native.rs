//! A Redis client (RESP2) on `std::net`, with no new crates.
//!
//! ```killer
//! h = redis_connect("redis://:secret@127.0.0.1:6379/2")   # AUTH and SELECT run on connect
//! redis_cmd(h, ["SET", "visits", 10])                       # "OK"
//! n = redis_cmd(h, ["INCR", "visits"])                      # 11 (a number)
//! v = redis_cmd(h, ["GET", "missing"])                      # null
//! rs = redis_pipeline(h, [["SET", "a", "1"], ["GET", "a"], ["NOSUCHCMD"]])   # ["OK", "1", {"error": "ERR ..."}]
//! redis_close(h)
//! ```
//!
//! * `redis_connect(url[, opts])`: `redis://[[user]:password@]host[:port][/db]` (port 6379). A password sends
//!   `AUTH password`, `user:password` sends the ACL form `AUTH user password` (a bare `secret@host` is the password),
//!   and a `/db` sends `SELECT db`; a failed AUTH or SELECT is an error and the socket is closed. The options dict
//!   has `timeout_ms` (30000: the deadline for one whole call, so a server trickling bytes cannot stretch it; 0
//!   waits forever), `connect_timeout_ms` (10000) and `ca_file` (a PEM file of extra trusted CAs for `rediss://`).
//!   `rediss://` is TLS through the in-process rustls client (certificate and host name are always verified) and
//!   needs a build with the default `tls-rustls` feature; without it `rediss://` is refused.
//! * `redis_cmd(h, [arg, ...])` sends one command as a RESP array of bulk strings (strings, and numbers formatted as
//!   Killer prints them; nothing else) and returns the reply: simple string -> string, integer -> number, bulk ->
//!   string (UTF-8, invalid bytes replaced; a nil bulk or nil array is `null`), array -> array (nested). An error
//!   reply (`-ERR ...`) is a Killer error carrying the server text and leaves the connection usable. An error
//!   nested inside an array (for example in the result of `EXEC`) becomes the dict `{"error": text}`.
//! * `redis_pipeline(h, [[cmd...], [cmd...]])` writes all commands in one go and returns one result per command, in
//!   order; an error reply becomes `{"error": text}` instead of aborting the pipeline.
//! * `redis_close(h)` sends `QUIT` and closes the socket (true, or false for an unknown handle).
//! * Only RESP2 is spoken (no `HELLO`): push-style commands (`SUBSCRIBE`, `MONITOR`) and RESP3 replies are not
//!   supported. A blocking command (`BLPOP`) is cut off at `timeout_ms` and breaks the connection (its reply would
//!   arrive out of step); give such a connection `timeout_ms: 0` or a longer deadline.
//! * Limits on what the server may send: one bulk string at most 64 MiB, one reply at most 128 MiB and 4M elements
//!   in total, nesting at most 32 levels, a status or error line at most 64 KiB. A malformed or oversized reply,
//!   the server hanging up and a timeout break the connection: later calls on it fail until `redis_close`.
//!   Handles are per thread and every call needs the network capability.

use crate::error::VmError;
use crate::value::{SharedArray, SharedDict, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const NAMES: &[&str] = &["redis_connect", "redis_cmd", "redis_pipeline", "redis_close"];

/// Largest bulk string accepted from the server.
pub const MAX_BULK: usize = 64 << 20;
/// Largest total payload (bulk bytes plus status lines) of one reply.
pub const MAX_REPLY: usize = 128 << 20;
/// Largest number of elements of one array, and of all elements of one reply together.
pub const MAX_ELEMENTS: usize = 4 << 20;
/// Deepest array nesting accepted.
pub const MAX_DEPTH: usize = 32;
/// Longest status, error, integer or length line.
const MAX_LINE: usize = 64 << 10;
/// Most arguments in one command (Redis' own `proto-max-multibulk-len` default).
const MAX_ARGS: usize = 1 << 20;
/// Most bytes of one request, and of one pipeline written in one go.
const MAX_REQUEST: usize = 64 << 20;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    if let Err(e) = crate::security::require_network() {
        return Some(Err(e));
    }
    Some(dispatch(name, args))
}

fn err<T>(who: &str, msg: impl std::fmt::Display) -> Result<T, VmError> {
    Err(VmError::runtime_error(format!("{who}: {msg}")))
}

// ---------------------------------------------------------------------------------------------------------------
// RESP2

#[derive(Debug, Clone, PartialEq)]
pub enum Resp {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Vec<u8>),
    Nil,
    Array(Vec<Resp>),
}

struct Budget {
    bytes: usize,
    elements: usize,
}

fn io_msg(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timed out waiting for the server".to_string(),
        ErrorKind::UnexpectedEof => "the server closed the connection in the middle of a reply".to_string(),
        _ => format!("connection error: {e}"),
    }
}

/// One CRLF-terminated line, without the terminator, at most `MAX_LINE` bytes.
fn read_line<R: BufRead>(r: &mut R) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    let n = Read::take(&mut *r, MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|e| io_msg(&e))?;
    if n == 0 {
        return Err("the server closed the connection".to_string());
    }
    if line.last() != Some(&b'\n') {
        return Err(if line.len() > MAX_LINE {
            "a reply line is longer than 64 KiB".to_string()
        } else {
            "the server closed the connection in the middle of a reply".to_string()
        });
    }
    line.pop();
    if line.pop() != Some(b'\r') {
        return Err("malformed reply: a line is not terminated by CRLF".to_string());
    }
    Ok(line)
}

fn parse_int(b: &[u8]) -> Result<i64, String> {
    std::str::from_utf8(b)
        .ok()
        .filter(|s| !s.starts_with('+'))
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or_else(|| "malformed reply: bad number".to_string())
}

fn spend(budget: &mut Budget, n: usize) -> Result<(), String> {
    budget.bytes = budget
        .bytes
        .checked_sub(n)
        .ok_or_else(|| "the reply is larger than 128 MiB".to_string())?;
    Ok(())
}

fn read_node<R: BufRead>(r: &mut R, depth: usize, budget: &mut Budget) -> Result<Resp, String> {
    if depth > MAX_DEPTH {
        return Err("the reply is nested deeper than 32 levels".to_string());
    }
    budget.elements = budget
        .elements
        .checked_sub(1)
        .ok_or_else(|| "the reply has more than 4194304 elements".to_string())?;
    let line = read_line(r)?;
    spend(budget, line.len())?;
    let Some((&kind, rest)) = line.split_first() else {
        return Err("malformed reply: an empty line".to_string());
    };
    match kind {
        b'+' => Ok(Resp::Simple(String::from_utf8_lossy(rest).into_owned())),
        b'-' => Ok(Resp::Error(String::from_utf8_lossy(rest).into_owned())),
        b':' => Ok(Resp::Int(parse_int(rest)?)),
        b'$' => {
            let n = parse_int(rest)?;
            if n == -1 {
                return Ok(Resp::Nil);
            }
            let n = usize::try_from(n).map_err(|_| "malformed reply: a negative length".to_string())?;
            if n > MAX_BULK {
                return Err(format!(
                    "the server announced a bulk string of {n} bytes (limit 64 MiB)"
                ));
            }
            spend(budget, n)?;
            let mut data = Vec::new();
            Read::take(&mut *r, n as u64)
                .read_to_end(&mut data)
                .map_err(|e| io_msg(&e))?;
            if data.len() != n {
                return Err("the server closed the connection in the middle of a reply".to_string());
            }
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf).map_err(|e| io_msg(&e))?;
            if &crlf != b"\r\n" {
                return Err("malformed reply: a bulk string is not terminated by CRLF".to_string());
            }
            Ok(Resp::Bulk(data))
        }
        b'*' => {
            let n = parse_int(rest)?;
            if n == -1 {
                return Ok(Resp::Nil);
            }
            let n = usize::try_from(n).map_err(|_| "malformed reply: a negative length".to_string())?;
            if n > MAX_ELEMENTS {
                return Err(format!("the server announced an array of {n} elements (limit 4194304)"));
            }
            // the announced size is not trusted for the allocation
            let mut items = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                items.push(read_node(r, depth + 1, budget)?);
            }
            Ok(Resp::Array(items))
        }
        other => Err(format!(
            "malformed reply: unexpected type byte 0x{other:02x} (only RESP2 is supported)"
        )),
    }
}

/// Read one whole reply (with its nested elements).
pub fn read_reply<R: BufRead>(r: &mut R) -> Result<Resp, String> {
    let mut budget = Budget {
        bytes: MAX_REPLY,
        elements: MAX_ELEMENTS,
    };
    read_node(r, 0, &mut budget)
}

/// A command as a RESP array of bulk strings.
pub fn encode_command(parts: &[String], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("*{}\r\n", parts.len()).as_bytes());
    for p in parts {
        out.extend_from_slice(format!("${}\r\n", p.len()).as_bytes());
        out.extend_from_slice(p.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

fn to_value(r: Resp) -> Value {
    match r {
        Resp::Simple(s) => Value::Str(s.into()),
        Resp::Error(e) => Value::Dict(SharedDict::from_pairs(vec![("error", Value::Str(e.into()))])),
        Resp::Int(i) => crate::bigint_ops::from_i64(i),
        Resp::Bulk(b) => Value::Str(String::from_utf8_lossy(&b).into_owned().into()),
        Resp::Nil => Value::Null,
        Resp::Array(items) => Value::Array(SharedArray::new(items.into_iter().map(to_value).collect())),
    }
}

/// The arguments of one command: a non-empty list of strings and numbers.
fn command_parts(who: &str, v: &Value) -> Result<Vec<String>, VmError> {
    let Value::Array(a) = v else {
        return err(
            who,
            format!(
                "a command must be a list such as [\"GET\", \"key\"], got {}",
                v.type_name()
            ),
        );
    };
    let items = a.to_vec();
    if items.is_empty() {
        return err(who, "a command needs at least its name");
    }
    if items.len() > MAX_ARGS {
        return err(who, "a command may have at most 1048576 arguments");
    }
    let mut parts = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        match it {
            Value::Str(s) => parts.push(s.as_str().to_string()),
            Value::Number(_) | Value::Integer(_) | Value::BigInt(_) => parts.push(format!("{it}")),
            other => {
                return err(
                    who,
                    format!(
                        "argument {} of the command must be a string or a number, got {}",
                        i + 1,
                        other.type_name()
                    ),
                )
            }
        }
    }
    Ok(parts)
}

// ---------------------------------------------------------------------------------------------------------------
// connections

/// The read side. `limit` bounds the next blocking read.
trait Source: Read {
    fn limit(&mut self, d: Option<Duration>) -> std::io::Result<()>;
}

impl Source for TcpStream {
    fn limit(&mut self, d: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(d)
    }
}

#[cfg(feature = "tls-rustls")]
impl Source for crate::net_rustls::ReadHalf {
    fn limit(&mut self, d: Option<Duration>) -> std::io::Result<()> {
        self.set_timeout(d);
        Ok(())
    }
}

/// The write side; `errors` says why a TLS handshake failed (empty for plain sockets).
trait Sink: Write {
    fn errors(&self) -> String {
        String::new()
    }
}

impl Sink for TcpStream {}

#[cfg(feature = "tls-rustls")]
impl Sink for crate::net_rustls::WriteHalf {
    fn errors(&self) -> String {
        crate::net_rustls::WriteHalf::errors(self)
    }
}

struct Conn {
    rd: BufReader<Box<dyn Source>>,
    wr: Box<dyn Sink>,
    sock: TcpStream,
    timeout_ms: u64,
    broken: Option<String>,
}

/// A reader that gives every blocking read only what is left of the call's deadline.
struct Deadlined<'a> {
    rd: &'a mut BufReader<Box<dyn Source>>,
    deadline: Option<Instant>,
}

impl Deadlined<'_> {
    fn arm(&mut self) -> std::io::Result<()> {
        if !self.rd.buffer().is_empty() {
            return Ok(());
        }
        let left = match self.deadline {
            None => None,
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    return Err(std::io::Error::new(ErrorKind::TimedOut, "deadline passed"));
                }
                Some((d - now).max(Duration::from_millis(1)))
            }
        };
        self.rd.get_mut().limit(left)
    }
}

impl Read for Deadlined<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.rd.read(buf)
    }
}

impl BufRead for Deadlined<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.arm()?;
        self.rd.fill_buf()
    }
    fn consume(&mut self, n: usize) {
        self.rd.consume(n);
    }
}

thread_local! {
    static CONNS: RefCell<HashMap<u64, Conn>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<u64> = const { RefCell::new(1) };
}

/// Write `request` and read `count` replies. Any failure here is fatal to the connection.
fn roundtrip(conn: &mut Conn, request: &[u8], count: usize) -> Result<Vec<Resp>, String> {
    let deadline = if conn.timeout_ms == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(conn.timeout_ms))
    };
    let sent = conn.wr.write_all(request).and_then(|_| conn.wr.flush());
    let result = match sent {
        Err(e) => Err(io_msg(&e)),
        Ok(()) => {
            let mut rd = Deadlined {
                rd: &mut conn.rd,
                deadline,
            };
            let mut out = Vec::with_capacity(count.min(1024));
            let mut res = Ok(());
            for _ in 0..count {
                match read_reply(&mut rd) {
                    Ok(r) => out.push(r),
                    Err(e) => {
                        res = Err(e);
                        break;
                    }
                }
            }
            res.map(|_| out)
        }
    };
    result.map_err(|e| {
        let why = conn.wr.errors();
        if why.is_empty() {
            e
        } else {
            format!("{e} ({why})")
        }
    })
}

/// Run `f` on connection `id`; a failure that leaves the stream out of step breaks the connection for good.
fn with_conn<T>(id: u64, who: &str, f: impl FnOnce(&mut Conn) -> Result<T, String>) -> Result<T, VmError> {
    let conn = CONNS.with(|c| c.borrow_mut().remove(&id));
    let Some(mut conn) = conn else {
        return err(who, format!("{id} is not an open Redis connection"));
    };
    let outcome = match &conn.broken {
        Some(why) => Err(format!(
            "the connection is broken ({why}); redis_close it and connect again"
        )),
        None => f(&mut conn),
    };
    if let Err(why) = &outcome {
        if conn.broken.is_none() {
            let _ = conn.sock.shutdown(Shutdown::Both);
            conn.broken = Some(why.clone());
        }
    }
    CONNS.with(|c| c.borrow_mut().insert(id, conn));
    outcome.map_err(|e| VmError::runtime_error(format!("{who}: {e}")))
}

fn handle(args: &[Value], who: &str) -> Result<u64, VmError> {
    match args.first() {
        Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 && *n < 9.0e15 => Ok(*n as u64),
        Some(Value::Integer(n)) if *n >= 1 => Ok(*n as u64),
        _ => err(who, "the first argument must be a connection from redis_connect()"),
    }
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "redis_connect" => connect_builtin(args),
        "redis_cmd" => {
            let id = handle(args, name)?;
            let Some(cmd) = args.get(1) else {
                return err(name, "redis_cmd(conn, [command, args...]) is missing the command");
            };
            let mut request = Vec::new();
            let parts = command_parts(name, cmd)?;
            encode_command(&parts, &mut request);
            if request.len() > MAX_REQUEST {
                return err(name, "the command is larger than 64 MiB");
            }
            let mut replies = with_conn(id, name, |c| roundtrip(c, &request, 1))?;
            match replies.pop() {
                Some(Resp::Error(msg)) => err(name, format!("server error: {msg}")),
                Some(r) => Ok(to_value(r)),
                None => err(name, "no reply"),
            }
        }
        "redis_pipeline" => {
            let id = handle(args, name)?;
            let Some(Value::Array(cmds)) = args.get(1) else {
                return err(
                    name,
                    "redis_pipeline(conn, [[command...], ...]) needs a list of commands",
                );
            };
            let cmds = cmds.to_vec();
            let mut request = Vec::new();
            for c in &cmds {
                encode_command(&command_parts(name, c)?, &mut request);
                if request.len() > MAX_REQUEST {
                    return err(name, "the pipeline is larger than 64 MiB");
                }
            }
            if cmds.is_empty() {
                return Ok(Value::Array(SharedArray::new(Vec::new())));
            }
            let replies = with_conn(id, name, |c| roundtrip(c, &request, cmds.len()))?;
            Ok(Value::Array(SharedArray::new(
                replies.into_iter().map(to_value).collect(),
            )))
        }
        "redis_close" => {
            let id = handle(args, name)?;
            let conn = CONNS.with(|c| c.borrow_mut().remove(&id));
            match conn {
                Some(mut c) => {
                    if c.broken.is_none() {
                        let mut quit = Vec::new();
                        encode_command(&["QUIT".to_string()], &mut quit);
                        let _ = c.wr.write_all(&quit).and_then(|_| c.wr.flush());
                    }
                    let _ = c.sock.shutdown(Shutdown::Both);
                    Ok(Value::Bool(true))
                }
                None => Ok(Value::Bool(false)),
            }
        }
        _ => err(name, "unknown Redis builtin"),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// connecting

#[derive(Debug, Clone, PartialEq)]
struct Target {
    tls: bool,
    host: String,
    port: u16,
    user: Option<String>,
    password: Option<String>,
    db: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
struct Options {
    timeout_ms: u64,
    connect_timeout_ms: u64,
    ca_file: Option<String>,
}

/// Percent-decode one URL part. Errors name the part but never echo its text: it may be the password.
fn percent_decode(s: &str, what: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            match (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c))) {
                (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
                _ => return Err(format!("bad percent escape in the {what} of the URL")),
            }
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("the percent-decoded {what} of the URL is not UTF-8"))
}

fn parse_url(url: &str) -> Result<Target, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("redis://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("rediss://") {
        (true, r)
    } else {
        return Err("the URL must start with redis:// or rediss://".to_string());
    };
    if rest.contains('?') {
        return Err("URL query parameters are not supported; pass options as the second argument".to_string());
    }
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, p),
        None => (rest, ""),
    };
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let (mut user, mut password) = (None, None);
    if let Some(u) = userinfo {
        match u.split_once(':') {
            Some((name, pass)) => {
                if !name.is_empty() {
                    user = Some(percent_decode(name, "user name")?);
                }
                password = Some(percent_decode(pass, "password")?);
            }
            None => password = Some(percent_decode(u, "password")?),
        }
    }
    let (host, port) = if let Some(after) = hostport.strip_prefix('[') {
        match after.split_once(']') {
            Some((h, p)) => (h.to_string(), p.strip_prefix(':')),
            None => return Err("unclosed '[' in the host".to_string()),
        }
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (hostport.to_string(), None),
        }
    };
    if host.contains(':') && !hostport.starts_with('[') {
        // not echoed: without an '@' this may be `user:password`
        return Err(
            "bad host in the URL (put an IPv6 address in [brackets]; percent-encode ':' and '@' in the password)"
                .to_string(),
        );
    }
    let host = if host.is_empty() {
        "127.0.0.1".to_string()
    } else {
        percent_decode(&host, "host")?
    };
    let port = match port {
        None | Some("") => 6379,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 => n,
            _ => return Err("bad port in the URL (expected 1 to 65535)".to_string()),
        },
    };
    let db = if path.is_empty() {
        None
    } else {
        Some(
            path.parse::<u32>()
                .map_err(|_| "bad database in the URL (expected a number such as /2)".to_string())?,
        )
    };
    Ok(Target {
        tls,
        host,
        port,
        user,
        password,
        db,
    })
}

fn parse_options(who: &str, v: Option<&Value>) -> Result<Options, VmError> {
    let mut o = Options {
        timeout_ms: 30_000,
        connect_timeout_ms: 10_000,
        ca_file: None,
    };
    let Some(v) = v else { return Ok(o) };
    let Value::Dict(d) = v else {
        if matches!(v, Value::Null) {
            return Ok(o);
        }
        return err(who, format!("the options must be a dict, got {}", v.type_name()));
    };
    for (k, val) in d.iter() {
        let ms = |val: &Value| match val {
            Value::Number(n) if *n >= 0.0 && n.fract() == 0.0 && *n <= 3_600_000.0 => Ok(*n as u64),
            Value::Integer(n) if (0..=3_600_000).contains(n) => Ok(*n as u64),
            _ => err(
                who,
                format!("option {k} must be a whole number of milliseconds (0 to 3600000)"),
            ),
        };
        match k.as_ref() {
            "timeout_ms" => o.timeout_ms = ms(&val)?,
            "connect_timeout_ms" => o.connect_timeout_ms = ms(&val)?,
            "ca_file" => match &val {
                Value::Str(s) => o.ca_file = Some(s.as_str().to_string()),
                _ => return err(who, "option ca_file must be a file name"),
            },
            other => return err(who, format!("unknown option '{other}'")),
        }
    }
    Ok(o)
}

fn connect_builtin(args: &[Value]) -> Result<Value, VmError> {
    let who = "redis_connect";
    let Some(Value::Str(url)) = args.first() else {
        return err(
            who,
            "the first argument must be a URL such as \"redis://127.0.0.1:6379/0\"",
        );
    };
    let target = parse_url(url.as_str()).map_err(|e| VmError::runtime_error(format!("{who}: {e}")))?;
    let opts = parse_options(who, args.get(1))?;
    let mut conn = open(who, &target, &opts)?;
    if let Err(e) = handshake(&mut conn, &target) {
        let _ = conn.sock.shutdown(Shutdown::Both);
        return err(who, e);
    }
    let id = NEXT.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    });
    CONNS.with(|c| c.borrow_mut().insert(id, conn));
    Ok(Value::Number(id as f64))
}

/// AUTH and SELECT. Replies other than `+OK` are errors; the password is never part of a message.
fn handshake(conn: &mut Conn, t: &Target) -> Result<(), String> {
    if let Some(pw) = &t.password {
        let mut parts = vec!["AUTH".to_string()];
        if let Some(u) = &t.user {
            parts.push(u.clone());
        }
        parts.push(pw.clone());
        expect_ok(conn, &parts, "AUTH")?;
    } else if t.user.is_some() {
        return Err("a user name needs a password (redis://user:password@host)".to_string());
    }
    if let Some(db) = t.db {
        expect_ok(conn, &["SELECT".to_string(), db.to_string()], "SELECT")?;
    }
    Ok(())
}

fn expect_ok(conn: &mut Conn, parts: &[String], what: &str) -> Result<(), String> {
    let mut request = Vec::new();
    encode_command(parts, &mut request);
    match roundtrip(conn, &request, 1)?.pop() {
        Some(Resp::Simple(s)) if s == "OK" => Ok(()),
        Some(Resp::Error(e)) => Err(format!("{what} failed: {e}")),
        _ => Err(format!("{what} failed: unexpected reply")),
    }
}

fn open(who: &str, t: &Target, o: &Options) -> Result<Conn, VmError> {
    let addrs: Vec<_> = (t.host.as_str(), t.port)
        .to_socket_addrs()
        .map_err(|e| VmError::runtime_error(format!("{who}: cannot resolve '{}': {e}", t.host)))?
        .collect();
    if addrs.is_empty() {
        return err(who, format!("cannot resolve '{}'", t.host));
    }
    let mut last = String::new();
    let mut found = None;
    for a in &addrs {
        let r = if o.connect_timeout_ms == 0 {
            TcpStream::connect(a)
        } else {
            TcpStream::connect_timeout(a, Duration::from_millis(o.connect_timeout_ms))
        };
        match r {
            Ok(s) => {
                found = Some(s);
                break;
            }
            Err(e) => last = format!("cannot connect to {a}: {e}"),
        }
    }
    let Some(sock) = found else { return err(who, last) };
    let _ = sock.set_nodelay(true);
    let t_out = if o.timeout_ms == 0 {
        None
    } else {
        Some(Duration::from_millis(o.timeout_ms))
    };
    let io = |e: std::io::Error| VmError::runtime_error(format!("{who}: {e}"));
    sock.set_read_timeout(t_out).map_err(io)?;
    sock.set_write_timeout(t_out).map_err(io)?;
    let keep = sock.try_clone().map_err(io)?;
    let (rd, wr) = if t.tls {
        tls_halves(who, sock, &t.host, o)?
    } else {
        let w = sock.try_clone().map_err(io)?;
        (Box::new(sock) as Box<dyn Source>, Box::new(w) as Box<dyn Sink>)
    };
    Ok(Conn {
        rd: BufReader::new(rd),
        wr,
        sock: keep,
        timeout_ms: o.timeout_ms,
        broken: None,
    })
}

#[cfg(feature = "tls-rustls")]
fn tls_halves(
    who: &str,
    sock: TcpStream,
    host: &str,
    o: &Options,
) -> Result<(Box<dyn Source>, Box<dyn Sink>), VmError> {
    if o.ca_file.is_some() {
        crate::security::require_file_read()?;
    }
    let (r, w) = crate::net_rustls::client(sock, host, o.ca_file.as_deref(), who)?;
    Ok((Box::new(r), Box::new(w)))
}

#[cfg(not(feature = "tls-rustls"))]
fn tls_halves(
    who: &str,
    _sock: TcpStream,
    _host: &str,
    _o: &Options,
) -> Result<(Box<dyn Source>, Box<dyn Sink>), VmError> {
    err(
        who,
        "rediss:// needs a Killer built with the tls-rustls feature (the default); use redis:// or a TLS proxy",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parse(bytes: &[u8]) -> Result<Resp, String> {
        read_reply(&mut BufReader::new(Cursor::new(bytes.to_vec())))
    }

    fn s(x: &str) -> Value {
        Value::Str(x.to_string().into())
    }

    #[test]
    fn redis_encodes_commands_as_bulk_string_arrays() {
        let mut out = Vec::new();
        encode_command(&["SET".into(), "k".into(), "héllo".into()], &mut out);
        assert_eq!(out, "*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$6\r\nhéllo\r\n".as_bytes());
        out.clear();
        encode_command(&["PING".into()], &mut out);
        assert_eq!(out, b"*1\r\n$4\r\nPING\r\n");
        out.clear();
        encode_command(&["SET".into(), String::new()], &mut out);
        assert_eq!(out, b"*2\r\n$3\r\nSET\r\n$0\r\n\r\n");
    }

    #[test]
    fn redis_command_arguments_are_strings_and_numbers_only() {
        let cmd = |v: Vec<Value>| command_parts("redis_cmd", &Value::Array(SharedArray::new(v)));
        assert_eq!(
            cmd(vec![
                s("SET"),
                s("n"),
                Value::Number(10.0),
                Value::Number(2.5),
                Value::Integer(7)
            ])
            .unwrap_or_default(),
            vec!["SET", "n", "10", "2.5", "7"]
        );
        assert!(format!("{:?}", cmd(vec![s("SET"), Value::Null])).contains("argument 2"));
        assert!(format!("{:?}", cmd(vec![s("SET"), Value::Bool(true)])).contains("got"));
        assert!(format!("{:?}", cmd(vec![])).contains("at least its name"));
        assert!(format!("{:?}", command_parts("redis_cmd", &s("GET"))).contains("must be a list"));
    }

    #[test]
    fn redis_parses_every_reply_type() {
        assert_eq!(parse(b"+OK\r\n"), Ok(Resp::Simple("OK".into())));
        assert_eq!(parse(b"-ERR bad\r\n"), Ok(Resp::Error("ERR bad".into())));
        assert_eq!(parse(b":-42\r\n"), Ok(Resp::Int(-42)));
        assert_eq!(parse(b":9223372036854775807\r\n"), Ok(Resp::Int(i64::MAX)));
        assert_eq!(parse(b"$5\r\nhello\r\n"), Ok(Resp::Bulk(b"hello".to_vec())));
        assert_eq!(parse(b"$0\r\n\r\n"), Ok(Resp::Bulk(Vec::new())));
        assert_eq!(parse(b"$6\r\na\r\nb\r\n\r\n"), Ok(Resp::Bulk(b"a\r\nb\r\n".to_vec())));
        assert_eq!(parse(b"$-1\r\n"), Ok(Resp::Nil));
        assert_eq!(parse(b"*-1\r\n"), Ok(Resp::Nil));
        assert_eq!(parse(b"*0\r\n"), Ok(Resp::Array(vec![])));
        assert_eq!(
            parse(b"*3\r\n:1\r\n*2\r\n$1\r\na\r\n$-1\r\n-ERR x\r\n"),
            Ok(Resp::Array(vec![
                Resp::Int(1),
                Resp::Array(vec![Resp::Bulk(b"a".to_vec()), Resp::Nil]),
                Resp::Error("ERR x".into()),
            ]))
        );
    }

    #[test]
    fn redis_reads_replies_back_to_back_from_one_stream() {
        let mut r = BufReader::new(Cursor::new(b"+OK\r\n:1\r\n$2\r\nhi\r\n".to_vec()));
        assert_eq!(read_reply(&mut r), Ok(Resp::Simple("OK".into())));
        assert_eq!(read_reply(&mut r), Ok(Resp::Int(1)));
        assert_eq!(read_reply(&mut r), Ok(Resp::Bulk(b"hi".to_vec())));
        assert!(read_reply(&mut r).is_err());
    }

    #[test]
    fn redis_rejects_truncated_and_malformed_replies() {
        for bad in [
            &b""[..],
            b"+OK",
            b"+OK\n",
            b"$5\r\nhel",
            b"$5\r\nhello",
            b"$5\r\nhelloXX",
            b"*2\r\n:1\r\n",
            b":12a\r\n",
            b":+5\r\n",
            b":\r\n",
            b"$-2\r\n",
            b"*-2\r\n",
            b"!oops\r\n",
            b"%1\r\n",
            b"\r\n",
        ] {
            assert!(
                parse(bad).is_err(),
                "{:?} should be an error",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn redis_caps_every_length_from_the_wire() {
        let huge = format!("${}\r\nx", MAX_BULK + 1);
        assert!(parse(huge.as_bytes()).unwrap_err().contains("64 MiB"));
        assert!(parse(b"$9223372036854775807\r\n").unwrap_err().contains("64 MiB"));
        assert!(parse(b"$99999999999999999999\r\n").is_err());
        let many = format!("*{}\r\n", MAX_ELEMENTS + 1);
        assert!(parse(many.as_bytes()).unwrap_err().contains("elements"));
        // an array claiming a lot but sending nothing does not allocate it
        assert!(parse(b"*4000000\r\n:1\r\n").is_err());
        let line = vec![b'+'; MAX_LINE + 10];
        assert!(parse(&line).unwrap_err().contains("64 KiB"));
    }

    #[test]
    fn redis_caps_nesting_depth() {
        let mut ok = Vec::new();
        for _ in 0..MAX_DEPTH {
            ok.extend_from_slice(b"*1\r\n");
        }
        ok.extend_from_slice(b":1\r\n");
        assert!(parse(&ok).is_ok());
        let mut deep = Vec::new();
        for _ in 0..MAX_DEPTH + 1 {
            deep.extend_from_slice(b"*1\r\n");
        }
        deep.extend_from_slice(b":1\r\n");
        assert!(parse(&deep).unwrap_err().contains("deeper"));
    }

    #[test]
    fn redis_caps_the_total_reply_size() {
        let mut b = Budget {
            bytes: 10,
            elements: 100,
        };
        let mut r = BufReader::new(Cursor::new(b"*2\r\n$6\r\nabcdef\r\n$6\r\nabcdef\r\n".to_vec()));
        assert!(read_node(&mut r, 0, &mut b).unwrap_err().contains("128 MiB"));
        let mut b = Budget {
            bytes: 1000,
            elements: 2,
        };
        let mut r = BufReader::new(Cursor::new(b"*2\r\n:1\r\n:2\r\n".to_vec()));
        assert!(read_node(&mut r, 0, &mut b).unwrap_err().contains("elements"));
    }

    #[test]
    fn redis_converts_replies_to_values() {
        assert_eq!(to_value(Resp::Nil), Value::Null);
        assert_eq!(format!("{}", to_value(Resp::Int(5))), "5");
        assert_eq!(
            format!("{}", to_value(Resp::Bulk(vec![0x68, 0xff, 0x69]))),
            "h\u{fffd}i"
        );
        let nested = to_value(Resp::Array(vec![
            Resp::Error("ERR x".into()),
            Resp::Simple("OK".into()),
        ]));
        assert_eq!(format!("{nested}"), "[{error: ERR x}, OK]");
    }

    #[test]
    fn redis_url_parsing() {
        let t = parse_url("redis://127.0.0.1").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.port, t.db, t.tls), (6379, None, false));
        assert_eq!((t.user, t.password), (None, None));
        let t = parse_url("rediss://:p%40ss@cache.example:6380/3").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (t.tls, t.host.as_str(), t.port, t.db, t.user, t.password.as_deref()),
            (true, "cache.example", 6380, Some(3), None, Some("p@ss"))
        );
        let t = parse_url("redis://alice:s3@[::1]:7000/0").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (t.host.as_str(), t.port, t.user.as_deref(), t.password.as_deref(), t.db),
            ("::1", 7000, Some("alice"), Some("s3"), Some(0))
        );
        let t = parse_url("redis://secret@h").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.user, t.password.as_deref()), (None, Some("secret")));
        assert_eq!(parse_url("redis://").map(|t| t.host), Ok("127.0.0.1".to_string()));
    }

    #[test]
    fn redis_url_errors_never_echo_credentials() {
        for url in [
            "http://h",
            "redis://h:0",
            "redis://h:99999",
            "redis://h/abc",
            "redis://h/-1",
            "redis://h?x=1",
            "redis://user:hunter2@[::1",
            "redis://user:hunter2/0",
            "redis://:%zz@h",
        ] {
            let e = parse_url(url).unwrap_err();
            assert!(!e.contains("hunter2") && !e.contains("%zz"), "{url}: {e}");
        }
    }

    #[test]
    fn redis_options_are_validated() {
        let d = |pairs: Vec<(&str, Value)>| Value::Dict(SharedDict::from_pairs(pairs));
        let o = parse_options("redis_connect", Some(&d(vec![("timeout_ms", Value::Number(0.0))])))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((o.timeout_ms, o.connect_timeout_ms), (0, 10_000));
        assert!(parse_options("redis_connect", Some(&d(vec![("timeout_ms", Value::Number(-1.0))]))).is_err());
        assert!(parse_options("redis_connect", Some(&d(vec![("nope", Value::Number(1.0))]))).is_err());
        assert!(parse_options("redis_connect", Some(&s("x"))).is_err());
    }
}
