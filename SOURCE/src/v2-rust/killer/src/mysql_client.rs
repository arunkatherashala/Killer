//! A MySQL / MariaDB client (Client/Server Protocol, text and binary) on `std::net`, with no new crates.
//!
//! ```killer
//! c = mysql_connect("mysql://alice:secret@127.0.0.1:3306/shop")
//! r = mysql_query(c, "SELECT id, name FROM items WHERE id = ?", [7])   # server-side prepared statement
//! println(r[0]["name"])
//! n = mysql_exec(c, "UPDATE items SET n = n + 1")                      # {"affected": rows, "last_insert_id": id}
//! mysql_exec(c, "START TRANSACTION") ... mysql_exec(c, "COMMIT")       # transactions are plain statements
//! mysql_ping(c)
//! mysql_close(c)
//! ```
//!
//! * `mysql_connect(url_or_dict[, opts])`: `mysql://user:password@host[:3306]/database` (`mariadb://` too; user,
//!   password and database are percent-decoded). The dict form has `host` (default `localhost`), `port` (3306),
//!   `user` (required), `password`, `database`. Options, in the dict, in `opts` or as URL parameters: `tls` (true:
//!   upgrade the connection to TLS after the handshake, certificates verified like `tcp_connect_tls`), `tls_ca`
//!   (a PEM file with the CA, or the server certificate itself, to trust besides the bundled roots),
//!   `tls_server_name` (the name the certificate must be valid for when it is not the host name), `connect_timeout_ms`
//!   (10000; the URL form is `connect_timeout` in seconds), `timeout_ms` (30000: a deadline for each whole call, the
//!   login or one statement with all its rows; 0 waits forever), `server_public_key`, `get_server_public_key` (below).
//! * Authentication: `mysql_native_password` (SHA-1 scramble) and `caching_sha2_password` (SHA-256 scramble), including
//!   the server switching the plugin. A `caching_sha2_password` account whose password is not in the server's cache
//!   needs a protected channel for the first login (the server answers "full authentication"): `tls=true` sends the
//!   password inside TLS; without TLS the password is RSA-encrypted (OAEP, SHA-1) with the server's public key, taken
//!   from the PEM file `server_public_key=/path/public_key.pem` (the safe way: the key is pinned) or, with
//!   `get_server_public_key=true`, from the server itself (an active attacker could substitute a key of its own, so it
//!   is off by default). Otherwise the login fails with a message saying so. `mysql_clear_password`,
//!   `sha256_password`, `client_ed25519` and other plugins are refused.
//! * `mysql_query(conn, sql[, params])` returns an array of row dicts. Without `params` the text protocol
//!   (`COM_QUERY`) is used; with `params` (a list; strings, numbers, booleans or null) the statement is prepared on
//!   the server (`COM_STMT_PREPARE`/`COM_STMT_EXECUTE`) and the values travel in the binary protocol, so they are
//!   never pasted into the SQL. Integers, floats and decimals come back as numbers (an integer or decimal that a
//!   64-bit float cannot hold exactly comes back as a string of its digits); dates and times as text
//!   (`2024-05-01 12:30:00`); binary columns as text when they are valid UTF-8 and as hex digits otherwise; NULL as null.
//! * `mysql_exec(conn, sql[, params])` returns `{"affected": n, "last_insert_id": id}` (rows changed).
//! * A server error becomes a Killer error with its code and SQLSTATE: `mysql_query(): ERROR 1146 (42S02): Table
//!   'shop.x' doesn't exist`; the connection stays usable. A protocol error (malformed or oversized packet, a wrong
//!   packet sequence number, the server hanging up, a timeout) breaks the connection: later calls fail until
//!   `mysql_close`. A statement that returns several result sets (a `CALL`) is refused.
//! * Every length from the server is bounds-checked: one packet may be at most 64 MiB and one result at most 256 MiB
//!   of estimated memory; a result has at most 4096 columns. `LOAD DATA LOCAL INFILE` requests from the server are
//!   refused (the client never offers the capability), so a server cannot read your files. Every call needs the
//!   network capability. Handles are per thread.
//!
//! The Rust API for `conn_open("mysql://...")` is [`MysqlConn`]: [`connect`], `exec`, `script` (several statements,
//! multi-statement mode is on for that one call), `query`, `load`, `ping`, `close`.

use crate::error::VmError;
use crate::parquet::{Column, ColumnData};
use crate::value::{SharedArray, SharedDict, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const NAMES: &[&str] = &[
    "mysql_connect",
    "mysql_query",
    "mysql_exec",
    "mysql_ping",
    "mysql_close",
];

/// Largest packet (all fragments together) accepted from or sent to the server.
pub const MAX_PACKET: usize = 64 << 20;
/// Largest estimated memory for the rows of one result: the values, an overhead per value and per row, and the
/// column names, which every row dict repeats.
pub const MAX_RESULT: usize = 256 << 20;
/// MySQL itself allows at most 4096 columns in a result.
const MAX_COLUMNS: usize = 4096;
const MAX_NAME_BYTES: usize = 256 << 10;
const ROW_OVERHEAD: usize = 128;
const VALUE_OVERHEAD: usize = 64;
/// A packet whose length field is this is continued in the next packet.
const FRAGMENT: usize = 0xFF_FFFF;
const MAX_AUTH_SWITCHES: u32 = 3;
const MAX_PARAMS: usize = 65_535;
/// utf8mb4_general_ci: known to every MySQL since 5.5.3 and to MariaDB.
const CHARSET_UTF8MB4: u8 = 45;
const CHARSET_BINARY: u16 = 63;

const CLIENT_LONG_PASSWORD: u32 = 1;
const CLIENT_LONG_FLAG: u32 = 1 << 2;
const CLIENT_CONNECT_WITH_DB: u32 = 1 << 3;
const CLIENT_PROTOCOL_41: u32 = 1 << 9;
const CLIENT_SSL: u32 = 1 << 11;
const CLIENT_TRANSACTIONS: u32 = 1 << 13;
const CLIENT_SECURE_CONNECTION: u32 = 1 << 15;
const CLIENT_MULTI_RESULTS: u32 = 1 << 17;
const CLIENT_PS_MULTI_RESULTS: u32 = 1 << 18;
const CLIENT_PLUGIN_AUTH: u32 = 1 << 19;
const CLIENT_DEPRECATE_EOF: u32 = 1 << 24;

const SERVER_MORE_RESULTS_EXISTS: u16 = 0x0008;

const COM_QUIT: u8 = 0x01;
const COM_INIT_DB: u8 = 0x02;
const COM_QUERY: u8 = 0x03;
const COM_PING: u8 = 0x0E;
const COM_STMT_PREPARE: u8 = 0x16;
const COM_STMT_EXECUTE: u8 = 0x17;
const COM_STMT_CLOSE: u8 = 0x19;
const COM_SET_OPTION: u8 = 0x1B;

const T_DECIMAL: u8 = 0;
const T_TINY: u8 = 1;
const T_SHORT: u8 = 2;
const T_LONG: u8 = 3;
const T_FLOAT: u8 = 4;
const T_DOUBLE: u8 = 5;
const T_NULL: u8 = 6;
const T_TIMESTAMP: u8 = 7;
const T_LONGLONG: u8 = 8;
const T_INT24: u8 = 9;
const T_DATE: u8 = 10;
const T_TIME: u8 = 11;
const T_DATETIME: u8 = 12;
const T_YEAR: u8 = 13;
const T_NEWDATE: u8 = 14;
const T_BIT: u8 = 16;
const T_TIMESTAMP2: u8 = 17;
const T_DATETIME2: u8 = 18;
const T_TIME2: u8 = 19;
const T_NEWDECIMAL: u8 = 246;
const T_VAR_STRING: u8 = 253;
const UNSIGNED_FLAG: u16 = 32;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    if let Err(e) = crate::security::require_network() {
        return Some(Err(e));
    }
    Some(dispatch(name, args))
}

fn err<T>(msg: impl Into<String>) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg.into()))
}

/// Why an operation failed. `Server` errors leave the connection usable; `Broken` ones do not.
#[derive(Debug)]
enum MyErr {
    Server(String),
    Broken(String),
}

impl MyErr {
    fn text(&self) -> &str {
        match self {
            MyErr::Server(s) | MyErr::Broken(s) => s,
        }
    }
}

fn broken<T>(msg: impl Into<String>) -> Result<T, MyErr> {
    Err(MyErr::Broken(msg.into()))
}

fn refused<T>(msg: impl Into<String>) -> Result<T, MyErr> {
    Err(MyErr::Server(msg.into()))
}

/// When the current call must be finished; `None` waits forever (`timeout_ms: 0`).
type Deadline = Option<Instant>;

fn deadline_after(ms: u64) -> Deadline {
    if ms == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(ms))
    }
}

/// The time left before `dl`, or the timeout error once it has passed.
fn time_left(dl: Deadline) -> Result<Option<Duration>, MyErr> {
    match dl {
        None => Ok(None),
        Some(d) => {
            let now = Instant::now();
            if now >= d {
                return broken("timed out: the server did not finish within timeout_ms");
            }
            Ok(Some((d - now).max(Duration::from_millis(1))))
        }
    }
}

fn io_err(e: std::io::Error) -> MyErr {
    match e.kind() {
        ErrorKind::UnexpectedEof => MyErr::Broken("the server closed the connection".to_string()),
        ErrorKind::WouldBlock | ErrorKind::TimedOut => MyErr::Broken("timed out waiting for the server".to_string()),
        _ => MyErr::Broken(format!("network error: {}", e)),
    }
}

thread_local! {
    static CONNS: RefCell<HashMap<u64, MysqlConn>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<u64> = const { RefCell::new(1) };
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "mysql_connect" => {
            let cfg = config(args)?;
            let conn = connect_with(&cfg).map_err(|e| VmError::runtime_error(format!("mysql_connect(): {}", e)))?;
            let id = NEXT.with(|n| {
                let mut n = n.borrow_mut();
                let id = *n;
                *n += 1;
                id
            });
            CONNS.with(|c| c.borrow_mut().insert(id, conn));
            Ok(Value::Number(id as f64))
        }
        "mysql_query" | "mysql_exec" => {
            let id = handle(args, name)?;
            let sql = match args.get(1) {
                Some(Value::Str(s)) => s.to_string(),
                Some(other) => {
                    return err(format!(
                        "{}(): the SQL must be a string, got {}",
                        name,
                        other.type_name()
                    ))
                }
                None => return err(format!("{}(conn, sql[, params]) is missing the SQL", name)),
            };
            let params = match args.get(2) {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(a)) => a.to_vec(),
                Some(other) => return err(format!("{}(): params must be a list, got {}", name, other.type_name())),
            };
            with_conn(id, name, |c| {
                if name == "mysql_query" {
                    c.query(&sql, &params)
                } else {
                    c.run_exec(&sql, &params).map(|ok| {
                        Value::Dict(SharedDict::from_pairs(vec![
                            ("affected".to_string(), crate::bigint_ops::from_u64(ok.affected)),
                            (
                                "last_insert_id".to_string(),
                                crate::bigint_ops::from_u64(ok.last_insert_id),
                            ),
                        ]))
                    })
                }
            })
        }
        "mysql_ping" => {
            let id = handle(args, name)?;
            with_conn(id, name, |c| c.ping().map(|()| Value::Bool(true)))
        }
        "mysql_close" => {
            let id = handle(args, name)?;
            match CONNS.with(|c| c.borrow_mut().remove(&id)) {
                Some(conn) => {
                    conn.close();
                    Ok(Value::Bool(true))
                }
                None => Ok(Value::Bool(false)),
            }
        }
        _ => err(format!("{}(): unknown MySQL builtin", name)),
    }
}

fn handle(args: &[Value], who: &str) -> Result<u64, VmError> {
    match args.first() {
        Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 && *n < 9.0e15 => Ok(*n as u64),
        Some(Value::Integer(n)) if *n >= 1 => Ok(*n as u64),
        _ => err(format!(
            "{}(): the first argument must be a connection from mysql_connect()",
            who
        )),
    }
}

/// Run `f` on connection `id`. The connection is taken out of the table meanwhile and put back afterwards.
fn with_conn(id: u64, who: &str, f: impl FnOnce(&mut MysqlConn) -> Result<Value, String>) -> Result<Value, VmError> {
    let conn = CONNS.with(|c| c.borrow_mut().remove(&id));
    let mut conn = match conn {
        Some(c) => c,
        None => return err(format!("{}(): {} is not an open MySQL connection", who, id)),
    };
    let out = f(&mut conn);
    CONNS.with(|c| c.borrow_mut().insert(id, conn));
    out.map_err(|e| VmError::runtime_error(format!("{}(): {}", who, e)))
}

// ---------------------------------------------------------------------------------------------------------------
// configuration

#[derive(Debug, Clone, PartialEq)]
struct Config {
    host: String,
    port: u16,
    user: String,
    password: String,
    database: String,
    tls: bool,
    tls_ca: Option<String>,
    tls_server_name: Option<String>,
    /// a PEM file with the server's RSA public key (pinned: the safe way to log in to caching_sha2_password
    /// without TLS)
    server_public_key: Option<String>,
    /// let the server send its RSA public key (an active attacker on the network could substitute its own)
    get_server_public_key: bool,
    connect_timeout_ms: u64,
    timeout_ms: u64,
}

impl Config {
    fn new() -> Config {
        Config {
            host: "localhost".to_string(),
            port: 3306,
            user: String::new(),
            password: String::new(),
            database: String::new(),
            tls: false,
            tls_ca: None,
            tls_server_name: None,
            server_public_key: None,
            get_server_public_key: false,
            connect_timeout_ms: 10_000,
            timeout_ms: 30_000,
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.user.is_empty() {
            return Err("a user name is required".to_string());
        }
        for (what, v) in [
            ("user", &self.user),
            ("database", &self.database),
            ("password", &self.password),
            ("host", &self.host),
        ] {
            if v.as_bytes().contains(&0) {
                return Err(format!("the {} contains a NUL character", what));
            }
        }
        Ok(())
    }
}

fn config(args: &[Value]) -> Result<Config, VmError> {
    let mut cfg = Config::new();
    match args.first() {
        Some(Value::Str(url)) => {
            parse_url(url, &mut cfg).map_err(|e| VmError::runtime_error(format!("mysql_connect(): {}", e)))?
        }
        Some(Value::Dict(d)) => apply_dict(d, &mut cfg, true)?,
        Some(other) => {
            return err(format!(
                "mysql_connect(): expected a mysql:// URL or a dict, got {}",
                other.type_name()
            ))
        }
        None => return err("mysql_connect(url_or_dict[, opts]) is missing its argument"),
    }
    match args.get(1) {
        None | Some(Value::Null) => {}
        Some(Value::Dict(d)) => apply_dict(d, &mut cfg, false)?,
        Some(other) => {
            return err(format!(
                "mysql_connect(): opts must be a dict, got {}",
                other.type_name()
            ))
        }
    }
    cfg.check()
        .map_err(|e| VmError::runtime_error(format!("mysql_connect(): {}", e)))?;
    Ok(cfg)
}

fn apply_dict(d: &SharedDict, cfg: &mut Config, connection: bool) -> Result<(), VmError> {
    let bad = |k: &str, want: &str| VmError::runtime_error(format!("mysql_connect(): '{}' must be {}", k, want));
    for key in d.keys() {
        let v = d.get(&key).unwrap_or(Value::Null);
        let as_str = || match &v {
            Value::Str(s) => Ok(s.to_string()),
            _ => Err(bad(&key, "a string")),
        };
        let as_num = |max: u64| match &v {
            Value::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= max as f64 => Ok(*n as u64),
            Value::Integer(i) if *i >= 0 && (*i as u64) <= max => Ok(*i as u64),
            _ => Err(bad(&key, &format!("a whole number from 0 to {}", max))),
        };
        match key.as_str() {
            "host" if connection => cfg.host = as_str()?,
            "port" if connection => {
                let p = as_num(65535)?;
                if p == 0 {
                    return Err(bad(&key, "a port from 1 to 65535"));
                }
                cfg.port = p as u16;
            }
            "user" if connection => cfg.user = as_str()?,
            "password" if connection => cfg.password = as_str()?,
            "database" | "dbname" if connection => cfg.database = as_str()?,
            "tls" => match &v {
                Value::Bool(b) => cfg.tls = *b,
                _ => return Err(bad(&key, "true or false")),
            },
            "tls_ca" => cfg.tls_ca = Some(as_str()?),
            "tls_server_name" => cfg.tls_server_name = Some(as_str()?),
            "server_public_key" => cfg.server_public_key = Some(as_str()?),
            "get_server_public_key" => match &v {
                Value::Bool(b) => cfg.get_server_public_key = *b,
                _ => return Err(bad(&key, "true or false")),
            },
            "connect_timeout_ms" => cfg.connect_timeout_ms = as_num(3_600_000)?,
            "timeout_ms" => cfg.timeout_ms = as_num(86_400_000)?,
            other => return err(format!("mysql_connect(): unknown option '{}'", other)),
        }
    }
    Ok(())
}

/// Percent-decode one URL part. Errors name the part (`what`) but never echo its text: it may be the password.
fn percent_decode(s: &str, what: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            match (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c))) {
                (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
                _ => return Err(format!("bad percent escape in the {} of the URL", what)),
            }
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("the percent-decoded {} of the URL is not UTF-8", what))
}

fn parse_url(url: &str, cfg: &mut Config) -> Result<(), String> {
    let rest = url
        .strip_prefix("mysql://")
        .or_else(|| url.strip_prefix("mariadb://"))
        .ok_or_else(|| "the URL must start with mysql:// or mariadb://".to_string())?;
    let (main, query) = match rest.split_once('?') {
        Some((m, q)) => (m, Some(q)),
        None => (rest, None),
    };
    let (authority, path) = match main.split_once('/') {
        Some((a, p)) => (a, p),
        None => (main, ""),
    };
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    if let Some(u) = userinfo {
        match u.split_once(':') {
            Some((name, pass)) => {
                cfg.user = percent_decode(name, "user name")?;
                cfg.password = percent_decode(pass, "password")?;
            }
            None => cfg.user = percent_decode(u, "user name")?,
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
    if !host.is_empty() {
        cfg.host = percent_decode(&host, "host")?;
    }
    if let Some(p) = port {
        match p.parse::<u16>() {
            Ok(n) if n > 0 => cfg.port = n,
            // not echoed: in `mysql://user:secret/db` (no '@') the "port" is the password
            _ => return Err("bad port in the URL (expected 1 to 65535)".to_string()),
        }
    }
    if !path.is_empty() {
        cfg.database = percent_decode(path, "database name")?;
    }
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = percent_decode(v, "query string")?;
        match k {
            "tls" | "get_server_public_key" => {
                let on = match v.as_str() {
                    "true" | "1" | "yes" | "on" => true,
                    "false" | "0" | "no" | "off" => false,
                    _ => return Err(format!("bad {} value in the URL (expected true or false)", k)),
                };
                if k == "tls" {
                    cfg.tls = on;
                } else {
                    cfg.get_server_public_key = on;
                }
            }
            "tls_ca" => cfg.tls_ca = Some(v),
            "tls_server_name" => cfg.tls_server_name = Some(v),
            "server_public_key" => cfg.server_public_key = Some(v),
            "connect_timeout" => {
                let secs: u64 = v.parse().map_err(|_| format!("bad connect_timeout '{}'", v))?;
                cfg.connect_timeout_ms = secs.min(3600) * 1000;
            }
            other => return Err(format!("unknown URL parameter '{}'", other)),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// wire format

/// A bounds-checked reader over one packet.
struct Cur<'a> {
    b: &'a [u8],
    i: usize,
    what: &'static str,
}

impl<'a> Cur<'a> {
    fn new(b: &'a [u8], what: &'static str) -> Self {
        Cur { b, i: 0, what }
    }
    fn short<T>(&self) -> Result<T, MyErr> {
        broken(format!("malformed {} from the server (truncated)", self.what))
    }
    fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.i)
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], MyErr> {
        match self.i.checked_add(n) {
            Some(end) if end <= self.b.len() => {
                let out = &self.b[self.i..end];
                self.i = end;
                Ok(out)
            }
            _ => self.short(),
        }
    }
    fn u8(&mut self) -> Result<u8, MyErr> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, MyErr> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, MyErr> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, MyErr> {
        let b = self.bytes(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    /// A length-encoded integer; `None` is the NULL marker (0xFB).
    fn lenenc_or_null(&mut self) -> Result<Option<u64>, MyErr> {
        match self.u8()? {
            n @ 0..=0xFA => Ok(Some(u64::from(n))),
            0xFB => Ok(None),
            0xFC => Ok(Some(u64::from(self.u16()?))),
            0xFD => {
                let b = self.bytes(3)?;
                Ok(Some(u64::from(b[0]) | u64::from(b[1]) << 8 | u64::from(b[2]) << 16))
            }
            0xFE => Ok(Some(self.u64()?)),
            _ => broken(format!("malformed {} from the server (bad length prefix)", self.what)),
        }
    }
    fn lenenc(&mut self) -> Result<u64, MyErr> {
        match self.lenenc_or_null()? {
            Some(n) => Ok(n),
            None => broken(format!("malformed {} from the server (unexpected NULL)", self.what)),
        }
    }
    fn lenenc_bytes(&mut self) -> Result<&'a [u8], MyErr> {
        let n = self.lenenc()?;
        match usize::try_from(n) {
            Ok(n) => self.bytes(n),
            Err(_) => self.short(),
        }
    }
    fn cstr(&mut self) -> Result<&'a [u8], MyErr> {
        let rest = &self.b[self.i.min(self.b.len())..];
        match rest.iter().position(|&c| c == 0) {
            Some(n) => {
                self.i += n + 1;
                Ok(&rest[..n])
            }
            None => broken(format!(
                "malformed {} from the server (missing string terminator)",
                self.what
            )),
        }
    }
    fn rest(&mut self) -> &'a [u8] {
        let out = &self.b[self.i.min(self.b.len())..];
        self.i = self.b.len();
        out
    }
}

fn put_lenenc_int(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xFA => out.push(n as u8),
        0xFB..=0xFFFF => {
            out.push(0xFC);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        0x1_0000..=0xFF_FFFF => {
            out.push(0xFD);
            out.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
        }
        _ => {
            out.push(0xFE);
            out.extend_from_slice(&n.to_le_bytes());
        }
    }
}

fn put_lenenc_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_lenenc_int(out, b.len() as u64);
    out.extend_from_slice(b);
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// An ERR packet as text: `ERROR 1146 (42S02): message`.
fn server_error(p: &[u8]) -> Result<String, MyErr> {
    let mut c = Cur::new(p, "ERR packet");
    c.u8()?;
    let code = c.u16()?;
    let rest = c.rest();
    // the SQLSTATE marker is absent in errors sent before the capabilities are negotiated
    let (state, msg) = match rest.split_first() {
        Some((b'#', tail)) if tail.len() >= 5 => (Some(lossy(&tail[..5])), lossy(&tail[5..])),
        _ => (None, lossy(rest)),
    };
    Ok(match state {
        Some(s) => format!("ERROR {} ({}): {}", code, s, msg),
        None => format!("ERROR {}: {}", code, msg),
    })
}

#[derive(Debug, Default, Clone, Copy)]
struct OkPacket {
    affected: u64,
    last_insert_id: u64,
    status: u16,
}

/// The body of an OK packet (the header byte is already consumed): also the end-of-result packet with
/// CLIENT_DEPRECATE_EOF.
fn parse_ok(c: &mut Cur) -> Result<OkPacket, MyErr> {
    let affected = c.lenenc()?;
    let last_insert_id = c.lenenc()?;
    let status = c.u16()?;
    Ok(OkPacket {
        affected,
        last_insert_id,
        status,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// transport

enum Stream {
    Plain(TcpStream),
    /// parked while the socket is handed to the TLS layer; every use is an error
    Closed,
    #[cfg(feature = "tls-rustls")]
    Tls {
        r: crate::net_rustls::ReadHalf,
        w: crate::net_rustls::WriteHalf,
        /// the same socket, for timeouts and shutdown
        sock: TcpStream,
    },
}

impl Stream {
    fn read_some(&mut self, buf: &mut [u8], dl: Deadline) -> Result<usize, MyErr> {
        loop {
            let left = time_left(dl)?;
            let got = match self {
                Stream::Plain(s) => {
                    s.set_read_timeout(left).map_err(io_err)?;
                    s.read(buf)
                }
                Stream::Closed => return broken("the connection is closed"),
                #[cfg(feature = "tls-rustls")]
                Stream::Tls { r, .. } => {
                    r.set_timeout(left);
                    r.read(buf)
                }
            };
            match got {
                Ok(n) => {
                    #[cfg(feature = "tls-rustls")]
                    if n == 0 {
                        if let Stream::Tls { w, .. } = self {
                            let why = w.errors();
                            if !why.is_empty() {
                                return broken(format!("TLS failed: {}", why));
                            }
                        }
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_err(e)),
            }
        }
    }

    fn write_all(&mut self, bytes: &[u8], dl: Deadline) -> Result<(), MyErr> {
        let left = time_left(dl)?;
        match self {
            Stream::Plain(s) => {
                s.set_write_timeout(left).map_err(io_err)?;
                s.write_all(bytes).and_then(|()| s.flush()).map_err(io_err)
            }
            Stream::Closed => broken("the connection is closed"),
            #[cfg(feature = "tls-rustls")]
            Stream::Tls { w, sock, .. } => {
                sock.set_write_timeout(left).map_err(io_err)?;
                w.write_all(bytes).and_then(|()| w.flush()).map_err(io_err)
            }
        }
    }

    fn shutdown(&mut self) {
        match self {
            Stream::Plain(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            Stream::Closed => {}
            #[cfg(feature = "tls-rustls")]
            Stream::Tls { w, sock, .. } => {
                w.close(None);
                let _ = sock.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

/// One connection's packet stream, with the packet sequence number and what was negotiated.
struct Wire {
    stream: Stream,
    seq: u8,
    deprecate_eof: bool,
}

impl Wire {
    fn read_exact(&mut self, buf: &mut [u8], dl: Deadline, what: &str) -> Result<(), MyErr> {
        let mut got = 0;
        while got < buf.len() {
            let n = self.stream.read_some(&mut buf[got..], dl)?;
            if n == 0 {
                return broken(if got == 0 && what == "header" {
                    "the server closed the connection".to_string()
                } else {
                    "the server closed the connection in the middle of a packet".to_string()
                });
            }
            got += n;
        }
        Ok(())
    }

    /// One logical packet (continuation fragments joined), its sequence numbers checked. Never allocates more than
    /// the bytes that actually arrive (plus one 64 KiB chunk).
    fn read_packet(&mut self, dl: Deadline) -> Result<Vec<u8>, MyErr> {
        const CHUNK: usize = 64 * 1024;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let mut head = [0u8; 4];
            self.read_exact(&mut head, dl, "header")?;
            let len = usize::from(head[0]) | usize::from(head[1]) << 8 | usize::from(head[2]) << 16;
            if head[3] != self.seq {
                return broken(format!(
                    "malformed packet from the server: sequence number {} where {} was expected",
                    head[3], self.seq
                ));
            }
            self.seq = self.seq.wrapping_add(1);
            if out.len() + len > MAX_PACKET {
                return broken(format!(
                    "the server sent a packet of more than {} bytes; the limit is {} bytes",
                    MAX_PACKET, MAX_PACKET
                ));
            }
            let end = out.len() + len;
            while out.len() < end {
                let start = out.len();
                out.resize(start + (end - start).min(CHUNK), 0);
                let n = self.stream.read_some(&mut out[start..], dl)?;
                if n == 0 {
                    return broken("the server closed the connection in the middle of a packet");
                }
                out.truncate(start + n);
            }
            if len < FRAGMENT {
                return Ok(out);
            }
        }
    }

    /// Send `payload` as one logical packet (split into 16 MiB - 1 fragments), numbering from the current sequence.
    fn write_packet(&mut self, payload: &[u8], dl: Deadline) -> Result<(), MyErr> {
        if payload.len() > MAX_PACKET {
            return refused(format!(
                "the statement and its parameters take {} bytes; the limit is {} bytes",
                payload.len(),
                MAX_PACKET
            ));
        }
        let mut buf = Vec::with_capacity(payload.len() + 4 * (payload.len() / FRAGMENT + 1));
        let mut rest = payload;
        loop {
            let n = rest.len().min(FRAGMENT);
            buf.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
            buf.push(self.seq);
            self.seq = self.seq.wrapping_add(1);
            buf.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if n < FRAGMENT {
                break;
            }
        }
        self.stream.write_all(&buf, dl)
    }

    /// Start a command: the sequence number restarts at 0.
    fn command(&mut self, payload: &[u8], dl: Deadline) -> Result<(), MyErr> {
        self.seq = 0;
        self.write_packet(payload, dl)
    }

    fn read_ok(&mut self, dl: Deadline) -> Result<OkPacket, MyErr> {
        let p = self.read_packet(dl)?;
        match p.first() {
            Some(0x00) => parse_ok(&mut Cur::new(p.get(1..).unwrap_or(&[]), "OK packet")),
            Some(0xFF) => Err(MyErr::Server(server_error(&p)?)),
            _ => broken("unexpected reply from the server (expected an OK packet)"),
        }
    }

    fn is_eof(&self, p: &[u8]) -> bool {
        p.first() == Some(&0xFE) && p.len() < if self.deprecate_eof { FRAGMENT } else { 9 }
    }

    /// The classic EOF packet that ends the column definitions (absent with CLIENT_DEPRECATE_EOF).
    fn skip_eof(&mut self, dl: Deadline) -> Result<(), MyErr> {
        if self.deprecate_eof {
            return Ok(());
        }
        let p = self.read_packet(dl)?;
        if !self.is_eof(&p) {
            return broken("malformed reply from the server (expected an EOF packet after the column definitions)");
        }
        Ok(())
    }

    fn read_defs(&mut self, n: usize, dl: Deadline) -> Result<Vec<ColumnDef>, MyErr> {
        let mut defs = Vec::with_capacity(n.min(MAX_COLUMNS));
        let mut name_bytes = 0usize;
        for _ in 0..n {
            let p = self.read_packet(dl)?;
            let def = parse_column_def(&p)?;
            name_bytes += def.name.len();
            if name_bytes > MAX_NAME_BYTES {
                return broken(format!(
                    "the result's column names total more than {} bytes",
                    MAX_NAME_BYTES
                ));
            }
            defs.push(def);
        }
        if n > 0 {
            self.skip_eof(dl)?;
        }
        Ok(defs)
    }

    /// One reply: an OK packet or a result set (`binary` rows after a prepared statement, text rows otherwise). Rows
    /// are decoded only when `keep` is set, and counted against `used` (the memory estimate of the whole outcome).
    fn read_reply(&mut self, binary: bool, keep: bool, used: &mut usize, dl: Deadline) -> Result<Reply, MyErr> {
        let p = self.read_packet(dl)?;
        match p.first() {
            Some(0x00) => {
                let ok = parse_ok(&mut Cur::new(&p[1..], "OK packet"))?;
                return Ok(Reply {
                    is_set: false,
                    rows: Vec::new(),
                    ok,
                });
            }
            Some(0xFF) => return Err(MyErr::Server(server_error(&p)?)),
            Some(0xFB) => {
                // an empty packet ends the (empty) file; nothing from the disk is ever sent
                self.write_packet(&[], dl)?;
                return broken("the server asked for a local file (LOAD DATA LOCAL INFILE); this client refuses");
            }
            Some(_) => {}
            None => return broken("malformed reply from the server (empty packet)"),
        }
        let count = Cur::new(&p, "result set header").lenenc()?;
        if count == 0 || count > MAX_COLUMNS as u64 {
            return broken(format!(
                "the server announced {} result columns (at most {} are accepted)",
                count, MAX_COLUMNS
            ));
        }
        let defs = self.read_defs(count as usize, dl)?;
        let names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
        let name_cost: usize = names.iter().map(String::len).sum();
        let mut rows = Vec::new();
        loop {
            let p = self.read_packet(dl)?;
            match p.first() {
                Some(0xFF) => return Err(MyErr::Server(server_error(&p)?)),
                Some(0xFE) if self.is_eof(&p) => {
                    let mut c = Cur::new(&p[1..], "end of result set");
                    let ok = if self.deprecate_eof {
                        parse_ok(&mut c)?
                    } else {
                        let _warnings = c.u16()?;
                        OkPacket {
                            status: c.u16()?,
                            ..OkPacket::default()
                        }
                    };
                    return Ok(Reply { is_set: true, rows, ok });
                }
                _ if !keep => {}
                _ => {
                    let values = if binary {
                        decode_binary_row(&p, &defs)?
                    } else {
                        decode_text_row(&p, &defs)?
                    };
                    *used += ROW_OVERHEAD + name_cost + values.iter().map(value_cost).sum::<usize>();
                    if *used > MAX_RESULT {
                        return broken(format!(
                            "the result is larger than {} MiB; select fewer rows or columns",
                            MAX_RESULT >> 20
                        ));
                    }
                    rows.push(Value::Dict(SharedDict::from_pairs(
                        names.iter().cloned().zip(values).collect::<Vec<_>>(),
                    )));
                }
            }
        }
    }

    /// All replies of one command (several when a statement returns more results): the first result set's rows, how
    /// many result sets there were, and the last reply's status.
    fn read_outcome(&mut self, binary: bool, keep: bool, dl: Deadline) -> Result<Outcome, MyErr> {
        let mut out = Outcome::default();
        let mut used = 0usize;
        loop {
            let first_set = out.sets == 0;
            let reply = self.read_reply(binary, keep && first_set, &mut used, dl)?;
            if reply.is_set {
                if first_set {
                    out.rows = reply.rows;
                }
                out.sets += 1;
            }
            out.last = reply.ok;
            if reply.ok.status & SERVER_MORE_RESULTS_EXISTS == 0 {
                return Ok(out);
            }
        }
    }

    fn query_text(&mut self, sql: &str, keep: bool, dl: Deadline) -> Result<Outcome, MyErr> {
        let mut p = Vec::with_capacity(sql.len() + 1);
        p.push(COM_QUERY);
        p.extend_from_slice(sql.as_bytes());
        self.command(&p, dl)?;
        self.read_outcome(false, keep, dl)
    }

    fn prepare(&mut self, sql: &str, dl: Deadline) -> Result<Stmt, MyErr> {
        let mut p = Vec::with_capacity(sql.len() + 1);
        p.push(COM_STMT_PREPARE);
        p.extend_from_slice(sql.as_bytes());
        self.command(&p, dl)?;
        let r = self.read_packet(dl)?;
        match r.first() {
            Some(0xFF) => return Err(MyErr::Server(server_error(&r)?)),
            Some(0x00) => {}
            _ => return broken("unexpected reply from the server (expected a prepared statement)"),
        }
        let mut c = Cur::new(&r[1..], "prepared statement reply");
        let id = c.u32()?;
        let columns = usize::from(c.u16()?);
        let params = usize::from(c.u16()?);
        if columns > MAX_COLUMNS {
            return broken(format!(
                "the statement has {} result columns (at most {})",
                columns, MAX_COLUMNS
            ));
        }
        // the parameter and column definitions are not needed: parameters are typed from their values
        self.read_defs(params, dl)?;
        self.read_defs(columns, dl)?;
        Ok(Stmt { id, params })
    }

    fn execute(&mut self, stmt: &Stmt, params: &[Value], keep: bool, dl: Deadline) -> Result<Outcome, MyErr> {
        if params.len() != stmt.params {
            return refused(format!(
                "the statement has {} placeholders but {} parameters were given",
                stmt.params,
                params.len()
            ));
        }
        let payload = encode_execute(stmt.id, params).map_err(MyErr::Server)?;
        self.command(&payload, dl)?;
        self.read_outcome(true, keep, dl)
    }

    fn close_stmt(&mut self, stmt: &Stmt, dl: Deadline) -> Result<(), MyErr> {
        let mut p = vec![COM_STMT_CLOSE];
        p.extend_from_slice(&stmt.id.to_le_bytes());
        self.command(&p, dl)
    }

    /// Prepare `sql`, run `f` on it, and close the statement again (also when `f` failed with a server error).
    fn with_stmt<T>(
        &mut self,
        sql: &str,
        dl: Deadline,
        f: impl FnOnce(&mut Wire, &Stmt) -> Result<T, MyErr>,
    ) -> Result<T, MyErr> {
        let stmt = self.prepare(sql, dl)?;
        let out = f(self, &stmt);
        if !matches!(out, Err(MyErr::Broken(_))) {
            self.close_stmt(&stmt, dl)?;
        }
        out
    }

    fn set_multi_statements(&mut self, on: bool, dl: Deadline) -> Result<(), MyErr> {
        // option 0 turns multi-statements on, 1 off; the reply is an EOF packet (an OK-shaped one with DEPRECATE_EOF)
        self.command(&[COM_SET_OPTION, if on { 0 } else { 1 }, 0], dl)?;
        let p = self.read_packet(dl)?;
        match p.first() {
            Some(0x00) | Some(0xFE) => Ok(()),
            Some(0xFF) => Err(MyErr::Server(server_error(&p)?)),
            _ => broken("unexpected reply from the server (expected an EOF packet)"),
        }
    }
}

struct Stmt {
    id: u32,
    params: usize,
}

#[derive(Default)]
struct Outcome {
    rows: Vec<Value>,
    sets: usize,
    last: OkPacket,
}

struct Reply {
    is_set: bool,
    rows: Vec<Value>,
    ok: OkPacket,
}

// ---------------------------------------------------------------------------------------------------------------
// column definitions and values

#[derive(Debug, Clone)]
struct ColumnDef {
    name: String,
    ty: u8,
    flags: u16,
    charset: u16,
    /// the declared fractional-seconds precision of a temporal column (31 means "not fixed")
    decimals: u8,
}

fn parse_column_def(p: &[u8]) -> Result<ColumnDef, MyErr> {
    let mut c = Cur::new(p, "column definition");
    for _ in 0..4 {
        c.lenenc_bytes()?; // catalog, schema, table, original table
    }
    let name = lossy(c.lenenc_bytes()?);
    c.lenenc_bytes()?; // original name
    c.lenenc()?; // length of the fixed fields (0x0c)
    let charset = c.u16()?;
    let _length = c.u32()?;
    let ty = c.u8()?;
    let flags = c.u16()?;
    let decimals = c.u8()?;
    Ok(ColumnDef {
        name,
        ty,
        flags,
        charset,
        decimals,
    })
}

fn value_cost(v: &Value) -> usize {
    VALUE_OVERHEAD
        + match v {
            Value::Str(s) => s.len(),
            _ => 8,
        }
}

fn int_value(v: i128) -> Value {
    crate::bigint_ops::from_i128(v)
}

/// A string column: text when it is UTF-8 (always, for a text character set), hex digits for other binary data.
fn bytes_value(col: &ColumnDef, b: &[u8]) -> Value {
    match std::str::from_utf8(b) {
        Ok(s) => Value::Str(s.into()),
        Err(_) if col.charset == CHARSET_BINARY => Value::Str(hex(b).into()),
        Err(_) => Value::Str(lossy(b).into()),
    }
}

fn bit_value(b: &[u8]) -> Value {
    if b.len() <= 8 {
        int_value(b.iter().fold(0i128, |acc, x| acc << 8 | i128::from(*x)))
    } else {
        Value::Str(hex(b).into())
    }
}

/// A DECIMAL as a number when a float holds it exactly enough (15 significant digits), a big integer for a longer
/// whole number, else its digits as text.
fn decimal_value(s: &str) -> Value {
    let digits = s.bytes().filter(u8::is_ascii_digit).skip_while(|d| *d == b'0').count();
    match s.parse::<f64>() {
        Ok(n) if n.is_finite() && digits <= 15 => Value::Number(n),
        _ => crate::bigint_ops::from_decimal_text(s).unwrap_or_else(|| Value::Str(s.into())),
    }
}

fn text_value(col: &ColumnDef, b: &[u8]) -> Value {
    let text = std::str::from_utf8(b).ok();
    match (col.ty, text) {
        (T_TINY | T_SHORT | T_LONG | T_LONGLONG | T_INT24 | T_YEAR, Some(s)) => match s.parse::<i128>() {
            Ok(n) => int_value(n),
            Err(_) => bytes_value(col, b),
        },
        (T_FLOAT | T_DOUBLE, Some(s)) => match s.parse::<f64>() {
            Ok(n) if n.is_finite() => Value::Number(n),
            _ => bytes_value(col, b),
        },
        (T_DECIMAL | T_NEWDECIMAL, Some(s)) => decimal_value(s),
        (T_BIT, _) => bit_value(b),
        _ => bytes_value(col, b),
    }
}

fn decode_text_row(p: &[u8], defs: &[ColumnDef]) -> Result<Vec<Value>, MyErr> {
    let mut c = Cur::new(p, "result row");
    let mut out = Vec::with_capacity(defs.len());
    for col in defs {
        match c.lenenc_or_null()? {
            None => out.push(Value::Null),
            Some(n) => {
                let n = usize::try_from(n).or_else(|_| c.short())?;
                out.push(text_value(col, c.bytes(n)?));
            }
        }
    }
    if c.remaining() != 0 {
        return broken("malformed result row from the server (trailing bytes)");
    }
    Ok(out)
}

fn two(n: u8) -> String {
    format!("{:02}", n)
}

/// The fractional seconds of a binary time value. The column's declared precision (`decimals`, 1 to 6) decides how
/// many digits there are, as in the text protocol (`12:30:00.250` for DATETIME(3), also when the fraction is zero);
/// without one, the six digits the server sent, or none when it sent none.
fn fraction(micro: Option<u32>, decimals: u8) -> String {
    match (micro, decimals) {
        (m, 1..=6) => format!(
            ".{:0width$}",
            m.unwrap_or(0) / 10u32.pow(6 - u32::from(decimals)),
            width = usize::from(decimals)
        ),
        (Some(m), _) => format!(".{:06}", m),
        (None, _) => String::new(),
    }
}

fn binary_datetime(c: &mut Cur, col: &ColumnDef) -> Result<Value, MyErr> {
    let len = c.u8()?;
    let b = c.bytes(usize::from(len))?;
    if !matches!(len, 0 | 4 | 7 | 11) {
        return broken("malformed date value from the server");
    }
    let (y, mo, d) = if len >= 4 {
        (u16::from_le_bytes([b[0], b[1]]), b[2], b[3])
    } else {
        (0, 0, 0)
    };
    let mut s = format!("{:04}-{}-{}", y, two(mo), two(d));
    if col.ty != T_DATE && col.ty != T_NEWDATE {
        let (h, mi, se) = if len >= 7 { (b[4], b[5], b[6]) } else { (0, 0, 0) };
        s.push_str(&format!(" {}:{}:{}", two(h), two(mi), two(se)));
        let micro = (len == 11).then(|| u32::from_le_bytes([b[7], b[8], b[9], b[10]]));
        s.push_str(&fraction(micro, col.decimals));
    }
    Ok(Value::Str(s.into()))
}

fn binary_time(c: &mut Cur, col: &ColumnDef) -> Result<Value, MyErr> {
    let len = c.u8()?;
    let b = c.bytes(usize::from(len))?;
    if !matches!(len, 0 | 8 | 12) {
        return broken("malformed time value from the server");
    }
    if len == 0 {
        return Ok(Value::Str(format!("00:00:00{}", fraction(None, col.decimals)).into()));
    }
    let days = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
    let hours = u64::from(days) * 24 + u64::from(b[5]);
    let mut s = format!(
        "{}{:02}:{}:{}",
        if b[0] != 0 { "-" } else { "" },
        hours,
        two(b[6]),
        two(b[7])
    );
    let micro = (len == 12).then(|| u32::from_le_bytes([b[8], b[9], b[10], b[11]]));
    s.push_str(&fraction(micro, col.decimals));
    Ok(Value::Str(s.into()))
}

fn binary_value(c: &mut Cur, col: &ColumnDef) -> Result<Value, MyErr> {
    let unsigned = col.flags & UNSIGNED_FLAG != 0;
    Ok(match col.ty {
        T_TINY => {
            let b = c.u8()?;
            int_value(if unsigned { i128::from(b) } else { i128::from(b as i8) })
        }
        T_SHORT | T_YEAR => {
            let b = c.u16()?;
            int_value(if unsigned || col.ty == T_YEAR {
                i128::from(b)
            } else {
                i128::from(b as i16)
            })
        }
        T_LONG | T_INT24 => {
            let b = c.u32()?;
            int_value(if unsigned { i128::from(b) } else { i128::from(b as i32) })
        }
        T_LONGLONG => {
            let b = c.u64()?;
            int_value(if unsigned { i128::from(b) } else { i128::from(b as i64) })
        }
        T_FLOAT => {
            let f = f32::from_bits(c.u32()?);
            // the shortest text of the float, so 1.1 stays 1.1 instead of 1.100000023841858
            Value::Number(f.to_string().parse::<f64>().unwrap_or(f64::from(f)))
        }
        T_DOUBLE => Value::Number(f64::from_bits(c.u64()?)),
        T_NULL => Value::Null,
        T_DATE | T_NEWDATE | T_DATETIME | T_TIMESTAMP | T_DATETIME2 | T_TIMESTAMP2 => binary_datetime(c, col)?,
        T_TIME | T_TIME2 => binary_time(c, col)?,
        T_BIT => bit_value(c.lenenc_bytes()?),
        T_DECIMAL | T_NEWDECIMAL => {
            let b = c.lenenc_bytes()?;
            match std::str::from_utf8(b) {
                Ok(s) => decimal_value(s),
                Err(_) => bytes_value(col, b),
            }
        }
        // strings, blobs, enums, sets, JSON, geometry: all length-encoded
        _ => bytes_value(col, c.lenenc_bytes()?),
    })
}

fn decode_binary_row(p: &[u8], defs: &[ColumnDef]) -> Result<Vec<Value>, MyErr> {
    let mut c = Cur::new(p, "binary result row");
    if c.u8()? != 0x00 {
        return broken("malformed result row from the server (bad header)");
    }
    // the NULL bitmap has two reserved leading bits
    let bitmap = c.bytes((defs.len() + 2).div_ceil(8))?;
    let mut out = Vec::with_capacity(defs.len());
    for (i, col) in defs.iter().enumerate() {
        let bit = i + 2;
        if bitmap[bit / 8] >> (bit % 8) & 1 == 1 {
            out.push(Value::Null);
        } else {
            out.push(binary_value(&mut c, col)?);
        }
    }
    if c.remaining() != 0 {
        return broken("malformed result row from the server (trailing bytes)");
    }
    Ok(out)
}

/// The COM_STMT_EXECUTE payload: parameters are typed from their values (whole numbers as BIGINT, other numbers as
/// DOUBLE, booleans as TINYINT, strings as VAR_STRING) and travel in the binary protocol.
fn encode_execute(id: u32, params: &[Value]) -> Result<Vec<u8>, String> {
    if params.len() > MAX_PARAMS {
        return Err(format!(
            "{} parameters given; the protocol allows at most {} per statement",
            params.len(),
            MAX_PARAMS
        ));
    }
    let mut out = vec![COM_STMT_EXECUTE];
    out.extend_from_slice(&id.to_le_bytes());
    out.push(0); // no cursor
    out.extend_from_slice(&1u32.to_le_bytes()); // one iteration
    if params.is_empty() {
        return Ok(out);
    }
    let mut nulls = vec![0u8; params.len().div_ceil(8)];
    let mut types = Vec::with_capacity(params.len() * 2);
    let mut data = Vec::new();
    for (i, v) in params.iter().enumerate() {
        match v {
            Value::Null => {
                nulls[i / 8] |= 1 << (i % 8);
                types.extend_from_slice(&[T_NULL, 0]);
            }
            Value::Bool(b) => {
                types.extend_from_slice(&[T_TINY, 0]);
                data.push(u8::from(*b));
            }
            Value::Integer(n) => {
                types.extend_from_slice(&[T_LONGLONG, 0]);
                data.extend_from_slice(&n.to_le_bytes());
            }
            Value::BigInt(b) => {
                if let Some(n) = b.to_i64() {
                    types.extend_from_slice(&[T_LONGLONG, 0]);
                    data.extend_from_slice(&n.to_le_bytes());
                } else if let Ok(n) = b.to_decimal().parse::<u64>() {
                    types.extend_from_slice(&[T_LONGLONG, 0x80]); // unsigned
                    data.extend_from_slice(&n.to_le_bytes());
                } else {
                    types.extend_from_slice(&[T_VAR_STRING, 0]);
                    put_lenenc_bytes(&mut data, b.to_decimal().as_bytes());
                }
            }
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 9.0e18 => {
                types.extend_from_slice(&[T_LONGLONG, 0]);
                data.extend_from_slice(&(*n as i64).to_le_bytes());
            }
            Value::Number(n) if n.is_finite() => {
                types.extend_from_slice(&[T_DOUBLE, 0]);
                data.extend_from_slice(&n.to_le_bytes());
            }
            Value::Number(_) => {
                return Err(format!(
                    "parameter {} is NaN or infinite, which MySQL cannot store",
                    i + 1
                ))
            }
            Value::Str(s) => {
                types.extend_from_slice(&[T_VAR_STRING, 0]);
                put_lenenc_bytes(&mut data, s.as_bytes());
            }
            other => {
                return Err(format!(
                    "parameter {} must be a string, number, boolean or null, got {}",
                    i + 1,
                    other.type_name()
                ))
            }
        }
    }
    out.extend_from_slice(&nulls);
    out.push(1); // the types follow
    out.extend_from_slice(&types);
    out.extend_from_slice(&data);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// handshake and authentication

#[derive(Debug)]
struct Hello {
    version: String,
    caps: u32,
    plugin: String,
    nonce: Vec<u8>,
}

fn parse_hello(p: &[u8]) -> Result<Hello, MyErr> {
    if p.first() == Some(&0xFF) {
        return Err(MyErr::Broken(server_error(p)?));
    }
    let mut c = Cur::new(p, "initial handshake");
    let proto = c.u8()?;
    if proto != 10 {
        return broken(format!(
            "unsupported protocol version {} (this client speaks version 10)",
            proto
        ));
    }
    let version = lossy(c.cstr()?);
    let _connection_id = c.u32()?;
    let mut nonce = c.bytes(8)?.to_vec();
    c.u8()?; // filler
    let mut caps = u32::from(c.u16()?);
    let mut plugin = String::new();
    if c.remaining() > 0 {
        c.u8()?; // character set
        c.u16()?; // status flags
        caps |= u32::from(c.u16()?) << 16;
        let auth_len = usize::from(c.u8()?);
        c.bytes(10)?; // reserved
        if caps & CLIENT_SECURE_CONNECTION != 0 {
            let n = 13.max(auth_len.saturating_sub(8)).min(c.remaining());
            let part2 = c.bytes(n)?;
            nonce.extend_from_slice(part2.strip_suffix(&[0]).unwrap_or(part2));
        }
        if caps & CLIENT_PLUGIN_AUTH != 0 {
            let rest = c.rest();
            plugin = lossy(rest.split(|b| *b == 0).next().unwrap_or(&[]));
        }
    }
    Ok(Hello {
        version,
        caps,
        plugin,
        nonce,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Plugin {
    Native,
    CachingSha2,
}

impl Plugin {
    fn from_name(name: &str) -> Result<Plugin, MyErr> {
        match name {
            "mysql_native_password" => Ok(Plugin::Native),
            "caching_sha2_password" => Ok(Plugin::CachingSha2),
            other => broken(format!(
                "the server wants the authentication plugin '{}', which this client does not support \
                 (it speaks mysql_native_password and caching_sha2_password)",
                other
            )),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Plugin::Native => "mysql_native_password",
            Plugin::CachingSha2 => "caching_sha2_password",
        }
    }
}

/// `SHA1(password) XOR SHA1(nonce + SHA1(SHA1(password)))`; an empty password sends nothing.
fn native_scramble(password: &[u8], nonce: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let stage1 = crate::net_sock::sha1(password);
    let stage2 = crate::net_sock::sha1(&stage1);
    let mut salted = nonce.to_vec();
    salted.extend_from_slice(&stage2);
    let mix = crate::net_sock::sha1(&salted);
    stage1.iter().zip(mix.iter()).map(|(a, b)| a ^ b).collect()
}

/// `SHA256(password) XOR SHA256(SHA256(SHA256(password)) + nonce)`; an empty password sends nothing.
fn caching_sha2_scramble(password: &[u8], nonce: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let stage1 = Sha256::digest(password);
    let stage2 = Sha256::digest(stage1);
    let mut salted = stage2.to_vec();
    salted.extend_from_slice(nonce);
    let mix = Sha256::digest(&salted);
    stage1.iter().zip(mix.iter()).map(|(a, b)| a ^ b).collect()
}

fn scramble(plugin: Plugin, password: &[u8], nonce: &[u8]) -> Vec<u8> {
    match plugin {
        Plugin::Native => native_scramble(password, nonce),
        Plugin::CachingSha2 => caching_sha2_scramble(password, nonce),
    }
}

/// The scramble of the 20 byte nonce, however the server padded it.
fn nonce20(data: &[u8]) -> &[u8] {
    let data = data.strip_suffix(&[0]).unwrap_or(data);
    &data[..data.len().min(20)]
}

fn client_caps(server: u32, cfg: &Config) -> u32 {
    let mut want = CLIENT_LONG_PASSWORD
        | CLIENT_LONG_FLAG
        | CLIENT_TRANSACTIONS
        | CLIENT_PROTOCOL_41
        | CLIENT_SECURE_CONNECTION
        | CLIENT_PLUGIN_AUTH
        | CLIENT_MULTI_RESULTS
        | CLIENT_PS_MULTI_RESULTS
        | CLIENT_DEPRECATE_EOF;
    if !cfg.database.is_empty() {
        want |= CLIENT_CONNECT_WITH_DB;
    }
    let mut caps = want & server;
    if cfg.tls {
        caps |= CLIENT_SSL;
    }
    caps
}

fn ssl_request(caps: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&caps.to_le_bytes());
    p.extend_from_slice(&(MAX_PACKET as u32).to_le_bytes());
    p.push(CHARSET_UTF8MB4);
    p.extend_from_slice(&[0u8; 23]);
    p
}

fn handshake_response(caps: u32, cfg: &Config, plugin: Plugin, auth: &[u8]) -> Vec<u8> {
    let mut p = ssl_request(caps);
    p.extend_from_slice(cfg.user.as_bytes());
    p.push(0);
    // CLIENT_SECURE_CONNECTION: the response is preceded by a one byte length (at most 32 bytes here)
    p.push(auth.len() as u8);
    p.extend_from_slice(auth);
    if caps & CLIENT_CONNECT_WITH_DB != 0 {
        p.extend_from_slice(cfg.database.as_bytes());
        p.push(0);
    }
    if caps & CLIENT_PLUGIN_AUTH != 0 {
        p.extend_from_slice(plugin.name().as_bytes());
        p.push(0);
    }
    p
}

// RSA-OAEP (RFC 8017, SHA-1, empty label) for the caching_sha2_password full authentication without TLS

fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return Err("the RSA public key is not valid base64".to_string()),
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

fn pem_body(pem: &str) -> Result<Vec<u8>, String> {
    let mut inside = false;
    let mut body = String::new();
    for line in pem.lines().map(str::trim) {
        if line.starts_with("-----BEGIN") {
            if !line.contains("PUBLIC KEY") {
                return Err("the server_public_key file does not hold a PEM public key".to_string());
            }
            inside = true;
        } else if line.starts_with("-----END") {
            break;
        } else if inside {
            body.push_str(line);
        }
    }
    if !inside {
        return Err("the RSA public key is not in PEM form".to_string());
    }
    base64_decode(&body)
}

/// One DER element: its tag, its contents and what follows it.
fn der_next(b: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let bad = || "the RSA public key is malformed".to_string();
    let (&tag, rest) = b.split_first().ok_or_else(bad)?;
    let (&l0, rest) = rest.split_first().ok_or_else(bad)?;
    let (len, rest) = if l0 < 0x80 {
        (usize::from(l0), rest)
    } else {
        let n = usize::from(l0 & 0x7F);
        if n == 0 || n > 3 || rest.len() < n {
            return Err(bad());
        }
        (
            rest[..n].iter().fold(0usize, |a, x| a << 8 | usize::from(*x)),
            &rest[n..],
        )
    };
    if len > rest.len() {
        return Err(bad());
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

/// The modulus and exponent bytes of a SubjectPublicKeyInfo or PKCS#1 RSAPublicKey.
fn rsa_public_parts(der: &[u8]) -> Result<(&[u8], &[u8]), String> {
    const RSA_OID: [u8; 11] = [0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    let bad = || "the RSA public key is malformed".to_string();
    let (tag, seq, _) = der_next(der)?;
    if tag != 0x30 {
        return Err(bad());
    }
    let (t1, first, rest) = der_next(seq)?;
    let (n, e_part) = if t1 == 0x30 {
        if !first.starts_with(&RSA_OID) {
            return Err("the public key is not an RSA key".to_string());
        }
        let (t2, bits, _) = der_next(rest)?;
        if t2 != 0x03 || bits.first() != Some(&0) {
            return Err(bad());
        }
        let (t3, inner, _) = der_next(&bits[1..])?;
        if t3 != 0x30 {
            return Err(bad());
        }
        let (tn, n, e_part) = der_next(inner)?;
        if tn != 0x02 {
            return Err(bad());
        }
        (n, e_part)
    } else if t1 == 0x02 {
        (first, rest)
    } else {
        return Err(bad());
    };
    let (te, e, _) = der_next(e_part)?;
    if te != 0x02 {
        return Err(bad());
    }
    Ok((n, e))
}

fn big_from_bytes(b: &[u8]) -> Result<crate::bigint::BigInt, String> {
    if b.is_empty() {
        return Err("the RSA public key is malformed".to_string());
    }
    crate::bigint::BigInt::parse(&format!("0x{}", hex(b)))
}

fn mgf1(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 20);
    let mut counter = 0u32;
    while out.len() < len {
        let mut block = seed.to_vec();
        block.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&crate::net_sock::sha1(&block));
        counter += 1;
    }
    out.truncate(len);
    out
}

/// RSAES-OAEP encryption of `msg` with the PEM public key and the given 20 byte random `seed`.
fn rsa_oaep_encrypt(pem: &str, msg: &[u8], seed: &[u8; 20]) -> Result<Vec<u8>, String> {
    let der = pem_body(pem)?;
    let (n_bytes, e_bytes) = rsa_public_parts(&der)?;
    let n = big_from_bytes(n_bytes)?;
    let e = big_from_bytes(e_bytes)?;
    let bits = n.bit_length();
    if !(512..=8192).contains(&bits) || e.bit_length() > 64 {
        return Err("the server's RSA public key has an unreasonable size".to_string());
    }
    let k = bits.div_ceil(8) as usize;
    if msg.len() + 42 > k {
        return Err("the password is too long for the server's RSA key".to_string());
    }
    let mut db = crate::net_sock::sha1(b"").to_vec();
    db.resize(k - msg.len() - 22, 0);
    db.push(1);
    db.extend_from_slice(msg);
    for (d, m) in db.iter_mut().zip(mgf1(seed, k - 21)) {
        *d ^= m;
    }
    let mut masked_seed = seed.to_vec();
    for (s, m) in masked_seed.iter_mut().zip(mgf1(&db, 20)) {
        *s ^= m;
    }
    let mut em = vec![0u8];
    em.extend_from_slice(&masked_seed);
    em.extend_from_slice(&db);
    let c = big_from_bytes(&em)?.powmod(&e, &n)?;
    let digits = c.to_hex().trim_start_matches("0x").to_string();
    let padded = format!("{}{}", "0".repeat((2 * k).saturating_sub(digits.len())), digits);
    (0..padded.len() / 2)
        .map(|i| u8::from_str_radix(&padded[2 * i..2 * i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

const FULL_AUTH_HELP: &str = "the server asks for full authentication of a caching_sha2_password account, which \
needs a secure channel or the server's RSA public key for the first login: connect with tls=true, give \
server_public_key=<PEM file> (safe) or get_server_public_key=true (the key comes over the unprotected connection), \
use a mysql_native_password account, or log in once over TLS so the server caches the password";

fn read_key_file(path: &str) -> Result<String, MyErr> {
    crate::security::require_file_read().map_err(|e| MyErr::Broken(e.to_string()))?;
    std::fs::read_to_string(path)
        .map_err(|e| MyErr::Broken(format!("cannot read the server_public_key file '{}': {}", path, e)))
}

/// The password for a full authentication without TLS: `password + NUL` XOR the nonce, RSA-OAEP encrypted with
/// the server's public key.
fn rsa_password(wire: &mut Wire, cfg: &Config, nonce: &[u8], dl: Deadline) -> Result<Vec<u8>, MyErr> {
    let pem = if let Some(path) = &cfg.server_public_key {
        read_key_file(path)?
    } else if cfg.get_server_public_key {
        wire.write_packet(&[2], dl)?; // ask for the public key
        let p = wire.read_packet(dl)?;
        match p.first() {
            Some(0x01) => lossy(&p[1..]),
            Some(0xFF) => return Err(MyErr::Broken(server_error(&p)?)),
            _ => return broken("unexpected reply from the server (expected its RSA public key)"),
        }
    } else {
        return broken(FULL_AUTH_HELP);
    };
    if nonce.is_empty() {
        return broken("the server sent no nonce to bind the password to");
    }
    let mut pw = cfg.password.as_bytes().to_vec();
    pw.push(0);
    for (i, b) in pw.iter_mut().enumerate() {
        *b ^= nonce[i % nonce.len()];
    }
    let mut seed = [0u8; 20];
    crate::os_random::fill(&mut seed).map_err(|e| MyErr::Broken(format!("no secure random numbers: {}", e)))?;
    rsa_oaep_encrypt(&pem, &pw, &seed).map_err(MyErr::Broken)
}

/// The authentication exchange after the HandshakeResponse, up to the final OK packet.
fn authenticate(
    wire: &mut Wire,
    cfg: &Config,
    first: Plugin,
    nonce: &[u8],
    secure: bool,
    dl: Deadline,
) -> Result<(), MyErr> {
    let mut plugin = first;
    let mut nonce = nonce20(nonce).to_vec();
    let mut switches = 0;
    loop {
        let p = wire.read_packet(dl)?;
        match p.first() {
            Some(0x00) => return Ok(()),
            Some(0xFF) => return Err(MyErr::Broken(server_error(&p)?)),
            Some(0xFE) => {
                if p.len() == 1 {
                    return broken(
                        "the server asks for the pre-4.1 password hash (mysql_old_password), which is not supported",
                    );
                }
                switches += 1;
                if switches > MAX_AUTH_SWITCHES {
                    return broken("the server keeps switching the authentication plugin");
                }
                let mut c = Cur::new(&p[1..], "authentication switch request");
                plugin = Plugin::from_name(&lossy(c.cstr()?))?;
                nonce = nonce20(c.rest()).to_vec();
                let resp = scramble(plugin, cfg.password.as_bytes(), &nonce);
                wire.write_packet(&resp, dl)?;
            }
            Some(0x01) if plugin == Plugin::CachingSha2 => match p.get(1) {
                Some(3) => {} // fast authentication succeeded: the OK packet follows
                Some(4) if secure => {
                    let mut pw = cfg.password.as_bytes().to_vec();
                    pw.push(0);
                    wire.write_packet(&pw, dl)?;
                }
                Some(4) => {
                    let enc = rsa_password(wire, cfg, &nonce, dl)?;
                    wire.write_packet(&enc, dl)?;
                }
                _ => return broken("unexpected authentication data from the server"),
            },
            _ => return broken("unexpected packet from the server during authentication"),
        }
    }
}

#[cfg(feature = "tls-rustls")]
fn upgrade_tls(stream: Stream, cfg: &Config) -> Result<Stream, MyErr> {
    let Stream::Plain(sock) = stream else {
        return broken("the connection is already encrypted");
    };
    let dup = sock
        .try_clone()
        .map_err(|e| MyErr::Broken(format!("cannot duplicate the socket: {}", e)))?;
    let name = cfg.tls_server_name.as_deref().unwrap_or(&cfg.host);
    let (r, w) = crate::net_rustls::client(sock, name, cfg.tls_ca.as_deref(), "mysql_connect")
        .map_err(|e| MyErr::Broken(e.to_string()))?;
    Ok(Stream::Tls { r, w, sock: dup })
}

#[cfg(not(feature = "tls-rustls"))]
fn upgrade_tls(_stream: Stream, _cfg: &Config) -> Result<Stream, MyErr> {
    broken("this build has no TLS (it was built without the tls-rustls feature)")
}

fn open_socket(cfg: &Config) -> Result<TcpStream, MyErr> {
    let addrs: Vec<_> = (cfg.host.as_str(), cfg.port)
        .to_socket_addrs()
        .map_err(|e| MyErr::Broken(format!("cannot resolve '{}': {}", cfg.host, e)))?
        .collect();
    if addrs.is_empty() {
        return broken(format!("cannot resolve '{}'", cfg.host));
    }
    let mut last = String::new();
    for a in &addrs {
        let r = if cfg.connect_timeout_ms == 0 {
            TcpStream::connect(a)
        } else {
            TcpStream::connect_timeout(a, Duration::from_millis(cfg.connect_timeout_ms))
        };
        match r {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = format!("cannot connect to {}: {}", a, e),
        }
    }
    broken(last)
}

fn handshake(sock: TcpStream, cfg: &Config) -> Result<(Wire, String), MyErr> {
    let dl = deadline_after(cfg.timeout_ms);
    let mut wire = Wire {
        stream: Stream::Plain(sock),
        seq: 0,
        deprecate_eof: false,
    };
    let hello = parse_hello(&wire.read_packet(dl)?)?;
    if hello.caps & CLIENT_PROTOCOL_41 == 0 {
        return broken("the server is too old: it does not speak the 4.1 protocol");
    }
    let caps = client_caps(hello.caps, cfg);
    if cfg.tls {
        if hello.caps & CLIENT_SSL == 0 {
            return broken("the server does not offer TLS (tls=true was requested)");
        }
        wire.write_packet(&ssl_request(caps), dl)?;
        wire.stream = upgrade_tls(std::mem::replace(&mut wire.stream, Stream::Closed), cfg)?;
    }
    wire.deprecate_eof = caps & CLIENT_DEPRECATE_EOF != 0;
    let plugin = match Plugin::from_name(&hello.plugin) {
        Ok(p) => p,
        // an unknown or missing plugin: log in with the native scramble and let the server switch if it must
        Err(_) => Plugin::Native,
    };
    let auth = scramble(plugin, cfg.password.as_bytes(), nonce20(&hello.nonce));
    wire.write_packet(&handshake_response(caps, cfg, plugin, &auth), dl)?;
    authenticate(&mut wire, cfg, plugin, &hello.nonce, cfg.tls, dl)?;
    if !cfg.database.is_empty() && caps & CLIENT_CONNECT_WITH_DB == 0 {
        let mut p = vec![COM_INIT_DB];
        p.extend_from_slice(cfg.database.as_bytes());
        wire.command(&p, dl)?;
        wire.read_ok(dl)?;
    }
    Ok((wire, hello.version))
}

fn connect_with(cfg: &Config) -> Result<MysqlConn, String> {
    cfg.check()?;
    let sock = open_socket(cfg).map_err(|e| e.text().to_string())?;
    let (wire, version) = handshake(sock, cfg).map_err(|e| e.text().to_string())?;
    Ok(MysqlConn {
        wire: Some(wire),
        broken: None,
        timeout_ms: cfg.timeout_ms,
        server_version: version,
    })
}

/// Connect from a `mysql://user:password@host[:3306]/database[?tls=true&...]` URL.
pub fn connect(url: &str) -> Result<MysqlConn, String> {
    let mut cfg = Config::new();
    parse_url(url, &mut cfg)?;
    connect_with(&cfg)
}

// ---------------------------------------------------------------------------------------------------------------
// the connection

/// One open connection. A protocol failure breaks it: later calls fail with the original reason until it is closed.
pub struct MysqlConn {
    wire: Option<Wire>,
    broken: Option<String>,
    timeout_ms: u64,
    server_version: String,
}

fn quote_ident(name: &str) -> Result<String, String> {
    if name.is_empty() || name.as_bytes().contains(&0) {
        return Err("table and column names must be non-empty and free of NUL characters".to_string());
    }
    Ok(format!("`{}`", name.replace('`', "``")))
}

/// How many rows one INSERT of `load` carries: the protocol allows 65535 parameters.
fn rows_per_insert(columns: usize) -> usize {
    (MAX_PARAMS / columns.max(1)).clamp(1, 1000)
}

fn insert_sql(table: &str, names: &[String], rows: usize) -> String {
    let one = format!("({})", vec!["?"; names.len()].join(", "));
    format!(
        "INSERT INTO {} ({}) VALUES {}",
        table,
        names.join(", "),
        vec![one; rows].join(", ")
    )
}

fn column_param(data: &ColumnData, row: usize) -> Value {
    match data {
        ColumnData::Bool(v) => v[row].map_or(Value::Null, Value::Bool),
        ColumnData::Int(v) => v[row].map_or(Value::Null, Value::Integer),
        ColumnData::Double(v) => v[row].map_or(Value::Null, Value::Number),
        ColumnData::Str(v) => v[row].clone().map_or(Value::Null, |s| Value::Str(s.into())),
    }
}

impl MysqlConn {
    /// The server's version string, for example `8.4.0` or `5.5.5-10.11.6-MariaDB`.
    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    /// Run `f` on the wire with this call's deadline; a protocol failure breaks the connection.
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Wire, Deadline) -> Result<T, MyErr>) -> Result<T, String> {
        if let Some(why) = &self.broken {
            return Err(format!(
                "the connection is broken ({}); close it and connect again",
                why
            ));
        }
        let dl = deadline_after(self.timeout_ms);
        let Some(wire) = self.wire.as_mut() else {
            return Err("the connection is closed".to_string());
        };
        match f(wire, dl) {
            Ok(v) => Ok(v),
            Err(MyErr::Server(s)) => Err(s),
            Err(MyErr::Broken(s)) => {
                if let Some(mut w) = self.wire.take() {
                    w.stream.shutdown();
                }
                self.broken = Some(s.clone());
                Err(s)
            }
        }
    }

    fn outcome(&mut self, sql: &str, params: &[Value], keep: bool) -> Result<Outcome, String> {
        if sql.as_bytes().contains(&0) {
            return Err("the SQL contains a NUL character".to_string());
        }
        self.guarded(|w, dl| {
            if params.is_empty() {
                w.query_text(sql, keep, dl)
            } else {
                w.with_stmt(sql, dl, |w, stmt| w.execute(stmt, params, keep, dl))
            }
        })
    }

    /// One statement; `params` fill its `?` placeholders (server-side prepared statement). The rows as an array of
    /// dicts, columns in the order the query names them.
    pub fn query(&mut self, sql: &str, params: &[Value]) -> Result<Value, String> {
        let out = self.outcome(sql, params, true)?;
        if out.sets > 1 {
            return Err(format!(
                "the statement returned {} result sets; this client reads one",
                out.sets
            ));
        }
        Ok(Value::Array(SharedArray::new(out.rows)))
    }

    fn run_exec(&mut self, sql: &str, params: &[Value]) -> Result<OkPacket, String> {
        Ok(self.outcome(sql, params, false)?.last)
    }

    /// One statement; the number of rows it changed.
    pub fn exec(&mut self, sql: &str, params: &[Value]) -> Result<f64, String> {
        Ok(self.run_exec(sql, params)?.affected as f64)
    }

    /// Several statements separated by `;`. Multi-statement mode is switched on for this call only.
    pub fn script(&mut self, sql: &str) -> Result<(), String> {
        if sql.as_bytes().contains(&0) {
            return Err("the SQL contains a NUL character".to_string());
        }
        self.guarded(|w, dl| {
            w.set_multi_statements(true, dl)?;
            let ran = w.query_text(sql, false, dl);
            if let Err(MyErr::Broken(_)) = ran {
                return ran.map(|_| ());
            }
            w.set_multi_statements(false, dl)?;
            ran.map(|_| ())
        })
    }

    /// Check that the server still answers (`COM_PING`).
    pub fn ping(&mut self) -> Result<(), String> {
        self.guarded(|w, dl| {
            w.command(&[COM_PING], dl)?;
            w.read_ok(dl).map(|_| ())
        })
    }

    /// Create `table` from Killer columns (BIGINT, DOUBLE, TINYINT(1) and LONGTEXT columns) and fill it through batched
    /// prepared INSERTs in one transaction; returns the number of rows. The table must not exist yet.
    pub fn load(&mut self, table: &str, columns: &[Column]) -> Result<f64, String> {
        let rows = match columns.first() {
            Some(c) => c.data.len(),
            None => return Err("there are no columns to load".to_string()),
        };
        if columns.len() > MAX_COLUMNS {
            return Err(format!(
                "{} columns given; a table has at most {}",
                columns.len(),
                MAX_COLUMNS
            ));
        }
        if columns.iter().any(|c| c.data.len() != rows) {
            return Err("the columns have different lengths".to_string());
        }
        let table = quote_ident(table)?;
        let names = columns
            .iter()
            .map(|c| quote_ident(&c.name))
            .collect::<Result<Vec<_>, _>>()?;
        let defs: Vec<String> = columns
            .iter()
            .zip(&names)
            .map(|(c, n)| {
                let ty = match c.data {
                    ColumnData::Bool(_) => "TINYINT(1)",
                    ColumnData::Int(_) => "BIGINT",
                    ColumnData::Double(_) => "DOUBLE",
                    ColumnData::Str(_) => "LONGTEXT",
                };
                format!("{} {}", n, ty)
            })
            .collect();
        // DDL commits implicitly in MySQL, so the table is created before the transaction starts
        self.exec(&format!("CREATE TABLE {} ({})", table, defs.join(", ")), &[])?;
        self.exec("START TRANSACTION", &[])?;
        match self.insert_rows(&table, &names, columns, rows) {
            Ok(()) => {
                self.exec("COMMIT", &[])?;
                Ok(rows as f64)
            }
            Err(e) => {
                let _ = self.exec("ROLLBACK", &[]);
                Err(e)
            }
        }
    }

    fn insert_rows(&mut self, table: &str, names: &[String], columns: &[Column], rows: usize) -> Result<(), String> {
        let batch = rows_per_insert(columns.len());
        let params_of = |from: usize, to: usize| -> Vec<Value> {
            (from..to)
                .flat_map(|r| columns.iter().map(move |c| column_param(&c.data, r)))
                .collect()
        };
        let full = rows / batch * batch;
        self.guarded(|w, dl| {
            if full > 0 {
                w.with_stmt(&insert_sql(table, names, batch), dl, |w, stmt| {
                    for from in (0..full).step_by(batch) {
                        w.execute(stmt, &params_of(from, from + batch), false, dl)?;
                    }
                    Ok(())
                })?;
            }
            if full < rows {
                w.with_stmt(&insert_sql(table, names, rows - full), dl, |w, stmt| {
                    w.execute(stmt, &params_of(full, rows), false, dl).map(|_| ())
                })?;
            }
            Ok(())
        })
    }

    /// End the session politely (`COM_QUIT`) and close the socket.
    pub fn close(mut self) {
        if let Some(mut w) = self.wire.take() {
            let _ = w.command(&[COM_QUIT], deadline_after(1000));
            w.stream.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    fn col(ty: u8, flags: u16) -> ColumnDef {
        ColumnDef {
            name: "c".to_string(),
            ty,
            flags,
            charset: 45,
            decimals: 0,
        }
    }

    fn unhex(h: &str) -> Vec<u8> {
        (0..h.len() / 2)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    fn num(v: &Value) -> f64 {
        match v {
            Value::Number(n) => *n,
            other => panic!("not a number: {other:?}"),
        }
    }

    fn text(v: &Value) -> String {
        match v {
            Value::Str(s) => s.to_string(),
            other => panic!("not a string: {other:?}"),
        }
    }

    /// A connected loopback pair: (client wire, server socket).
    fn pair() -> (Wire, TcpStream) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (server, _) = l.accept().unwrap();
        let wire = Wire {
            stream: Stream::Plain(client),
            seq: 0,
            deprecate_eof: true,
        };
        (wire, server)
    }

    // Expected values below were derived independently with Python's hashlib (SHA-1 / SHA-256), not with this code.
    #[test]
    fn native_password_scramble_matches_hashlib() {
        let nonce = b"abcdefghijklmnopqrst";
        assert_eq!(
            hex(&native_scramble(b"secret", nonce)),
            "8817c50fa779daef010ee7577825b0847df9842e"
        );
        let nonce: Vec<u8> = (1..=20).collect();
        assert_eq!(
            hex(&native_scramble(b"p@ss w:rd/1", &nonce)),
            "dc07247e21f82a78d78a4df771a89539e3724c04"
        );
        assert!(native_scramble(b"", &nonce).is_empty());
    }

    #[test]
    fn caching_sha2_scramble_matches_hashlib() {
        let nonce = b"abcdefghijklmnopqrst";
        assert_eq!(
            hex(&caching_sha2_scramble(b"secret", nonce)),
            "c76e2898612a4cf042c77fa8c4702c4c64c0c2c557c53c4d75595aaa6abae809"
        );
        let nonce: Vec<u8> = (1..=20).collect();
        assert_eq!(
            hex(&caching_sha2_scramble(b"p@ss w:rd/1", &nonce)),
            "d6396e470afa4a0f62d9e35ad0feca7ecdc42c65bf17fa6b1b8d8fe1a0dd088d"
        );
        assert!(caching_sha2_scramble(b"", &nonce).is_empty());
    }

    #[test]
    fn sha1_matches_the_rfc_3174_vectors() {
        let h = |d: &[u8]| hex(&crate::net_sock::sha1(d));
        assert_eq!(h(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            h(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn a_nonce_is_cut_to_twenty_bytes_without_its_terminator() {
        let mut n = vec![7u8; 20];
        n.push(0);
        assert_eq!(nonce20(&n), &[7u8; 20][..]);
        assert_eq!(nonce20(&[1, 2, 3]), &[1, 2, 3][..]);
    }

    #[test]
    fn length_encoded_integers_round_trip_and_hostile_prefixes_fail() {
        for n in [0u64, 250, 251, 0xFFFF, 0x1_0000, 0xFF_FFFF, 0x100_0000, u64::MAX] {
            let mut b = Vec::new();
            put_lenenc_int(&mut b, n);
            assert_eq!(Cur::new(&b, "t").lenenc().unwrap(), n, "{n}");
        }
        assert_eq!(Cur::new(&[0xFB], "t").lenenc_or_null().unwrap(), None);
        assert!(Cur::new(&[0xFB], "t").lenenc().is_err());
        assert!(Cur::new(&[0xFF, 1, 2], "t").lenenc_or_null().is_err());
        assert!(Cur::new(&[0xFC, 1], "t").lenenc().is_err(), "truncated");
        // a string claiming more bytes than the packet holds
        assert!(Cur::new(&[200, 1, 2], "t").lenenc_bytes().is_err());
        assert!(Cur::new(&[0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], "t")
            .lenenc_bytes()
            .is_err());
    }

    #[test]
    fn error_packets_show_code_state_and_message() {
        let mut p = vec![0xFF, 0x7A, 0x04];
        p.extend_from_slice(b"#42S02Table 'x.y' doesn't exist");
        assert_eq!(
            server_error(&p).unwrap(),
            "ERROR 1146 (42S02): Table 'x.y' doesn't exist"
        );
        // before the capabilities are negotiated the SQLSTATE marker is missing
        let mut p = vec![0xFF, 0x15, 0x04];
        p.extend_from_slice(b"Too many connections");
        assert_eq!(server_error(&p).unwrap(), "ERROR 1045: Too many connections");
        assert!(server_error(&[0xFF, 1]).is_err());
    }

    fn hello_bytes(version: &str, caps: u32, plugin: &str, nonce: &[u8; 20]) -> Vec<u8> {
        let mut p = vec![10];
        p.extend_from_slice(version.as_bytes());
        p.push(0);
        p.extend_from_slice(&7u32.to_le_bytes());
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
        p
    }

    #[test]
    fn the_initial_handshake_is_parsed() {
        let nonce: [u8; 20] = std::array::from_fn(|i| i as u8 + 1);
        let caps = CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION | CLIENT_PLUGIN_AUTH | CLIENT_SSL;
        let h = parse_hello(&hello_bytes("8.4.0", caps, "caching_sha2_password", &nonce)).unwrap();
        assert_eq!(h.version, "8.4.0");
        assert_eq!(h.caps, caps);
        assert_eq!(h.plugin, "caching_sha2_password");
        assert_eq!(h.nonce, nonce.to_vec());
    }

    #[test]
    fn a_hostile_or_truncated_handshake_is_an_error() {
        let nonce = [9u8; 20];
        let good = hello_bytes(
            "8.0.0",
            CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION | CLIENT_PLUGIN_AUTH,
            "x",
            &nonce,
        );
        for cut in 0..good.len() - 4 {
            // every prefix either parses (the plugin part is optional) or fails cleanly, never panics
            let _ = parse_hello(&good[..cut]);
        }
        assert!(parse_hello(&good[..10]).is_err());
        let mut v9 = good.clone();
        v9[0] = 9;
        assert!(parse_hello(&v9).unwrap_err().text().contains("protocol version 9"));
        let mut err = vec![0xFF, 0x10, 0x04];
        err.extend_from_slice(b"Host 'h' is not allowed to connect to this MySQL server");
        assert!(parse_hello(&err).unwrap_err().text().contains("not allowed"));
        assert!(parse_hello(&[]).is_err());
    }

    #[test]
    fn the_handshake_response_has_the_documented_layout() {
        let mut cfg = Config::new();
        cfg.user = "bob".to_string();
        cfg.database = "shop".to_string();
        let caps = CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION | CLIENT_PLUGIN_AUTH | CLIENT_CONNECT_WITH_DB;
        let p = handshake_response(caps, &cfg, Plugin::Native, &[0xAA, 0xBB]);
        let mut want = caps.to_le_bytes().to_vec();
        want.extend_from_slice(&(MAX_PACKET as u32).to_le_bytes());
        want.push(45);
        want.extend_from_slice(&[0u8; 23]);
        want.extend_from_slice(b"bob\0\x02\xAA\xBBshop\0mysql_native_password\0");
        assert_eq!(p, want);
        assert_eq!(ssl_request(caps).len(), 32);
    }

    #[test]
    fn client_capabilities_follow_the_server_and_the_options() {
        let mut cfg = Config::new();
        let all = u32::MAX;
        let caps = client_caps(all, &cfg);
        assert_eq!(caps & CLIENT_CONNECT_WITH_DB, 0, "no database, no flag");
        assert_ne!(caps & CLIENT_DEPRECATE_EOF, 0);
        assert_eq!(client_caps(all & !CLIENT_DEPRECATE_EOF, &cfg) & CLIENT_DEPRECATE_EOF, 0);
        cfg.database = "d".to_string();
        assert_ne!(client_caps(all, &cfg) & CLIENT_CONNECT_WITH_DB, 0);
        assert_eq!(client_caps(all, &cfg) & CLIENT_SSL, 0);
        cfg.tls = true;
        assert_ne!(client_caps(all, &cfg) & CLIENT_SSL, 0);
        // LOCAL INFILE, multi-statements and connect attributes are never offered
        assert_eq!(client_caps(all, &cfg) & ((1 << 7) | (1 << 16) | (1 << 20)), 0);
    }

    #[test]
    fn execute_packets_have_the_documented_bytes() {
        let p = encode_execute(
            0x0102_0304,
            &[
                Value::Number(7.0),
                Value::Null,
                s("hi"),
                Value::Bool(true),
                Value::Number(2.5),
                Value::Integer(-1),
            ],
        )
        .unwrap();
        let mut want = vec![0x17, 4, 3, 2, 1, 0, 1, 0, 0, 0];
        want.push(0b0000_0010); // the NULL bitmap: parameter 2 is NULL
        want.push(1); // new parameter types follow
        want.extend_from_slice(&[8, 0, 6, 0, 253, 0, 1, 0, 5, 0, 8, 0]);
        want.extend_from_slice(&7i64.to_le_bytes());
        want.extend_from_slice(&[2, b'h', b'i', 1]);
        want.extend_from_slice(&2.5f64.to_le_bytes());
        want.extend_from_slice(&(-1i64).to_le_bytes());
        assert_eq!(p, want);
        assert_eq!(
            encode_execute(5, &[]).unwrap(),
            vec![0x17, 5, 0, 0, 0, 0, 1, 0, 0, 0],
            "no parameters, no bitmap"
        );
    }

    #[test]
    fn nine_parameters_need_a_two_byte_null_bitmap_and_bad_ones_are_refused() {
        let params: Vec<Value> = (0..9).map(|_| Value::Null).collect();
        let p = encode_execute(1, &params).unwrap();
        assert_eq!(&p[10..12], &[0xFF, 0x01]);
        assert!(encode_execute(1, &[Value::Number(f64::NAN)])
            .unwrap_err()
            .contains("parameter 1"));
        assert!(encode_execute(1, &[Value::Number(f64::INFINITY)]).is_err());
        let list = Value::Array(SharedArray::new(vec![]));
        assert!(encode_execute(1, &[Value::Null, list])
            .unwrap_err()
            .contains("parameter 2"));
        let many = vec![Value::Null; MAX_PARAMS + 1];
        assert!(encode_execute(1, &many).is_err());
    }

    #[test]
    fn text_values_are_converted_by_column_type() {
        let t = |ty: u8, flags: u16, b: &[u8]| text_value(&col(ty, flags), b);
        assert_eq!(num(&t(T_LONG, 0, b"-42")), -42.0);
        assert_eq!(
            num(&t(T_LONGLONG, UNSIGNED_FLAG, b"9007199254740992")),
            9007199254740992.0
        );
        let big = t(T_LONGLONG, UNSIGNED_FLAG, b"18446744073709551615");
        assert!(matches!(big, Value::BigInt(_)));
        assert_eq!(big.to_string(), "18446744073709551615");
        assert_eq!(num(&t(T_DOUBLE, 0, b"1.5e3")), 1500.0);
        assert_eq!(num(&t(T_NEWDECIMAL, 0, b"12345.6789")), 12345.6789);
        assert_eq!(
            text(&t(T_NEWDECIMAL, 0, b"1234567890123.123456")),
            "1234567890123.123456"
        );
        let wide = t(T_NEWDECIMAL, 0, b"123456789012345678901234567890");
        assert!(
            matches!(wide, Value::BigInt(_)),
            "a long whole DECIMAL keeps every digit"
        );
        assert_eq!(wide.to_string(), "123456789012345678901234567890");
        assert_eq!(num(&t(T_BIT, 0, &[0x15])), 21.0);
        assert_eq!(text(&t(T_DATE, 0, b"2024-05-01")), "2024-05-01");
        assert_eq!(text(&t(T_VAR_STRING, 0, "Zoë ☃".as_bytes())), "Zoë ☃");
        // a binary column with bytes that are not UTF-8 comes back as hex digits
        let mut bin = col(252, 0);
        bin.charset = CHARSET_BINARY;
        assert_eq!(text(&text_value(&bin, &[0xFF, 0x00, 0x10])), "ff0010");
        assert_eq!(text(&text_value(&bin, b"plain")), "plain");
        // a number column holding text it cannot parse stays text instead of failing
        assert_eq!(text(&t(T_LONG, 0, b"abc")), "abc");
        assert_eq!(text(&t(T_DOUBLE, 0, b"inf")), "inf");
    }

    #[test]
    fn text_rows_handle_nulls_and_reject_malformed_rows() {
        let defs = [col(T_LONG, 0), col(T_VAR_STRING, 0), col(T_VAR_STRING, 0)];
        let row = [1, b'7', 0xFB, 2, b'o', b'k'];
        let v = decode_text_row(&row, &defs).unwrap();
        assert_eq!(num(&v[0]), 7.0);
        assert!(matches!(v[1], Value::Null));
        assert_eq!(text(&v[2]), "ok");
        assert!(decode_text_row(&row[..5], &defs).is_err(), "truncated");
        let mut long = row.to_vec();
        long.push(0);
        assert!(decode_text_row(&long, &defs).is_err(), "trailing bytes");
        assert!(decode_text_row(&[0xFF], &defs[..1]).is_err());
    }

    #[test]
    fn binary_rows_decode_the_common_types() {
        let defs = [
            col(T_TINY, 0),
            col(T_TINY, UNSIGNED_FLAG),
            col(T_LONGLONG, UNSIGNED_FLAG),
            col(T_DOUBLE, 0),
            col(T_FLOAT, 0),
            col(T_VAR_STRING, 0),
            col(T_NULL, 0),
            col(T_DATETIME, 0),
            col(T_TIME, 0),
            col(T_DATE, 0),
            col(T_NEWDECIMAL, 0),
        ];
        let mut row = vec![0u8, 0b1000_0000, 0b0000_0001]; // header; NULL bitmap: columns 5 and 6 (bits 7 and 8) are NULL
        row.push(0xFF); // TINY -1
        row.push(0xFF); // TINY unsigned 255
        row.extend_from_slice(&u64::MAX.to_le_bytes());
        row.extend_from_slice(&0.25f64.to_le_bytes());
        row.extend_from_slice(&1.1f32.to_le_bytes());
        row.extend_from_slice(&[11, 0xE8, 0x07, 5, 1, 12, 30, 0, 0x90, 0xD0, 0x03, 0]); // 2024-05-01 12:30:00.250000
        row.extend_from_slice(&[12, 1, 2, 0, 0, 0, 10, 11, 12, 1, 0, 0, 0]); // -(2 days 10:11:12.000001)
        row.extend_from_slice(&[4, 0xE8, 0x07, 5, 1]);
        row.extend_from_slice(&[8, b'1', b'2', b'3', b'.', b'4', b'5', b'6', b'7']);
        let v = decode_binary_row(&row, &defs).unwrap();
        assert_eq!(num(&v[0]), -1.0);
        assert_eq!(num(&v[1]), 255.0);
        assert!(matches!(v[2], Value::BigInt(_)), "beyond 2^53 is an exact big integer");
        assert_eq!(v[2].to_string(), "18446744073709551615");
        assert_eq!(num(&v[3]), 0.25);
        assert_eq!(
            num(&v[4]),
            1.1,
            "a FLOAT is shown as the shortest decimal, not 1.100000023841858"
        );
        assert!(matches!(v[5], Value::Null));
        assert!(matches!(v[6], Value::Null));
        assert_eq!(text(&v[7]), "2024-05-01 12:30:00.250000");
        assert_eq!(text(&v[8]), "-58:11:12.000001");
        assert_eq!(text(&v[9]), "2024-05-01");
        assert_eq!(num(&v[10]), 123.4567);
    }

    #[test]
    fn temporal_precision_follows_the_column_like_the_text_protocol() {
        let mut dt = col(T_DATETIME, 0);
        dt.decimals = 3;
        let with_micro = [11, 0xE8, 0x07, 5, 1, 12, 30, 0, 0x90, 0xD0, 0x03, 0];
        let without = [7, 0xE8, 0x07, 5, 1, 12, 30, 0];
        let one = |bytes: &[u8], c: &ColumnDef| text(&binary_datetime(&mut Cur::new(bytes, "t"), c).unwrap());
        assert_eq!(one(&with_micro, &dt), "2024-05-01 12:30:00.250");
        assert_eq!(
            one(&without, &dt),
            "2024-05-01 12:30:00.000",
            "a zero fraction keeps its digits"
        );
        assert_eq!(one(&without, &col(T_DATETIME, 0)), "2024-05-01 12:30:00");
        assert_eq!(one(&[0], &dt), "0000-00-00 00:00:00.000");
        let mut tm = col(T_TIME, 0);
        tm.decimals = 2;
        let t = |bytes: &[u8]| text(&binary_time(&mut Cur::new(bytes, "t"), &tm).unwrap());
        assert_eq!(t(&[12, 0, 0, 0, 0, 0, 1, 2, 3, 0x50, 0x34, 0x03, 0]), "01:02:03.21");
        assert_eq!(t(&[0]), "00:00:00.00");
    }

    #[test]
    fn binary_rows_reject_truncation_and_bad_headers() {
        let defs = [col(T_LONGLONG, 0), col(T_VAR_STRING, 0)];
        let mut ok = vec![0u8, 0];
        ok.extend_from_slice(&5i64.to_le_bytes());
        ok.extend_from_slice(&[2, b'h', b'i']);
        assert!(decode_binary_row(&ok, &defs).is_ok());
        for cut in 0..ok.len() {
            assert!(decode_binary_row(&ok[..cut], &defs).is_err(), "cut at {cut}");
        }
        let mut bad = ok.clone();
        bad[0] = 1;
        assert!(decode_binary_row(&bad, &defs).is_err());
        ok.push(0);
        assert!(decode_binary_row(&ok, &defs).is_err(), "trailing bytes");
        // a date with an impossible length
        assert!(decode_binary_row(&[0, 0, 5, 1, 2, 3, 4, 5], &[col(T_DATETIME, 0)]).is_err());
        assert!(decode_binary_row(&[0, 0, 9], &[col(T_TIME, 0)]).is_err());
    }

    #[test]
    fn urls_are_parsed_and_never_echo_the_password() {
        let mut cfg = Config::new();
        parse_url(
            "mysql://al%40ice:p%3Ass%2Fw@db.example:3307/my%20db?tls=true&tls_ca=%2Fca.pem&connect_timeout=5&get_server_public_key=1",
            &mut cfg,
        )
        .unwrap();
        assert_eq!(
            (cfg.user.as_str(), cfg.password.as_str(), cfg.host.as_str(), cfg.port),
            ("al@ice", "p:ss/w", "db.example", 3307)
        );
        assert_eq!(cfg.database, "my db");
        assert!(cfg.tls && cfg.get_server_public_key);
        assert_eq!(cfg.tls_ca.as_deref(), Some("/ca.pem"));
        assert_eq!(cfg.connect_timeout_ms, 5000);

        let mut d = Config::new();
        parse_url("mariadb://u@[::1]/", &mut d).unwrap();
        assert_eq!((d.host.as_str(), d.port, d.database.as_str()), ("::1", 3306, ""));

        let e = parse_url("mysql://user:secret99/db", &mut Config::new()).unwrap_err();
        assert!(!e.contains("secret99"), "{e}");
        let e = parse_url("mysql://u:p@h:notaport/db", &mut Config::new()).unwrap_err();
        assert!(e.contains("port"), "{e}");
        assert!(parse_url("postgres://u@h/db", &mut Config::new()).is_err());
        assert!(parse_url("mysql://u@h/db?bogus=1", &mut Config::new())
            .unwrap_err()
            .contains("bogus"));
        assert!(parse_url("mysql://u%zz@h/db", &mut Config::new()).is_err());
        assert!(parse_url("mysql://u@h/db?tls=maybe", &mut Config::new()).is_err());
        let mut nul = Config::new();
        parse_url("mysql://u%00x@h/db", &mut nul).unwrap();
        assert!(nul.check().unwrap_err().contains("NUL"));
    }

    #[test]
    fn identifiers_are_quoted_with_backticks_and_escaped() {
        assert_eq!(quote_ident("a`b").unwrap(), "`a``b`");
        assert_eq!(quote_ident("my table").unwrap(), "`my table`");
        assert!(quote_ident("").is_err());
        assert!(quote_ident("a\0b").is_err());
        assert_eq!(
            insert_sql("`t`", &["`a`".to_string(), "`b`".to_string()], 2),
            "INSERT INTO `t` (`a`, `b`) VALUES (?, ?), (?, ?)"
        );
        assert_eq!(rows_per_insert(3), 1000);
        assert_eq!(rows_per_insert(100), 655);
        assert_eq!(rows_per_insert(70_000), 1);
    }

    #[test]
    fn long_packets_are_split_at_16_mib_and_rejoined() {
        let (mut wire, mut server) = pair();
        let big = vec![0x5Au8; FRAGMENT + 10];
        let sender = std::thread::spawn(move || {
            wire.write_packet(&big, None).unwrap();
            wire.write_packet(&vec![1u8; FRAGMENT], None).unwrap(); // exactly one full fragment: an empty one follows
            wire.seq
        });
        let mut got = Vec::new();
        let mut buf = vec![0u8; 1 << 20];
        let want = (4 + FRAGMENT) + (4 + 10) + (4 + FRAGMENT) + 4;
        while got.len() < want {
            let n = server.read(&mut buf).unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(&got[..4], &[0xFF, 0xFF, 0xFF, 0]);
        let second = 4 + FRAGMENT;
        assert_eq!(&got[second..second + 4], &[10, 0, 0, 1]);
        let third = second + 4 + 10;
        assert_eq!(&got[third..third + 4], &[0xFF, 0xFF, 0xFF, 2]);
        let fourth = third + 4 + FRAGMENT;
        assert_eq!(&got[fourth..], &[0, 0, 0, 3], "the empty closing fragment");
        assert_eq!(sender.join().unwrap(), 4);
    }

    #[test]
    fn fragments_are_joined_and_the_sequence_is_checked() {
        let (mut wire, mut server) = pair();
        let mut bytes = vec![0xFF, 0xFF, 0xFF, 0];
        bytes.extend(vec![7u8; FRAGMENT]);
        bytes.extend_from_slice(&[3, 0, 0, 1, 1, 2, 3]);
        // ~16 MiB is far larger than a loopback send buffer, so write it on another thread: on the main
        // thread write_all would block until the reader drains it, and nothing is reading yet (hangs on
        // Linux/macOS, where the buffer is smaller than on Windows). The wrong-sequence packet follows on
        // the same stream so the second read_packet sees it in order.
        let writer = std::thread::spawn(move || {
            server.write_all(&bytes).unwrap();
            server.write_all(&[1, 0, 0, 5, 42]).unwrap();
            server // keep the socket open until both reads are done
        });
        let p = wire.read_packet(None).unwrap();
        assert_eq!(p.len(), FRAGMENT + 3);
        assert_eq!(&p[FRAGMENT..], &[1, 2, 3]);
        assert_eq!(wire.seq, 2);

        // the same packet with the wrong sequence number
        wire.seq = 0;
        let e = wire.read_packet(None).unwrap_err();
        assert!(e.text().contains("sequence number 5 where 0"), "{}", e.text());
        let _server = writer.join().unwrap();
    }

    #[test]
    fn truncated_and_oversized_packets_are_errors() {
        let (mut wire, mut server) = pair();
        server.write_all(&[10, 0, 0, 0, 1, 2]).unwrap();
        drop(server);
        let e = wire
            .read_packet(Some(Instant::now() + Duration::from_secs(5)))
            .unwrap_err();
        assert!(e.text().contains("middle of a packet"), "{}", e.text());

        // 5 full fragments claim more than MAX_PACKET before the data even arrives
        let (mut wire, mut server) = pair();
        let sender = std::thread::spawn(move || {
            for seq in 0..5u8 {
                if server.write_all(&[0xFF, 0xFF, 0xFF, seq]).is_err() {
                    return;
                }
                if server.write_all(&vec![0u8; FRAGMENT]).is_err() {
                    return;
                }
            }
        });
        let e = wire
            .read_packet(Some(Instant::now() + Duration::from_secs(60)))
            .unwrap_err();
        assert!(e.text().contains("more than"), "{}", e.text());
        drop(wire);
        let _ = sender.join();

        let (mut wire, server) = pair();
        drop(server);
        assert!(wire.read_packet(None).unwrap_err().text().contains("closed"));
    }

    #[test]
    fn a_silent_server_times_out() {
        let (mut wire, _server) = pair();
        let t = Instant::now();
        let e = wire
            .read_packet(Some(Instant::now() + Duration::from_millis(150)))
            .unwrap_err();
        assert!(e.text().contains("timed out"), "{}", e.text());
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_trickling_server_cannot_stretch_the_deadline() {
        let (mut wire, mut server) = pair();
        let feeder = std::thread::spawn(move || {
            // a header announcing 255 bytes, then one byte every 20 ms
            if server.write_all(&[255, 0, 0, 0]).is_err() {
                return;
            }
            for _ in 0..200 {
                if server.write_all(&[9]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let t = Instant::now();
        let e = wire
            .read_packet(Some(Instant::now() + Duration::from_millis(300)))
            .unwrap_err();
        assert!(e.text().contains("timed out"), "{}", e.text());
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        drop(wire);
        let _ = feeder.join();
    }

    // A 1024-bit key made with `openssl genrsa` only for this test (the private exponent is here to decrypt).
    const TEST_N: &str = "d7d96293f25547f9c800a54d1bb84d0d98a91821cdfeb23e72d1876feeefc9d170545332b5540c95c6dd8d888c8789c5da6a4ad16b47c2ba3edacb12751813a15ff27a100af63729fdabb8bf45ca6adce60c47c0d0896c0965603bbb0e2f97fa55781c5e9c70f9918367b2bd107cbdc4864d584b40f8126390ef90da8e57723b";
    const TEST_D: &str = "a6f76238bd40d8bf4fc5a8188073cd2ed2432306ab38f49a37e8fa924c4ab25bcf3f7b680339f3ce3c198f6cebffc0440b1323b2e1008e91d1231fe8b4291eacce09a48f402e98c4535ccfc023e3280952dfd56cd9393c0a0a015bbd43f759d7b49e9ba8286b7088d39e4673e87cee447f11f2c5fcacfc21229984adb869ecb1";
    const TEST_PUB: &str = "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDX2WKT8lVH+cgApU0buE0NmKkY\nIc3+sj5y0Ydv7u/J0XBUUzK1VAyVxt2NiIyHicXaakrRa0fCuj7ayxJ1GBOhX/J6\nEAr2Nyn9q7i/Rcpq3OYMR8DQiWwJZWA7uw4vl/pVeBxenHD5kYNnsr0QfL3Ehk1Y\nS0D4EmOQ75DajldyOwIDAQAB\n-----END PUBLIC KEY-----\n";

    /// RSAES-OAEP decoding written from RFC 8017 section 7.1.2, separately from the encryptor.
    fn oaep_decrypt(ct: &[u8]) -> Vec<u8> {
        use crate::bigint::BigInt;
        let n = BigInt::parse(&format!("0x{TEST_N}")).unwrap();
        let d = BigInt::parse(&format!("0x{TEST_D}")).unwrap();
        let m = BigInt::parse(&format!("0x{}", hex(ct)))
            .unwrap()
            .powmod(&d, &n)
            .unwrap();
        let digits = m.to_hex().trim_start_matches("0x").to_string();
        let em = unhex(&format!("{}{}", "0".repeat(256 - digits.len()), digits));
        assert_eq!(em.len(), 128);
        assert_eq!(em[0], 0);
        let mgf = |seed: &[u8], len: usize| -> Vec<u8> {
            let mut out = Vec::new();
            let mut c = 0u32;
            while out.len() < len {
                let mut b = seed.to_vec();
                b.extend_from_slice(&c.to_be_bytes());
                out.extend_from_slice(&crate::net_sock::sha1(&b));
                c += 1;
            }
            out.truncate(len);
            out
        };
        let (masked_seed, masked_db) = (&em[1..21], &em[21..]);
        let seed: Vec<u8> = masked_seed.iter().zip(mgf(masked_db, 20)).map(|(a, b)| a ^ b).collect();
        let db: Vec<u8> = masked_db.iter().zip(mgf(&seed, 107)).map(|(a, b)| a ^ b).collect();
        assert_eq!(&db[..20], &crate::net_sock::sha1(b"")[..], "label hash");
        let one = db[20..].iter().position(|b| *b == 1).unwrap();
        assert!(db[20..20 + one].iter().all(|b| *b == 0));
        db[21 + one..].to_vec()
    }

    #[test]
    fn rsa_oaep_encryption_round_trips_and_is_randomised_by_the_seed() {
        let msg = b"pass word\0";
        let a = rsa_oaep_encrypt(TEST_PUB, msg, &[1u8; 20]).unwrap();
        let b = rsa_oaep_encrypt(TEST_PUB, msg, &[2u8; 20]).unwrap();
        assert_eq!(a.len(), 128);
        assert_ne!(a, b);
        assert_eq!(oaep_decrypt(&a), msg);
        assert_eq!(oaep_decrypt(&b), msg);
        let longest = vec![0xAB; 128 - 42];
        assert_eq!(
            oaep_decrypt(&rsa_oaep_encrypt(TEST_PUB, &longest, &[3u8; 20]).unwrap()),
            longest
        );
        assert!(rsa_oaep_encrypt(TEST_PUB, &[0u8; 128 - 41], &[3u8; 20])
            .unwrap_err()
            .contains("too long"));
    }

    #[test]
    fn malformed_public_keys_are_errors() {
        let seed = [0u8; 20];
        for bad in [
            "",
            "not a key",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            "-----BEGIN PUBLIC KEY-----\n!!!!\n-----END PUBLIC KEY-----\n",
            "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n",
            "-----BEGIN PUBLIC KEY-----\nMIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDX\n-----END PUBLIC KEY-----\n",
        ] {
            assert!(rsa_oaep_encrypt(bad, b"x", &seed).is_err(), "{bad:?}");
        }
        // every prefix of a good key must fail cleanly or work, never panic
        let body: String = TEST_PUB.lines().filter(|l| !l.starts_with("-----")).collect();
        for cut in 0..body.len() {
            let pem = format!(
                "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
                &body[..cut]
            );
            let _ = rsa_oaep_encrypt(&pem, b"x", &seed);
        }
    }
}
