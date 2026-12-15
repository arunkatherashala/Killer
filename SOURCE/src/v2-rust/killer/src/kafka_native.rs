//! A small Apache Kafka client over the real binary protocol, on `std::net` with no new crates.
//!
//! ```killer
//! k = kafka_connect("127.0.0.1:9092")                      # bootstrap list: "host:port,host:port"
//! kafka_topics(k)                                          # [{name, partitions, internal}]
//! base = kafka_produce(k, "events", 0, ["a", {"key": "k1", "value": "b", "headers": {"src": "demo"}}])
//! for m in kafka_fetch(k, "events", 0, base, 1048576) { println(m["offset"], m["key"], m["value"]) }
//! kafka_offsets(k, "events", 0)                            # {"earliest": 0, "latest": 2}
//! kafka_close(k)
//! ```
//!
//! What it speaks: ApiVersions v0, Metadata v4, Produce v3 (record batches, magic 2, CRC-32C, no compression),
//! Fetch v4 and ListOffsets v1, all with the classic non-flexible encoding. Kafka 4.0 (KIP-896) removed Produce
//! v0-v2, Fetch v0-v3 and ListOffsets v0 and keeps these, and brokers from 0.11 on understand them. The broker's
//! ApiVersions reply is checked and a broker that does not offer them is an error that says what it does offer. One
//! connection to the bootstrap server finds the partition leader through Metadata, then Produce, Fetch and
//! ListOffsets go to that leader (the host and port the broker ADVERTISES, so the client must be able to reach
//! them).
//!
//! * `kafka_connect(bootstrap[, opts])`: `host[:port]` (9092) entries separated by commas; a `PLAINTEXT://` prefix is
//!   accepted, `SSL://` and `SASL_*://` are refused. `opts`: `acks` (1, or -1 / "all"; default 1), `timeout_ms`
//!   (30000, the deadline for one whole call including retries), `connect_timeout_ms` (10000), `produce_timeout_ms`
//!   (the broker-side wait for acks, 10000), `max_wait_ms` (how long a fetch waits for data on an empty
//!   partition, 500), `client_id` ("killer") and `auto_create` (false: let the broker create a missing topic).
//! * `kafka_topics(h)`: array of `{"name", "partitions", "internal"}`, sorted by name.
//! * `kafka_produce(h, topic, partition, messages)`: `messages` is an array of strings or dicts with `key`, `value`,
//!   `headers` (a dict) and `timestamp` (ms); keys and values are strings or numbers (a null value is a
//!   tombstone). All of them go in one record batch. Returns the offset of the first message.
//! * `kafka_fetch(h, topic, partition, offset, max_bytes)`: array of `{"offset", "timestamp", "key", "value",
//!   "headers"}` from `offset` on (empty when there is nothing yet; `max_bytes` is 1 to 64 MiB, default 1 MiB).
//!   Keys and values are strings (UTF-8, invalid bytes replaced) or null; a header with the same name twice keeps
//!   the last. Transaction markers are skipped; records of aborted transactions are NOT filtered
//!   (`isolation.level` is read_uncommitted, like the Java consumer's default).
//! * `kafka_offsets(h, topic, partition)`: `{"earliest": n, "latest": n}`.
//! * Not supported: consumer groups (so no commits or rebalancing: you pass the offset), transactions and
//!   idempotent producing, SASL and TLS (use a plaintext listener or a tunnel), the legacy message formats before
//!   Kafka 0.11 (magic 0/1) and fetched batches that are compressed (gzip, snappy, lz4, zstd): they are an error
//!   that names the codec. Produce never compresses.
//! * Everything length-prefixed from the broker is bounds-checked: a response frame is at most 128 MiB, arrays and
//!   strings cannot claim more bytes than the frame holds, and a record batch's CRC-32C is verified. A protocol
//!   error closes that broker connection (the next call reconnects). Every call needs the network capability.
//!   Handles are per thread.

use crate::error::VmError;
use crate::value::{SharedArray, SharedDict, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const NAMES: &[&str] = &[
    "kafka_connect",
    "kafka_topics",
    "kafka_produce",
    "kafka_fetch",
    "kafka_offsets",
    "kafka_close",
];

/// Largest response frame accepted.
pub const MAX_FRAME: usize = 128 << 20;
/// Largest `max_bytes` for a fetch.
const MAX_FETCH_BYTES: usize = 64 << 20;
/// Most messages, and most payload bytes, of one produce call.
const MAX_MESSAGES: usize = 1 << 20;
const MAX_PRODUCE_BYTES: usize = 64 << 20;

const API_PRODUCE: i16 = 0;
const API_FETCH: i16 = 1;
const API_LIST_OFFSETS: i16 = 2;
const API_METADATA: i16 = 3;
const API_VERSIONS: i16 = 18;

const V_PRODUCE: i16 = 3;
const V_FETCH: i16 = 4;
const V_LIST_OFFSETS: i16 = 1;
const V_METADATA: i16 = 4;
const V_API_VERSIONS: i16 = 0;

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
// primitives: CRC-32C, varints, big-endian reader and writer

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32C (Castagnoli), the checksum of a record batch.
pub fn crc32c(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c = CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// Zigzag varint of a 32-bit value (the `varint` of the record format).
pub fn put_varint(out: &mut Vec<u8>, v: i32) {
    put_varlong(out, i64::from(v));
}

/// Zigzag varint of a 64-bit value.
pub fn put_varlong(out: &mut Vec<u8>, v: i64) {
    let mut z = ((v << 1) ^ (v >> 63)) as u64;
    while z >= 0x80 {
        out.push((z as u8 & 0x7f) | 0x80);
        z >>= 7;
    }
    out.push(z as u8);
}

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Self {
        Rd { b, i: 0 }
    }
    fn left(&self) -> usize {
        self.b.len() - self.i
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.left() {
            return Err("truncated message".to_string());
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn i8(&mut self) -> Result<i8, String> {
        Ok(i8::from_be_bytes(self.arr()?))
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_be_bytes(self.arr()?))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.arr()?))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.arr()?))
    }
    /// A non-null array length. Every element takes at least a byte, so a larger count is a lie.
    fn count(&mut self) -> Result<usize, String> {
        let n = self.i32()?;
        usize::try_from(n)
            .ok()
            .filter(|n| *n <= self.left())
            .ok_or_else(|| format!("bad array length {n} in a response of {} bytes", self.b.len()))
    }
    fn string(&mut self) -> Result<Option<String>, String> {
        let n = self.i16()?;
        if n == -1 {
            return Ok(None);
        }
        let n = usize::try_from(n).map_err(|_| format!("bad string length {n}"))?;
        Ok(Some(String::from_utf8_lossy(self.take(n)?).into_owned()))
    }
    fn varlong(&mut self) -> Result<i64, String> {
        let mut z: u64 = 0;
        for shift in (0..70).step_by(7) {
            let b = self.take(1)?[0];
            z |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(((z >> 1) as i64) ^ -((z & 1) as i64));
            }
        }
        Err("malformed varint".to_string())
    }
    fn varint(&mut self) -> Result<i32, String> {
        let v = self.varlong()?;
        i32::try_from(v).map_err(|_| "varint out of range".to_string())
    }
    /// A varint length where -1 means null.
    fn var_bytes(&mut self) -> Result<Option<&'a [u8]>, String> {
        match self.varint()? {
            -1 => Ok(None),
            n => {
                let n = usize::try_from(n).map_err(|_| format!("bad length {n} in a record"))?;
                Ok(Some(self.take(n)?))
            }
        }
    }
}

fn put_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    put_i16(out, i16::try_from(s.len()).unwrap_or(i16::MAX));
    out.extend_from_slice(&s.as_bytes()[..s.len().min(i16::MAX as usize)]);
}

// ---------------------------------------------------------------------------------------------------------------
// record batches

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Msg {
    pub key: Option<Vec<u8>>,
    pub value: Option<Vec<u8>>,
    pub headers: Vec<(String, Option<Vec<u8>>)>,
    pub timestamp: i64,
}

fn put_var_bytes(out: &mut Vec<u8>, b: Option<&[u8]>) {
    match b {
        None => put_varint(out, -1),
        Some(b) => {
            put_varint(out, i32::try_from(b.len()).unwrap_or(i32::MAX));
            out.extend_from_slice(b);
        }
    }
}

fn encode_record(m: &Msg, index: i32, base_ts: i64) -> Vec<u8> {
    let mut body = vec![0u8]; // attributes
    put_varlong(&mut body, m.timestamp - base_ts);
    put_varint(&mut body, index);
    put_var_bytes(&mut body, m.key.as_deref());
    put_var_bytes(&mut body, m.value.as_deref());
    put_varint(&mut body, i32::try_from(m.headers.len()).unwrap_or(i32::MAX));
    for (k, v) in &m.headers {
        put_var_bytes(&mut body, Some(k.as_bytes()));
        put_var_bytes(&mut body, v.as_deref());
    }
    let mut out = Vec::with_capacity(body.len() + 5);
    put_varint(&mut out, i32::try_from(body.len()).unwrap_or(i32::MAX));
    out.extend_from_slice(&body);
    out
}

/// One uncompressed record batch (magic 2) with `base_offset`, no producer id and no transaction.
pub fn encode_batch(msgs: &[Msg], base_offset: i64) -> Vec<u8> {
    let base_ts = msgs.first().map_or(0, |m| m.timestamp);
    let max_ts = msgs.iter().map(|m| m.timestamp).max().unwrap_or(base_ts);
    // everything the CRC covers: attributes .. the last record
    let mut tail = Vec::new();
    put_i16(&mut tail, 0); // attributes: no compression, create time, not transactional
    put_i32(
        &mut tail,
        i32::try_from(msgs.len().saturating_sub(1)).unwrap_or(i32::MAX),
    ); // last offset delta
    put_i64(&mut tail, base_ts);
    put_i64(&mut tail, max_ts);
    put_i64(&mut tail, -1); // producer id
    put_i16(&mut tail, -1); // producer epoch
    put_i32(&mut tail, -1); // base sequence
    put_i32(&mut tail, i32::try_from(msgs.len()).unwrap_or(i32::MAX));
    for (i, m) in msgs.iter().enumerate() {
        tail.extend_from_slice(&encode_record(m, i as i32, base_ts));
    }
    let mut out = Vec::with_capacity(tail.len() + 17);
    put_i64(&mut out, base_offset);
    put_i32(&mut out, i32::try_from(tail.len() + 9).unwrap_or(i32::MAX)); // batch length: epoch, magic, crc, tail
    put_i32(&mut out, -1); // partition leader epoch
    out.push(2); // magic
    out.extend_from_slice(&crc32c(&tail).to_be_bytes());
    out.extend_from_slice(&tail);
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub offset: i64,
    pub timestamp: i64,
    pub key: Option<Vec<u8>>,
    pub value: Option<Vec<u8>>,
    pub headers: Vec<(String, Option<Vec<u8>>)>,
}

fn codec_name(code: i16) -> String {
    match code {
        1 => "gzip".to_string(),
        2 => "snappy".to_string(),
        3 => "lz4".to_string(),
        4 => "zstd".to_string(),
        n => format!("unknown codec {n}"),
    }
}

fn decode_record(r: &mut Rd, base_offset: i64, base_ts: i64) -> Result<Record, String> {
    let len = r.varint()?;
    let len = usize::try_from(len).map_err(|_| "malformed record: negative length".to_string())?;
    let mut rec = Rd::new(r.take(len)?);
    rec.i8()?; // attributes
    let ts_delta = rec.varlong()?;
    let off_delta = rec.varint()?;
    let key = rec.var_bytes()?.map(<[u8]>::to_vec);
    let value = rec.var_bytes()?.map(<[u8]>::to_vec);
    let n = rec.varint()?;
    let n = usize::try_from(n).map_err(|_| "malformed record: negative header count".to_string())?;
    if n > rec.left() {
        return Err("malformed record: more headers than bytes".to_string());
    }
    let mut headers = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let k = rec
            .var_bytes()?
            .ok_or_else(|| "malformed record: null header key".to_string())?;
        let v = rec.var_bytes()?.map(<[u8]>::to_vec);
        headers.push((String::from_utf8_lossy(k).into_owned(), v));
    }
    if rec.left() != 0 {
        return Err("malformed record: trailing bytes".to_string());
    }
    Ok(Record {
        offset: base_offset.saturating_add(i64::from(off_delta)),
        timestamp: base_ts.saturating_add(ts_delta),
        key,
        value,
        headers,
    })
}

/// The records of a fetched record set (consecutive batches). A last batch cut off by `max_bytes` is ignored, as
/// the Java consumer does. Compressed batches and the old message formats are errors that say so.
pub fn decode_records(data: &[u8]) -> Result<Vec<Record>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while data.len() - pos >= 12 {
        let mut head = Rd::new(&data[pos..]);
        let base_offset = head.i64()?;
        let batch_len = head.i32()?;
        let batch_len = usize::try_from(batch_len).map_err(|_| format!("bad record batch length {batch_len}"))?;
        let total = batch_len
            .checked_add(12)
            .ok_or_else(|| "bad record batch length".to_string())?;
        if total > data.len() - pos {
            break; // a partial batch at the end
        }
        let batch = &data[pos..pos + total];
        pos += total;
        if batch.len() < 17 {
            return Err("a record batch is too short".to_string());
        }
        let magic = batch[16];
        if magic != 2 {
            return Err(format!(
                "the broker sent message format magic {magic}; only record batches v2 (Kafka 0.11 and later) are supported"
            ));
        }
        if batch.len() < 61 {
            return Err("a record batch is too short".to_string());
        }
        let mut r = Rd::new(&batch[17..]);
        let crc = u32::from_be_bytes(r.arr()?);
        if crc32c(&batch[21..]) != crc {
            return Err("a record batch failed its CRC-32C check".to_string());
        }
        let attributes = r.i16()?;
        if attributes & 7 != 0 {
            return Err(format!(
                "the batch is compressed with {}: this client reads only uncompressed batches",
                codec_name(attributes & 7)
            ));
        }
        r.i32()?; // last offset delta
        let base_ts = r.i64()?;
        r.i64()?; // max timestamp
        r.take(8 + 2 + 4)?; // producer id, epoch, base sequence
        let count = r.i32()?;
        let count = usize::try_from(count).map_err(|_| "bad record count".to_string())?;
        if attributes & 0x20 != 0 {
            continue; // a control batch (transaction marker)
        }
        if count > r.left() {
            return Err("a record batch claims more records than it has bytes".to_string());
        }
        for _ in 0..count {
            out.push(decode_record(&mut r, base_offset, base_ts)?);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// error codes

/// Names of the error codes this client is likely to meet (from Kafka's `Errors` enum).
fn error_name(code: i16) -> String {
    let n = match code {
        1 => "OFFSET_OUT_OF_RANGE",
        2 => "CORRUPT_MESSAGE",
        3 => "UNKNOWN_TOPIC_OR_PARTITION",
        4 => "INVALID_FETCH_SIZE",
        5 => "LEADER_NOT_AVAILABLE",
        6 => "NOT_LEADER_OR_FOLLOWER",
        7 => "REQUEST_TIMED_OUT",
        8 => "BROKER_NOT_AVAILABLE",
        9 => "REPLICA_NOT_AVAILABLE",
        10 => "MESSAGE_TOO_LARGE",
        17 => "INVALID_TOPIC_EXCEPTION",
        18 => "RECORD_LIST_TOO_LARGE",
        19 => "NOT_ENOUGH_REPLICAS",
        20 => "NOT_ENOUGH_REPLICAS_AFTER_APPEND",
        21 => "INVALID_REQUIRED_ACKS",
        29 => "TOPIC_AUTHORIZATION_FAILED",
        31 => "CLUSTER_AUTHORIZATION_FAILED",
        35 => "UNSUPPORTED_VERSION",
        42 => "INVALID_REQUEST",
        43 => "UNSUPPORTED_FOR_MESSAGE_FORMAT",
        58 => "SASL_AUTHENTICATION_FAILED",
        87 => "INVALID_RECORD",
        _ => return format!("error code {code}"),
    };
    format!("{n} (code {code})")
}

// ---------------------------------------------------------------------------------------------------------------
// connections

#[derive(Debug)]
enum KErr {
    /// The leader moved or is not elected yet: refresh the metadata and try again.
    Retry(String),
    Fatal(String),
}

impl From<String> for KErr {
    fn from(s: String) -> Self {
        KErr::Fatal(s)
    }
}

impl KErr {
    #[cfg(test)]
    fn text(self) -> String {
        match self {
            KErr::Retry(s) | KErr::Fatal(s) => s,
        }
    }
}

type Addr = (String, u16);
type Deadline = Option<Instant>;

fn time_left(dl: Deadline) -> Result<Option<Duration>, String> {
    match dl {
        None => Ok(None),
        Some(d) => {
            let now = Instant::now();
            if now >= d {
                return Err("timed out waiting for the broker".to_string());
            }
            Ok(Some((d - now).max(Duration::from_millis(1))))
        }
    }
}

fn io_msg(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timed out waiting for the broker".to_string(),
        ErrorKind::UnexpectedEof => "the broker closed the connection".to_string(),
        _ => format!("connection error: {e}"),
    }
}

fn read_exact_dl(s: &mut TcpStream, buf: &mut [u8], dl: Deadline) -> Result<(), String> {
    let mut done = 0;
    while done < buf.len() {
        s.set_read_timeout(time_left(dl)?).map_err(|e| io_msg(&e))?;
        match s.read(&mut buf[done..]) {
            Ok(0) => return Err("the broker closed the connection".to_string()),
            Ok(n) => done += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(io_msg(&e)),
        }
    }
    Ok(())
}

/// One response frame (its length prefix removed). The memory grows with the bytes that arrive, not with the
/// announced length.
fn read_frame(s: &mut TcpStream, dl: Deadline) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    read_exact_dl(s, &mut len, dl)?;
    let n = i32::from_be_bytes(len);
    let n = usize::try_from(n)
        .ok()
        .filter(|n| (4..=MAX_FRAME).contains(n))
        .ok_or_else(|| format!("the broker announced a response of {n} bytes (limit {MAX_FRAME})"))?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 16384];
    while out.len() < n {
        let want = (n - out.len()).min(chunk.len());
        read_exact_dl(s, &mut chunk[..want], dl)?;
        out.extend_from_slice(&chunk[..want]);
    }
    Ok(out)
}

struct Opts {
    acks: i16,
    timeout_ms: u64,
    connect_timeout_ms: u64,
    produce_timeout_ms: i32,
    max_wait_ms: i32,
    client_id: String,
    auto_create: bool,
}

#[derive(Debug)]
struct PartMeta {
    error: i16,
    index: i32,
    leader: i32,
}

#[derive(Debug)]
struct TopicMeta {
    error: i16,
    name: String,
    internal: bool,
    partitions: Vec<PartMeta>,
}

#[derive(Debug)]
struct Metadata {
    brokers: HashMap<i32, Addr>,
    topics: Vec<TopicMeta>,
}

struct Client {
    bootstrap: Vec<Addr>,
    conns: HashMap<Addr, TcpStream>,
    brokers: HashMap<i32, Addr>,
    leaders: HashMap<(String, i32), i32>,
    corr: i32,
    opts: Opts,
}

thread_local! {
    static CLIENTS: RefCell<HashMap<u64, Client>> = RefCell::new(HashMap::new());
    static NEXT: RefCell<u64> = const { RefCell::new(1) };
}

fn deadline(ms: u64) -> Deadline {
    if ms == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(ms))
    }
}

/// The versions this client uses must be inside what the broker offers.
fn check_versions(body: &[u8]) -> Result<(), String> {
    let mut r = Rd::new(body);
    let code = r.i16()?;
    if code != 0 {
        return Err(format!("ApiVersions failed: {}", error_name(code)));
    }
    let n = r.count()?;
    let mut offered: HashMap<i16, (i16, i16)> = HashMap::new();
    for _ in 0..n {
        let key = r.i16()?;
        offered.insert(key, (r.i16()?, r.i16()?));
    }
    for (key, name, v) in [
        (API_PRODUCE, "Produce", V_PRODUCE),
        (API_FETCH, "Fetch", V_FETCH),
        (API_LIST_OFFSETS, "ListOffsets", V_LIST_OFFSETS),
        (API_METADATA, "Metadata", V_METADATA),
    ] {
        match offered.get(&key) {
            Some((lo, hi)) if *lo <= v && v <= *hi => {}
            Some((lo, hi)) => {
                return Err(format!(
                    "the broker offers {name} v{lo} to v{hi}; this client speaks v{v}"
                ))
            }
            None => return Err(format!("the broker does not offer {name}")),
        }
    }
    Ok(())
}

impl Client {
    fn connect_addr(&mut self, addr: &Addr, dl: Deadline) -> Result<(), String> {
        if self.conns.contains_key(addr) {
            return Ok(());
        }
        let addrs: Vec<_> = (addr.0.as_str(), addr.1)
            .to_socket_addrs()
            .map_err(|e| format!("cannot resolve '{}': {e}", addr.0))?
            .collect();
        let mut last = format!("cannot resolve '{}'", addr.0);
        let mut found = None;
        for a in &addrs {
            let t = match (self.opts.connect_timeout_ms, time_left(dl)?) {
                (0, None) => None,
                (0, Some(left)) => Some(left),
                (c, None) => Some(Duration::from_millis(c)),
                (c, Some(left)) => Some(Duration::from_millis(c).min(left)),
            };
            let r = match t {
                Some(t) => TcpStream::connect_timeout(a, t),
                None => TcpStream::connect(a),
            };
            match r {
                Ok(s) => {
                    found = Some(s);
                    break;
                }
                Err(e) => last = format!("cannot connect to {a}: {e}"),
            }
        }
        let mut s = found.ok_or(last)?;
        let _ = s.set_nodelay(true);
        let wt = if self.opts.timeout_ms == 0 {
            None
        } else {
            Some(Duration::from_millis(self.opts.timeout_ms))
        };
        s.set_write_timeout(wt).map_err(|e| io_msg(&e))?;
        let versions = self.exchange(&mut s, API_VERSIONS, V_API_VERSIONS, &[], dl);
        let checked = versions.and_then(|b| check_versions(&b));
        if let Err(e) = checked {
            let _ = s.shutdown(Shutdown::Both);
            return Err(e);
        }
        self.conns.insert(addr.clone(), s);
        Ok(())
    }

    /// Send one request (header v1: key, version, correlation id, client id) and return the response body.
    fn exchange(
        &mut self,
        s: &mut TcpStream,
        api: i16,
        version: i16,
        body: &[u8],
        dl: Deadline,
    ) -> Result<Vec<u8>, String> {
        self.corr = self.corr.wrapping_add(1);
        let corr = self.corr;
        let mut msg = Vec::with_capacity(body.len() + 32);
        put_i32(&mut msg, 0); // length, patched below
        put_i16(&mut msg, api);
        put_i16(&mut msg, version);
        put_i32(&mut msg, corr);
        put_str(&mut msg, &self.opts.client_id);
        msg.extend_from_slice(body);
        let len = i32::try_from(msg.len() - 4).map_err(|_| "the request is too large".to_string())?;
        msg[..4].copy_from_slice(&len.to_be_bytes());
        s.write_all(&msg).and_then(|_| s.flush()).map_err(|e| io_msg(&e))?;
        let frame = read_frame(s, dl)?;
        let mut r = Rd::new(&frame);
        let got = r.i32()?;
        if got != corr {
            return Err(format!("the response has correlation id {got}, expected {corr}"));
        }
        Ok(frame[4..].to_vec())
    }

    /// A request to `addr`; a failure drops the connection so the next call starts clean.
    fn request(&mut self, addr: &Addr, api: i16, version: i16, body: &[u8], dl: Deadline) -> Result<Vec<u8>, String> {
        self.connect_addr(addr, dl)?;
        let Some(mut s) = self.conns.remove(addr) else {
            return Err("the connection is gone".to_string());
        };
        match self.exchange(&mut s, api, version, body, dl) {
            Ok(b) => {
                self.conns.insert(addr.clone(), s);
                Ok(b)
            }
            Err(e) => {
                let _ = s.shutdown(Shutdown::Both);
                Err(format!("{}:{}: {e}", addr.0, addr.1))
            }
        }
    }

    /// Metadata for `topics` (all topics for None), from the first bootstrap server that answers.
    fn metadata(&mut self, topics: Option<&[&str]>, dl: Deadline) -> Result<Metadata, String> {
        let mut body = Vec::new();
        match topics {
            None => put_i32(&mut body, -1),
            Some(t) => {
                put_i32(&mut body, t.len() as i32);
                for name in t {
                    put_str(&mut body, name);
                }
            }
        }
        body.push(u8::from(self.opts.auto_create && topics.is_some()));
        let mut last = "no bootstrap server".to_string();
        let mut tried: Vec<Addr> = self.conns.keys().cloned().collect();
        tried.extend(self.bootstrap.iter().filter(|b| !self.conns.contains_key(*b)).cloned());
        for addr in tried {
            match self.request(&addr, API_METADATA, V_METADATA, &body, dl) {
                Ok(resp) => return parse_metadata(&resp),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn broker_addr(&self, id: i32) -> Result<Addr, String> {
        self.brokers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("the leader (broker {id}) is not in the cluster metadata"))
    }

    /// The address of the leader of `topic`/`partition`, from the cache or after a metadata refresh.
    fn leader(&mut self, topic: &str, partition: i32, dl: Deadline) -> Result<Addr, KErr> {
        if let Some(id) = self.leaders.get(&(topic.to_string(), partition)) {
            if let Ok(a) = self.broker_addr(*id) {
                return Ok(a);
            }
        }
        let md = self.metadata(Some(&[topic]), dl)?;
        self.brokers.extend(md.brokers);
        let Some(t) = md.topics.into_iter().find(|t| t.name == topic) else {
            return Err(KErr::Fatal(format!(
                "the broker returned no metadata for topic '{topic}'"
            )));
        };
        if t.error != 0 {
            let msg = format!("topic '{topic}': {}", error_name(t.error));
            return Err(if t.error == 5 {
                KErr::Retry(msg)
            } else {
                KErr::Fatal(msg)
            });
        }
        for p in &t.partitions {
            if p.error == 0 {
                self.leaders.insert((topic.to_string(), p.index), p.leader);
            }
        }
        let Some(p) = t.partitions.iter().find(|p| p.index == partition) else {
            return Err(KErr::Fatal(format!(
                "topic '{topic}' has {} partition(s); there is no partition {partition}",
                t.partitions.len()
            )));
        };
        if p.error != 0 {
            let msg = format!("topic '{topic}' partition {partition}: {}", error_name(p.error));
            return Err(if p.error == 5 || p.error == 6 {
                KErr::Retry(msg)
            } else {
                KErr::Fatal(msg)
            });
        }
        if p.leader < 0 {
            return Err(KErr::Retry(format!(
                "topic '{topic}' partition {partition} has no leader yet"
            )));
        }
        Ok(self.broker_addr(p.leader)?)
    }

    /// Run `f` against the partition leader, refreshing the metadata and trying again when the leader moved.
    fn with_leader<T>(
        &mut self,
        topic: &str,
        partition: i32,
        dl: Deadline,
        mut f: impl FnMut(&mut Client, &Addr) -> Result<T, KErr>,
    ) -> Result<T, String> {
        let mut last = String::new();
        for attempt in 0..4 {
            if attempt > 0 {
                self.leaders.retain(|(t, _), _| t != topic);
                std::thread::sleep(Duration::from_millis(150 * attempt));
            }
            let r = match self.leader(topic, partition, dl) {
                Ok(addr) => f(self, &addr),
                Err(e) => Err(e),
            };
            match r {
                Ok(v) => return Ok(v),
                Err(KErr::Retry(e)) => last = e,
                Err(KErr::Fatal(e)) => return Err(e),
            }
            time_left(dl)?;
        }
        Err(last)
    }
}

fn parse_metadata(body: &[u8]) -> Result<Metadata, String> {
    let mut r = Rd::new(body);
    r.i32()?; // throttle time
    let mut brokers = HashMap::new();
    for _ in 0..r.count()? {
        let id = r.i32()?;
        let host = r.string()?.unwrap_or_default();
        let port = r.i32()?;
        r.string()?; // rack
        let port = u16::try_from(port).map_err(|_| format!("the broker advertises port {port}"))?;
        brokers.insert(id, (host, port));
    }
    r.string()?; // cluster id
    r.i32()?; // controller id
    let mut topics = Vec::new();
    for _ in 0..r.count()? {
        let error = r.i16()?;
        let name = r.string()?.unwrap_or_default();
        let internal = r.i8()? != 0;
        let mut partitions = Vec::new();
        for _ in 0..r.count()? {
            let perr = r.i16()?;
            let index = r.i32()?;
            let leader = r.i32()?;
            for _ in 0..2 {
                // replicas, then in-sync replicas
                for _ in 0..r.count()? {
                    r.i32()?;
                }
            }
            partitions.push(PartMeta {
                error: perr,
                index,
                leader,
            });
        }
        topics.push(TopicMeta {
            error,
            name,
            internal,
            partitions,
        });
    }
    Ok(Metadata { brokers, topics })
}

// ---------------------------------------------------------------------------------------------------------------
// requests

/// Produce v3 body for one partition.
pub fn produce_body(acks: i16, timeout_ms: i32, topic: &str, partition: i32, batch: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put_i16(&mut b, -1); // transactional id: null
    put_i16(&mut b, acks);
    put_i32(&mut b, timeout_ms);
    put_i32(&mut b, 1);
    put_str(&mut b, topic);
    put_i32(&mut b, 1);
    put_i32(&mut b, partition);
    put_i32(&mut b, i32::try_from(batch.len()).unwrap_or(i32::MAX));
    b.extend_from_slice(batch);
    b
}

/// Fetch v4 body for one partition.
pub fn fetch_body(max_wait_ms: i32, topic: &str, partition: i32, offset: i64, max_bytes: i32) -> Vec<u8> {
    let mut b = Vec::new();
    put_i32(&mut b, -1); // replica id: a client
    put_i32(&mut b, max_wait_ms);
    put_i32(&mut b, 1); // min bytes
    put_i32(&mut b, max_bytes);
    b.push(0); // isolation level: read_uncommitted
    put_i32(&mut b, 1);
    put_str(&mut b, topic);
    put_i32(&mut b, 1);
    put_i32(&mut b, partition);
    put_i64(&mut b, offset);
    put_i32(&mut b, max_bytes);
    b
}

/// ListOffsets v1 body for one partition (`timestamp` -2: earliest, -1: latest).
pub fn list_offsets_body(topic: &str, partition: i32, timestamp: i64) -> Vec<u8> {
    let mut b = Vec::new();
    put_i32(&mut b, -1);
    put_i32(&mut b, 1);
    put_str(&mut b, topic);
    put_i32(&mut b, 1);
    put_i32(&mut b, partition);
    put_i64(&mut b, timestamp);
    b
}

/// The base offset from a Produce v3 response for `topic`/`partition`.
fn parse_produce(body: &[u8], topic: &str, partition: i32) -> Result<i64, KErr> {
    let mut r = Rd::new(body);
    for _ in 0..r.count()? {
        let name = r.string()?.unwrap_or_default();
        for _ in 0..r.count()? {
            let index = r.i32()?;
            let code = r.i16()?;
            let base = r.i64()?;
            r.i64()?; // log append time
            if name == topic && index == partition {
                return match code {
                    0 => Ok(base),
                    5 | 6 => Err(KErr::Retry(format!("produce: {}", error_name(code)))),
                    c => Err(KErr::Fatal(format!(
                        "produce to '{topic}' partition {partition}: {}",
                        error_name(c)
                    ))),
                };
            }
        }
    }
    Err(KErr::Fatal(
        "the produce response does not mention the partition".to_string(),
    ))
}

/// The raw record set (and high watermark) of a Fetch v4 response for `topic`/`partition`.
fn parse_fetch(body: &[u8], topic: &str, partition: i32) -> Result<(Vec<u8>, i64), KErr> {
    let mut r = Rd::new(body);
    r.i32()?; // throttle time
    for _ in 0..r.count()? {
        let name = r.string()?.unwrap_or_default();
        for _ in 0..r.count()? {
            let index = r.i32()?;
            let code = r.i16()?;
            let high = r.i64()?;
            r.i64()?; // last stable offset
            let aborted = r.i32()?;
            if aborted > 0 {
                let n = usize::try_from(aborted).unwrap_or(usize::MAX);
                if n.saturating_mul(16) > r.left() {
                    return Err(KErr::Fatal("bad aborted-transactions length".to_string()));
                }
                r.take(n * 16)?;
            }
            let len = r.i32()?;
            let records = if len < 0 {
                Vec::new()
            } else {
                let n = usize::try_from(len).map_err(|_| "bad record set length".to_string())?;
                r.take(n)?.to_vec()
            };
            if name == topic && index == partition {
                return match code {
                    0 => Ok((records, high)),
                    1 => Err(KErr::Fatal(format!(
                        "fetch from '{topic}' partition {partition}: {}; the log ends at offset {high} (see kafka_offsets)",
                        error_name(code)
                    ))),
                    5 | 6 => Err(KErr::Retry(format!("fetch: {}", error_name(code)))),
                    c => Err(KErr::Fatal(format!("fetch from '{topic}' partition {partition}: {}", error_name(c)))),
                };
            }
        }
    }
    Err(KErr::Fatal(
        "the fetch response does not mention the partition".to_string(),
    ))
}

fn parse_list_offsets(body: &[u8], topic: &str, partition: i32) -> Result<i64, KErr> {
    let mut r = Rd::new(body);
    for _ in 0..r.count()? {
        let name = r.string()?.unwrap_or_default();
        for _ in 0..r.count()? {
            let index = r.i32()?;
            let code = r.i16()?;
            r.i64()?; // timestamp
            let offset = r.i64()?;
            if name == topic && index == partition {
                return match code {
                    0 => Ok(offset),
                    5 | 6 => Err(KErr::Retry(format!("list offsets: {}", error_name(code)))),
                    c => Err(KErr::Fatal(format!(
                        "offsets of '{topic}' partition {partition}: {}",
                        error_name(c)
                    ))),
                };
            }
        }
    }
    Err(KErr::Fatal(
        "the list-offsets response does not mention the partition".to_string(),
    ))
}

// ---------------------------------------------------------------------------------------------------------------
// builtins

fn handle(args: &[Value], who: &str) -> Result<u64, VmError> {
    match args.first() {
        Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 && *n < 9.0e15 => Ok(*n as u64),
        Some(Value::Integer(n)) if *n >= 1 => Ok(*n as u64),
        _ => err(who, "the first argument must be a connection from kafka_connect()"),
    }
}

fn with_client<T>(id: u64, who: &str, f: impl FnOnce(&mut Client) -> Result<T, String>) -> Result<T, VmError> {
    let client = CLIENTS.with(|c| c.borrow_mut().remove(&id));
    let Some(mut client) = client else {
        return err(who, format!("{id} is not an open Kafka connection"));
    };
    let r = f(&mut client);
    CLIENTS.with(|c| c.borrow_mut().insert(id, client));
    r.map_err(|e| VmError::runtime_error(format!("{who}: {e}")))
}

fn topic_arg(who: &str, args: &[Value], at: usize) -> Result<String, VmError> {
    match args.get(at) {
        Some(Value::Str(s)) if !s.as_str().is_empty() && s.as_str().len() <= 249 => Ok(s.as_str().to_string()),
        Some(Value::Str(_)) => err(who, "the topic name must be 1 to 249 characters"),
        _ => err(who, format!("argument {} must be the topic name", at + 1)),
    }
}

fn whole(who: &str, args: &[Value], at: usize, what: &str, min: f64, max: f64) -> Result<i64, VmError> {
    let (n, exact) = match args.get(at) {
        Some(Value::Number(n)) => (*n, None),
        Some(Value::Integer(n)) => (*n as f64, Some(*n)),
        Some(Value::BigInt(b)) => match b.to_i64() {
            Some(i) => (i as f64, Some(i)),
            None => return err(who, format!("argument {} must be {what}", at + 1)),
        },
        _ => return err(who, format!("argument {} must be {what}", at + 1)),
    };
    if n.fract() != 0.0 || n < min || n > max {
        return err(who, format!("argument {} must be {what}", at + 1));
    }
    Ok(exact.unwrap_or(n as i64))
}

fn partition_arg(who: &str, args: &[Value], at: usize) -> Result<i32, VmError> {
    Ok(whole(
        who,
        args,
        at,
        "a partition number (0 or more)",
        0.0,
        f64::from(i32::MAX),
    )? as i32)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(0))
        .unwrap_or(0)
}

fn bytes_of(who: &str, v: &Value, what: &str) -> Result<Option<Vec<u8>>, VmError> {
    match v {
        Value::Null => Ok(None),
        Value::Str(s) => Ok(Some(s.as_str().as_bytes().to_vec())),
        Value::Number(_) | Value::Integer(_) => Ok(Some(format!("{v}").into_bytes())),
        other => err(
            who,
            format!("{what} must be a string, a number or null, got {}", other.type_name()),
        ),
    }
}

fn to_msg(who: &str, v: &Value, now: i64, i: usize) -> Result<Msg, VmError> {
    let at = |m: &str| format!("message {}: {m}", i + 1);
    match v {
        Value::Dict(d) => {
            let mut m = Msg {
                timestamp: now,
                ..Msg::default()
            };
            for (k, val) in d.iter() {
                match k.as_ref() {
                    "key" => m.key = bytes_of(who, &val, &at("the key"))?,
                    "value" => m.value = bytes_of(who, &val, &at("the value"))?,
                    "timestamp" => match val {
                        Value::Number(n) if n >= 0.0 && n.fract() == 0.0 && n < 9.0e15 => m.timestamp = n as i64,
                        _ => return err(who, at("the timestamp must be whole milliseconds since 1970")),
                    },
                    "headers" => match &val {
                        Value::Dict(h) => {
                            for (hk, hv) in h.iter() {
                                m.headers
                                    .push((hk.to_string(), bytes_of(who, &hv, &at("a header value"))?));
                            }
                        }
                        Value::Null => {}
                        _ => return err(who, at("headers must be a dict")),
                    },
                    other => {
                        return err(
                            who,
                            at(&format!("unknown field '{other}' (key, value, headers, timestamp)")),
                        )
                    }
                }
            }
            Ok(m)
        }
        other => Ok(Msg {
            value: bytes_of(who, other, &at("the message"))?,
            timestamp: now,
            ..Msg::default()
        }),
    }
}

fn lossy(b: Option<Vec<u8>>) -> Value {
    match b {
        None => Value::Null,
        Some(b) => Value::Str(String::from_utf8_lossy(&b).into_owned().into()),
    }
}

fn record_value(r: Record) -> Value {
    let headers = SharedDict::from_pairs(r.headers.into_iter().map(|(k, v)| (k, lossy(v))).collect::<Vec<_>>());
    Value::Dict(SharedDict::from_pairs(vec![
        ("offset", crate::bigint_ops::from_i64(r.offset)),
        ("timestamp", crate::bigint_ops::from_i64(r.timestamp)),
        ("key", lossy(r.key)),
        ("value", lossy(r.value)),
        ("headers", Value::Dict(headers)),
    ]))
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "kafka_connect" => connect_builtin(args),
        "kafka_close" => {
            let id = handle(args, name)?;
            match CLIENTS.with(|c| c.borrow_mut().remove(&id)) {
                Some(c) => {
                    for s in c.conns.values() {
                        let _ = s.shutdown(Shutdown::Both);
                    }
                    Ok(Value::Bool(true))
                }
                None => Ok(Value::Bool(false)),
            }
        }
        "kafka_topics" => {
            let id = handle(args, name)?;
            let md = with_client(id, name, |c| {
                let dl = deadline(c.opts.timeout_ms);
                c.metadata(None, dl)
            })?;
            let mut topics = md.topics;
            topics.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(Value::Array(SharedArray::new(
                topics
                    .into_iter()
                    .map(|t| {
                        Value::Dict(SharedDict::from_pairs(vec![
                            ("name", Value::Str(t.name.into())),
                            ("partitions", Value::Number(t.partitions.len() as f64)),
                            ("internal", Value::Bool(t.internal)),
                        ]))
                    })
                    .collect(),
            )))
        }
        "kafka_produce" => {
            let id = handle(args, name)?;
            let topic = topic_arg(name, args, 1)?;
            let partition = partition_arg(name, args, 2)?;
            let Some(Value::Array(list)) = args.get(3) else {
                return err(name, "argument 4 must be a list of messages (strings or dicts)");
            };
            let items = list.to_vec();
            if items.is_empty() || items.len() > MAX_MESSAGES {
                return err(name, "send between 1 and 1048576 messages per call");
            }
            let now = now_ms();
            let mut msgs = Vec::with_capacity(items.len());
            let mut bytes = 0usize;
            for (i, it) in items.iter().enumerate() {
                let m = to_msg(name, it, now, i)?;
                bytes += m.key.as_ref().map_or(0, Vec::len)
                    + m.value.as_ref().map_or(0, Vec::len)
                    + m.headers
                        .iter()
                        .map(|(k, v)| k.len() + v.as_ref().map_or(0, Vec::len))
                        .sum::<usize>();
                if bytes > MAX_PRODUCE_BYTES {
                    return err(name, "the messages are larger than 64 MiB together");
                }
                msgs.push(m);
            }
            let batch = encode_batch(&msgs, 0);
            let base = with_client(id, name, |c| {
                let dl = deadline(c.opts.timeout_ms);
                let (acks, tmo) = (c.opts.acks, c.opts.produce_timeout_ms);
                c.with_leader(&topic, partition, dl, |c, addr| {
                    let body = produce_body(acks, tmo, &topic, partition, &batch);
                    let resp = c.request(addr, API_PRODUCE, V_PRODUCE, &body, dl)?;
                    parse_produce(&resp, &topic, partition)
                })
            })?;
            Ok(crate::bigint_ops::from_i64(base))
        }
        "kafka_fetch" => {
            let id = handle(args, name)?;
            let topic = topic_arg(name, args, 1)?;
            let partition = partition_arg(name, args, 2)?;
            let offset = whole(name, args, 3, "an offset (0 or more)", 0.0, 9.0e15)?;
            let max_bytes = match args.get(4) {
                None | Some(Value::Null) => 1 << 20,
                Some(_) => whole(name, args, 4, "max_bytes (1 to 67108864)", 1.0, MAX_FETCH_BYTES as f64)? as i32,
            };
            let (data, _high) = with_client(id, name, |c| {
                let dl = deadline(c.opts.timeout_ms);
                let wait = c.opts.max_wait_ms;
                c.with_leader(&topic, partition, dl, |c, addr| {
                    let body = fetch_body(wait, &topic, partition, offset, max_bytes);
                    let resp = c.request(addr, API_FETCH, V_FETCH, &body, dl)?;
                    parse_fetch(&resp, &topic, partition)
                })
            })?;
            let records = decode_records(&data).map_err(|e| VmError::runtime_error(format!("{name}: {e}")))?;
            Ok(Value::Array(SharedArray::new(
                records
                    .into_iter()
                    .filter(|r| r.offset >= offset)
                    .map(record_value)
                    .collect(),
            )))
        }
        "kafka_offsets" => {
            let id = handle(args, name)?;
            let topic = topic_arg(name, args, 1)?;
            let partition = partition_arg(name, args, 2)?;
            let (lo, hi) = with_client(id, name, |c| {
                let dl = deadline(c.opts.timeout_ms);
                let mut both = [0i64; 2];
                for (slot, ts) in both.iter_mut().zip([-2i64, -1]) {
                    *slot = c.with_leader(&topic, partition, dl, |c, addr| {
                        let body = list_offsets_body(&topic, partition, ts);
                        let resp = c.request(addr, API_LIST_OFFSETS, V_LIST_OFFSETS, &body, dl)?;
                        parse_list_offsets(&resp, &topic, partition)
                    })?;
                }
                Ok((both[0], both[1]))
            })?;
            Ok(Value::Dict(SharedDict::from_pairs(vec![
                ("earliest", crate::bigint_ops::from_i64(lo)),
                ("latest", crate::bigint_ops::from_i64(hi)),
            ])))
        }
        _ => err(name, "unknown Kafka builtin"),
    }
}

/// `host[:port]` entries separated by commas.
fn parse_bootstrap(s: &str) -> Result<Vec<Addr>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let part = match part.split_once("://") {
            Some(("PLAINTEXT", rest)) => rest,
            Some((scheme, _)) => {
                return Err(format!(
                    "{scheme}:// listeners are not supported (plaintext only; use a PLAINTEXT listener or a tunnel)"
                ))
            }
            None => part,
        };
        let (host, port) = if let Some(after) = part.strip_prefix('[') {
            let (h, p) = after.split_once(']').ok_or("unclosed '[' in the bootstrap address")?;
            (h, p.strip_prefix(':'))
        } else {
            match part.rsplit_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (part, None),
            }
        };
        if host.is_empty() {
            return Err("an empty host in the bootstrap list".to_string());
        }
        let port = match port {
            None => 9092,
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("bad port '{p}' in the bootstrap list"))?,
        };
        out.push((host.to_string(), port));
    }
    if out.is_empty() {
        return Err("the bootstrap list is empty".to_string());
    }
    Ok(out)
}

fn parse_opts(who: &str, v: Option<&Value>) -> Result<Opts, VmError> {
    let mut o = Opts {
        acks: 1,
        timeout_ms: 30_000,
        connect_timeout_ms: 10_000,
        produce_timeout_ms: 10_000,
        max_wait_ms: 500,
        client_id: "killer".to_string(),
        auto_create: false,
    };
    let d = match v {
        None | Some(Value::Null) => return Ok(o),
        Some(Value::Dict(d)) => d,
        Some(other) => return err(who, format!("the options must be a dict, got {}", other.type_name())),
    };
    for (k, val) in d.iter() {
        let ms = |max: f64| match &val {
            Value::Number(n) if *n >= 0.0 && n.fract() == 0.0 && *n <= max => Ok(*n as u64),
            _ => err(
                who,
                format!("option {k} must be a whole number of milliseconds (0 to {max})"),
            ),
        };
        match k.as_ref() {
            "acks" => {
                o.acks = match &val {
                    Value::Number(n) if *n == 1.0 => 1,
                    Value::Number(n) if *n == -1.0 => -1,
                    Value::Str(s) if s.as_str() == "all" => -1,
                    _ => return err(who, "option acks must be 1, -1 or \"all\""),
                }
            }
            "timeout_ms" => o.timeout_ms = ms(3_600_000.0)?,
            "connect_timeout_ms" => o.connect_timeout_ms = ms(3_600_000.0)?,
            "produce_timeout_ms" => o.produce_timeout_ms = ms(600_000.0)? as i32,
            "max_wait_ms" => o.max_wait_ms = ms(60_000.0)? as i32,
            "client_id" => match &val {
                Value::Str(s) if s.as_str().len() <= 200 => o.client_id = s.as_str().to_string(),
                _ => return err(who, "option client_id must be a string of up to 200 characters"),
            },
            "auto_create" => match &val {
                Value::Bool(b) => o.auto_create = *b,
                _ => return err(who, "option auto_create must be true or false"),
            },
            other => return err(who, format!("unknown option '{other}'")),
        }
    }
    Ok(o)
}

fn connect_builtin(args: &[Value]) -> Result<Value, VmError> {
    let who = "kafka_connect";
    let Some(Value::Str(b)) = args.first() else {
        return err(
            who,
            "the first argument must be the bootstrap servers, such as \"127.0.0.1:9092\"",
        );
    };
    let bootstrap = parse_bootstrap(b.as_str()).map_err(|e| VmError::runtime_error(format!("{who}: {e}")))?;
    let opts = parse_opts(who, args.get(1))?;
    let mut client = Client {
        bootstrap,
        conns: HashMap::new(),
        brokers: HashMap::new(),
        leaders: HashMap::new(),
        corr: 0,
        opts,
    };
    let dl = deadline(client.opts.timeout_ms);
    let mut last = String::new();
    let boots = client.bootstrap.clone();
    let mut ok = false;
    for a in &boots {
        match client.connect_addr(a, dl) {
            Ok(()) => {
                ok = true;
                break;
            }
            Err(e) => last = format!("{}:{}: {e}", a.0, a.1),
        }
    }
    if !ok {
        return err(who, last);
    }
    let id = NEXT.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    });
    CLIENTS.with(|c| c.borrow_mut().insert(id, client));
    Ok(Value::Number(id as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn kafka_crc32c_matches_the_standard_check_values() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(b""), 0);
        // RFC 3720 (iSCSI) appendix B.4 vectors
        assert_eq!(crc32c(&[0u8; 32]), 0x8A91_36AA);
        assert_eq!(crc32c(&[0xffu8; 32]), 0x62A8_AB43);
        let up: Vec<u8> = (0u8..32).collect();
        assert_eq!(crc32c(&up), 0x46DD_794E);
        let down: Vec<u8> = (0u8..32).rev().collect();
        assert_eq!(crc32c(&down), 0x113F_DB5C);
    }

    #[test]
    fn kafka_varints_are_zigzag_encoded() {
        let enc = |v: i64| {
            let mut o = Vec::new();
            put_varlong(&mut o, v);
            o
        };
        assert_eq!(enc(0), [0x00]);
        assert_eq!(enc(-1), [0x01]);
        assert_eq!(enc(1), [0x02]);
        assert_eq!(enc(-2), [0x03]);
        assert_eq!(enc(63), [0x7e]);
        assert_eq!(enc(64), [0x80, 0x01]);
        assert_eq!(enc(-64), [0x7f]);
        assert_eq!(enc(-65), [0x81, 0x01]);
        assert_eq!(enc(300), [0xd8, 0x04]);
        assert_eq!(enc(i64::MAX).len(), 10);
        for v in [
            0i64,
            1,
            -1,
            63,
            -64,
            64,
            300,
            -300,
            1 << 31,
            -(1 << 40),
            i64::MAX,
            i64::MIN,
        ] {
            let b = enc(v);
            assert_eq!(Rd::new(&b).varlong(), Ok(v), "{v}");
        }
        assert!(Rd::new(&[0x80; 11]).varlong().is_err());
        assert!(Rd::new(&[0x80]).varlong().is_err());
        assert!(Rd::new(&enc(1 << 40)).varint().is_err());
    }

    fn sample_msgs() -> Vec<Msg> {
        vec![
            Msg {
                key: Some(b"k1".to_vec()),
                value: Some(b"hello".to_vec()),
                headers: vec![("h".to_string(), Some(b"v".to_vec()))],
                timestamp: 1_700_000_000_000,
            },
            Msg {
                key: None,
                value: None,
                headers: vec![],
                timestamp: 1_700_000_000_005,
            },
        ]
    }

    #[test]
    fn kafka_record_batch_exact_bytes() {
        // Derived by hand from the RecordBatch v2 layout in the Kafka protocol guide: baseOffset 0, batchLength 0x4a
        // (74 = 9 bytes of epoch, magic and CRC + a 40 byte header tail + 18 and 7 bytes of records), leader epoch
        // -1, magic 2, CRC-32C over everything after the CRC field, attributes 0, lastOffsetDelta 1, base/max
        // timestamp 1700000000000 / ...005, producer id -1, epoch -1, sequence -1, 2 records. Record 1: length 17
        // (zigzag 0x22), attrs 0, ts delta 0, offset delta 0, key "k1", value "hello", one header h=v. Record 2:
        // length 6 (0x0c), ts delta 5 (zigzag 0x0a), offset delta 1 (0x02), null key, null value, no headers.
        let batch = encode_batch(&sample_msgs(), 0);
        let expected = concat!(
            "0000000000000000", // base offset
            "0000004a",         // batch length
            "ffffffff",         // partition leader epoch
            "02",               // magic
            "{crc}",            // CRC-32C
            "0000",             // attributes
            "00000001",         // last offset delta
            "0000018bcfe56800", // base timestamp
            "0000018bcfe56805", // max timestamp
            "ffffffffffffffff", // producer id
            "ffff",             // producer epoch
            "ffffffff",         // base sequence
            "00000002",         // record count
            "22",               // record 1 length
            "00",               // attributes
            "00",               // timestamp delta
            "00",               // offset delta
            "046b31",           // key "k1"
            "0a68656c6c6f",     // value "hello"
            "02",               // one header
            "0268",             // header key "h"
            "0276",             // header value "v"
            "0c",               // record 2 length
            "00",               // attributes
            "0a",               // timestamp delta 5
            "02",               // offset delta 1
            "01",               // null key
            "01",               // null value
            "00",               // no headers
        );
        let crc = hex(&crc32c(&batch[21..]).to_be_bytes());
        assert_eq!(hex(&batch), expected.replace("{crc}", &crc));
        assert_eq!(batch.len(), 12 + 0x4a);
    }

    #[test]
    fn kafka_batch_round_trips_and_checks_the_crc() {
        let batch = encode_batch(&sample_msgs(), 40);
        let recs = decode_records(&batch).unwrap_or_default();
        assert_eq!(recs.len(), 2);
        assert_eq!((recs[0].offset, recs[1].offset), (40, 41));
        assert_eq!(recs[0].key.as_deref(), Some(&b"k1"[..]));
        assert_eq!(recs[0].value.as_deref(), Some(&b"hello"[..]));
        assert_eq!(recs[0].headers, vec![("h".to_string(), Some(b"v".to_vec()))]);
        assert_eq!(
            (recs[0].timestamp, recs[1].timestamp),
            (1_700_000_000_000, 1_700_000_000_005)
        );
        assert_eq!((recs[1].key.clone(), recs[1].value.clone()), (None, None));
        let mut bad = batch.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(decode_records(&bad).unwrap_err().contains("CRC"));
        // two batches back to back, then a partial third
        let mut two = encode_batch(&sample_msgs(), 0);
        two.extend(encode_batch(&sample_msgs(), 2));
        two.extend(&encode_batch(&sample_msgs(), 4)[..30]);
        assert_eq!(decode_records(&two).map(|r| r.len()), Ok(4));
        assert_eq!(decode_records(&[]).map(|r| r.len()), Ok(0));
    }

    #[test]
    fn kafka_decoder_rejects_compressed_old_and_hostile_batches() {
        let mut b = encode_batch(&sample_msgs(), 0);
        for (codec, name) in [(1u8, "gzip"), (2, "snappy"), (3, "lz4"), (4, "zstd")] {
            b[22] = codec; // attributes low byte
            let crc = crc32c(&b[21..]).to_be_bytes();
            b[17..21].copy_from_slice(&crc);
            assert!(decode_records(&b).unwrap_err().contains(name), "{name}");
        }
        let mut old = encode_batch(&sample_msgs(), 0);
        old[16] = 1;
        assert!(decode_records(&old).unwrap_err().contains("magic 1"));
        // a control batch is skipped, not an error
        let mut ctl = encode_batch(&sample_msgs(), 0);
        ctl[22] = 0x20;
        let crc = crc32c(&ctl[21..]).to_be_bytes();
        ctl[17..21].copy_from_slice(&crc);
        assert_eq!(decode_records(&ctl).map(|r| r.len()), Ok(0));
        // a count that claims more records than there are bytes
        let mut liar = encode_batch(&sample_msgs(), 0);
        liar[57..61].copy_from_slice(&i32::MAX.to_be_bytes());
        let crc = crc32c(&liar[21..]).to_be_bytes();
        liar[17..21].copy_from_slice(&crc);
        assert!(decode_records(&liar).unwrap_err().contains("claims more records"));
        // garbage never panics
        let good = encode_batch(&sample_msgs(), 0);
        for cut in 0..good.len() {
            let _ = decode_records(&good[..cut]);
        }
        for i in 0..good.len() {
            let mut m = good.clone();
            m[i] ^= 0xff;
            let _ = decode_records(&m);
        }
        assert!(decode_records(&[0xff; 40]).is_err());
    }

    #[test]
    fn kafka_request_bodies_exact_bytes() {
        let batch = [0xAAu8, 0xBB];
        assert_eq!(
            hex(&produce_body(-1, 10_000, "t", 3, &batch)),
            concat!(
                "ffff",     // transactional id: null
                "ffff",     // acks -1
                "00002710", // timeout 10000
                "00000001", // one topic
                "000174",   // "t"
                "00000001", // one partition
                "00000003", // partition 3
                "00000002", // records size
                "aabb",
            )
        );
        assert_eq!(
            hex(&fetch_body(500, "t", 1, 7, 1_048_576)),
            concat!(
                "ffffffff",         // replica id -1
                "000001f4",         // max wait 500
                "00000001",         // min bytes
                "00100000",         // max bytes
                "00",               // read_uncommitted
                "00000001",         // one topic
                "000174",           // "t"
                "00000001",         // one partition
                "00000001",         // partition 1
                "0000000000000007", // fetch offset
                "00100000",         // partition max bytes
            )
        );
        assert_eq!(
            hex(&list_offsets_body("t", 0, -2)),
            concat!(
                "ffffffff",         // replica id -1
                "00000001",         // one topic
                "000174",           // "t"
                "00000001",         // one partition
                "00000000",         // partition 0
                "fffffffffffffffe", // timestamp -2: earliest
            )
        );
    }

    #[test]
    fn kafka_decoders_parse_responses_and_reject_lies() {
        // Metadata v4: throttle, one broker (1, "h", 9092, rack null), cluster id null, controller 1, one topic
        let mut m = Vec::new();
        put_i32(&mut m, 0);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        put_str(&mut m, "h");
        put_i32(&mut m, 9092);
        put_i16(&mut m, -1);
        put_i16(&mut m, -1);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        put_i16(&mut m, 0);
        put_str(&mut m, "t");
        m.push(0);
        put_i32(&mut m, 1);
        put_i16(&mut m, 0);
        put_i32(&mut m, 0);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        put_i32(&mut m, 1);
        let md = parse_metadata(&m).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(md.brokers.get(&1), Some(&("h".to_string(), 9092)));
        assert_eq!(
            (md.topics[0].name.as_str(), md.topics[0].partitions[0].leader),
            ("t", 1)
        );
        for cut in 0..m.len() {
            assert!(parse_metadata(&m[..cut]).is_err(), "cut {cut}");
        }
        let mut lie = Vec::new();
        put_i32(&mut lie, 0);
        put_i32(&mut lie, i32::MAX);
        assert!(parse_metadata(&lie).unwrap_err().contains("bad array length"));
        let mut neg = Vec::new();
        put_i32(&mut neg, 0);
        put_i32(&mut neg, -5);
        assert!(parse_metadata(&neg).is_err());
        // Produce error codes become messages
        let mut p = Vec::new();
        put_i32(&mut p, 1);
        put_str(&mut p, "t");
        put_i32(&mut p, 1);
        put_i32(&mut p, 0);
        put_i16(&mut p, 10);
        put_i64(&mut p, -1);
        put_i64(&mut p, -1);
        put_i32(&mut p, 0);
        let e = parse_produce(&p, "t", 0).unwrap_err().text();
        assert!(e.contains("MESSAGE_TOO_LARGE"), "{e}");
        assert!(parse_produce(&p, "other", 0)
            .unwrap_err()
            .text()
            .contains("does not mention"));
        assert!(parse_produce(&p[..10], "t", 0).is_err());
        // a fetch whose record-set length exceeds the frame
        let mut f = Vec::new();
        put_i32(&mut f, 0);
        put_i32(&mut f, 1);
        put_str(&mut f, "t");
        put_i32(&mut f, 1);
        put_i32(&mut f, 0);
        put_i16(&mut f, 0);
        put_i64(&mut f, 5);
        put_i64(&mut f, 5);
        put_i32(&mut f, -1);
        put_i32(&mut f, 1 << 30);
        assert!(parse_fetch(&f, "t", 0).is_err());
    }

    #[test]
    fn kafka_versions_check_against_what_the_broker_offers() {
        let resp = |ranges: &[(i16, i16, i16)]| {
            let mut b = Vec::new();
            put_i16(&mut b, 0);
            put_i32(&mut b, ranges.len() as i32);
            for (k, lo, hi) in ranges {
                put_i16(&mut b, *k);
                put_i16(&mut b, *lo);
                put_i16(&mut b, *hi);
            }
            b
        };
        let good = [(0, 3, 11), (1, 4, 17), (2, 1, 9), (3, 4, 12), (18, 0, 4)];
        assert_eq!(check_versions(&resp(&good)), Ok(()));
        assert!(check_versions(&resp(&[(0, 0, 2), (1, 4, 17), (2, 1, 9), (3, 4, 12)]))
            .unwrap_err()
            .contains("Produce v0 to v2"));
        assert!(check_versions(&resp(&[(0, 5, 11), (1, 4, 17), (2, 1, 9), (3, 4, 12)]))
            .unwrap_err()
            .contains("Produce v5 to v11"));
        assert!(check_versions(&resp(&[(0, 3, 11)]))
            .unwrap_err()
            .contains("does not offer Fetch"));
        let mut bad = Vec::new();
        put_i16(&mut bad, 35);
        put_i32(&mut bad, 0);
        assert!(check_versions(&bad).unwrap_err().contains("ApiVersions failed"));
    }

    #[test]
    fn kafka_bootstrap_and_options_parsing() {
        assert_eq!(
            parse_bootstrap("a:1, PLAINTEXT://b ,[::1]:9"),
            Ok(vec![
                ("a".to_string(), 1),
                ("b".to_string(), 9092),
                ("::1".to_string(), 9)
            ])
        );
        for bad in [
            "",
            " , ",
            "SSL://h:1",
            "SASL_PLAINTEXT://h",
            "h:0",
            "h:x",
            ":9092",
            "[::1",
        ] {
            assert!(parse_bootstrap(bad).is_err(), "{bad}");
        }
        let d = |pairs: Vec<(&str, Value)>| Value::Dict(SharedDict::from_pairs(pairs));
        let o = parse_opts(
            "kafka_connect",
            Some(&d(vec![("acks", Value::Str("all".to_string().into()))])),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(o.acks, -1);
        for (k, v) in [
            ("acks", Value::Number(0.0)),
            ("acks", Value::Number(2.0)),
            ("timeout_ms", Value::Number(-1.0)),
            ("bogus", Value::Number(1.0)),
            ("auto_create", Value::Number(1.0)),
        ] {
            assert!(parse_opts("kafka_connect", Some(&d(vec![(k, v)]))).is_err(), "{k}");
        }
    }

    #[test]
    fn kafka_error_names() {
        assert_eq!(error_name(3), "UNKNOWN_TOPIC_OR_PARTITION (code 3)");
        assert_eq!(error_name(999), "error code 999");
    }
}
