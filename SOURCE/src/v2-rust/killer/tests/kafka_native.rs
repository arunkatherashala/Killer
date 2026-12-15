//! Kafka client builtins (`src/kafka_native.rs`).
//!
//! 1. Against in-test FAKE brokers (127.0.0.1, ports 20000-32000) that compare every request frame byte for byte with
//!    frames built here by independent code (own CRC-32C, own varints), and answer with hand-built responses,
//!    including truncated, oversized, mismatched and garbage ones.
//! 2. Against a reference broker (`tests/kafka_ref/RefBroker.java`) that parses requests and builds responses with
//!    Apache Kafka's OWN protocol classes (kafka-clients 3.4.1). It runs only when a JDK and the kafka-clients and
//!    slf4j-api jars are found (KILLER_KAFKA_CLASSPATH, or ~/.m2); otherwise that test prints "skipped".
//!
//! Nothing here talks to a real Kafka broker.
use killer_native::builtin::BuiltinFunctions;
use killer_native::security::{CapabilityScopeGuard, CapabilitySet};
use killer_native::value::{SharedArray, SharedDict, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static NEXT_PORT: AtomicU32 = AtomicU32::new(0);

/// A listener on a free port in 20000-32000 (the range CI allows).
fn listen() -> (TcpListener, u16) {
    let span = 12000u32;
    let seed = (std::process::id().wrapping_mul(4421)) % span;
    for _ in 0..2000 {
        let k = NEXT_PORT.fetch_add(1, Ordering::SeqCst);
        let port = 20000 + ((seed + k * 43) % span) as u16;
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            return (l, port);
        }
    }
    panic!("no free port in 20000-32000");
}

fn s(x: &str) -> Value {
    Value::Str(x.to_string().into())
}

fn num(n: f64) -> Value {
    Value::Number(n)
}

fn list(items: Vec<Value>) -> Value {
    Value::Array(SharedArray::new(items))
}

fn dict(pairs: &[(&str, Value)]) -> Value {
    Value::Dict(SharedDict::from_pairs(
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
    ))
}

fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    BuiltinFunctions::call(name, args).map_err(|e| format!("{e}"))
}

fn ok(r: Result<Value, String>) -> Value {
    r.unwrap_or_else(|e| panic!("unexpected error: {e}"))
}

fn show(v: &Value) -> String {
    format!("{v}")
}

// ---------------------------------------------------------------------------------------------------------------
// independent wire builders

fn crc32c_bitwise(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x82F6_3B78
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn zigzag(v: i64) -> Vec<u8> {
    let mut z = ((v as u64) << 1) ^ ((v >> 63) as u64);
    let mut out = Vec::new();
    loop {
        let low = (z & 0x7f) as u8;
        z >>= 7;
        if z == 0 {
            out.push(low);
            return out;
        }
        out.push(low | 0x80);
    }
}

type Bytes = Option<&'static [u8]>;

struct M {
    key: Bytes,
    value: Bytes,
    headers: Vec<(&'static str, Bytes)>,
    ts: i64,
}

fn m(key: Bytes, value: Bytes, ts: i64) -> M {
    M {
        key,
        value,
        headers: vec![],
        ts,
    }
}

fn var_bytes(out: &mut Vec<u8>, b: Bytes) {
    match b {
        None => out.extend(zigzag(-1)),
        Some(b) => {
            out.extend(zigzag(b.len() as i64));
            out.extend_from_slice(b);
        }
    }
}

/// A record batch v2 as the protocol guide lays it out (attributes 0).
fn batch_with(base_offset: i64, msgs: &[M], attributes: i16) -> Vec<u8> {
    let base_ts = msgs[0].ts;
    let max_ts = msgs.iter().map(|x| x.ts).max().unwrap_or(0);
    let mut after_crc = Vec::new();
    after_crc.extend(attributes.to_be_bytes());
    after_crc.extend((msgs.len() as i32 - 1).to_be_bytes());
    after_crc.extend(base_ts.to_be_bytes());
    after_crc.extend(max_ts.to_be_bytes());
    after_crc.extend((-1i64).to_be_bytes());
    after_crc.extend((-1i16).to_be_bytes());
    after_crc.extend((-1i32).to_be_bytes());
    after_crc.extend((msgs.len() as i32).to_be_bytes());
    for (i, x) in msgs.iter().enumerate() {
        let mut rec = vec![0u8];
        rec.extend(zigzag(x.ts - base_ts));
        rec.extend(zigzag(i as i64));
        var_bytes(&mut rec, x.key);
        var_bytes(&mut rec, x.value);
        rec.extend(zigzag(x.headers.len() as i64));
        for (k, v) in &x.headers {
            var_bytes(&mut rec, Some(k.as_bytes()));
            var_bytes(&mut rec, *v);
        }
        after_crc.extend(zigzag(rec.len() as i64));
        after_crc.extend(rec);
    }
    let mut out = Vec::new();
    out.extend(base_offset.to_be_bytes());
    out.extend(((after_crc.len() + 9) as i32).to_be_bytes());
    out.extend((-1i32).to_be_bytes());
    out.push(2);
    out.extend(crc32c_bitwise(&after_crc).to_be_bytes());
    out.extend(after_crc);
    out
}

fn batch(base_offset: i64, msgs: &[M]) -> Vec<u8> {
    batch_with(base_offset, msgs, 0)
}

fn i16b(v: i16) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}
fn i32b(v: i32) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}
fn i64b(v: i64) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}
fn kstr(x: &str) -> Vec<u8> {
    let mut v = i16b(x.len() as i16);
    v.extend_from_slice(x.as_bytes());
    v
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

/// A request frame: length, key, version, correlation id, client id "killer", body.
fn req_frame(api: i16, ver: i16, corr: i32, body: &[u8]) -> Vec<u8> {
    let payload = cat(&[i16b(api), i16b(ver), i32b(corr), kstr("killer"), body.to_vec()]);
    cat(&[i32b(payload.len() as i32), payload])
}

fn resp_frame(corr: i32, body: &[u8]) -> Vec<u8> {
    cat(&[i32b(4 + body.len() as i32), i32b(corr), body.to_vec()])
}

fn api_versions_req(corr: i32) -> Vec<u8> {
    req_frame(18, 0, corr, &[])
}

fn api_versions_resp(corr: i32, ranges: &[(i16, i16, i16)]) -> Vec<u8> {
    let mut b = cat(&[i16b(0), i32b(ranges.len() as i32)]);
    for (k, lo, hi) in ranges {
        b.extend(cat(&[i16b(*k), i16b(*lo), i16b(*hi)]));
    }
    resp_frame(corr, &b)
}

const GOOD_RANGES: &[(i16, i16, i16)] = &[(0, 3, 9), (1, 4, 13), (2, 1, 7), (3, 4, 12), (18, 0, 3)];

fn metadata_req(corr: i32, topic: Option<&str>) -> Vec<u8> {
    let body = match topic {
        Some(t) => cat(&[i32b(1), kstr(t), vec![0]]),
        None => cat(&[i32b(-1), vec![0]]),
    };
    req_frame(3, 4, corr, &body)
}

/// Metadata v4 response: one broker `id` at `port`, and the given topics (name, partitions, leader id).
fn metadata_resp(corr: i32, id: i32, port: u16, topics: &[(&str, i32, i32)]) -> Vec<u8> {
    let mut b = cat(&[
        i32b(0),
        i32b(1),
        i32b(id),
        kstr("127.0.0.1"),
        i32b(i32::from(port)),
        i16b(-1),
    ]);
    b.extend(cat(&[i16b(-1), i32b(id), i32b(topics.len() as i32)]));
    for (name, parts, leader) in topics {
        b.extend(cat(&[i16b(0), kstr(name), vec![0], i32b(*parts)]));
        for p in 0..*parts {
            b.extend(cat(&[
                i16b(0),
                i32b(p),
                i32b(*leader),
                i32b(1),
                i32b(*leader),
                i32b(1),
                i32b(*leader),
            ]));
        }
    }
    resp_frame(corr, &b)
}

fn produce_req(corr: i32, acks: i16, topic: &str, part: i32, records: &[u8]) -> Vec<u8> {
    let body = cat(&[
        i16b(-1),
        i16b(acks),
        i32b(10_000),
        i32b(1),
        kstr(topic),
        i32b(1),
        i32b(part),
        i32b(records.len() as i32),
        records.to_vec(),
    ]);
    req_frame(0, 3, corr, &body)
}

fn produce_resp(corr: i32, topic: &str, part: i32, err: i16, base: i64) -> Vec<u8> {
    let body = cat(&[
        i32b(1),
        kstr(topic),
        i32b(1),
        i32b(part),
        i16b(err),
        i64b(base),
        i64b(-1),
        i32b(0),
    ]);
    resp_frame(corr, &body)
}

fn fetch_req(corr: i32, topic: &str, part: i32, offset: i64, max_bytes: i32) -> Vec<u8> {
    let body = cat(&[
        i32b(-1),
        i32b(500),
        i32b(1),
        i32b(max_bytes),
        vec![0],
        i32b(1),
        kstr(topic),
        i32b(1),
        i32b(part),
        i64b(offset),
        i32b(max_bytes),
    ]);
    req_frame(1, 4, corr, &body)
}

fn fetch_resp(corr: i32, topic: &str, part: i32, err: i16, high: i64, aborted: i32, records: &[u8]) -> Vec<u8> {
    let mut body = cat(&[
        i32b(0),
        i32b(1),
        kstr(topic),
        i32b(1),
        i32b(part),
        i16b(err),
        i64b(high),
        i64b(high),
        i32b(aborted),
    ]);
    for _ in 0..aborted.max(0) {
        body.extend(cat(&[i64b(7), i64b(0)]));
    }
    body.extend(cat(&[i32b(records.len() as i32), records.to_vec()]));
    resp_frame(corr, &body)
}

fn offsets_req(corr: i32, topic: &str, part: i32, ts: i64) -> Vec<u8> {
    let body = cat(&[i32b(-1), i32b(1), kstr(topic), i32b(1), i32b(part), i64b(ts)]);
    req_frame(2, 1, corr, &body)
}

fn offsets_resp(corr: i32, topic: &str, part: i32, err: i16, offset: i64) -> Vec<u8> {
    let body = cat(&[
        i32b(1),
        kstr(topic),
        i32b(1),
        i32b(part),
        i16b(err),
        i64b(-1),
        i64b(offset),
    ]);
    resp_frame(corr, &body)
}

// ---------------------------------------------------------------------------------------------------------------
// fake broker

struct Step {
    expect: Vec<u8>,
    reply: Vec<u8>,
}

fn step(expect: Vec<u8>, reply: Vec<u8>) -> Step {
    Step { expect, reply }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    /// read until the client closes the connection
    Drain,
    /// close the socket at once
    Hangup,
}

type Server = JoinHandle<Result<(), String>>;

/// Accept one connection per script, in order. For each step read exactly the expected bytes (a mismatch ends the
/// server with an error that names the first differing byte), then write the reply.
fn serve(scripts: Vec<Vec<Step>>, end: End) -> (u16, Server) {
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        for steps in scripts {
            let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
            c.set_read_timeout(Some(Duration::from_secs(5)))
                .map_err(|e| e.to_string())?;
            for (i, st) in steps.iter().enumerate() {
                let mut got = vec![0u8; st.expect.len()];
                c.read_exact(&mut got).map_err(|e| format!("step {i}: {e}"))?;
                if got != st.expect {
                    let at = got.iter().zip(&st.expect).position(|(a, b)| a != b).unwrap_or(0);
                    return Err(format!(
                        "step {i}: request differs at byte {at}: expected {:02x?}, got {:02x?}",
                        &st.expect[at..(at + 8).min(st.expect.len())],
                        &got[at..(at + 8).min(got.len())]
                    ));
                }
                c.write_all(&st.reply).map_err(|e| e.to_string())?;
            }
            if end == End::Drain {
                let mut rest = Vec::new();
                let _ = c.read_to_end(&mut rest);
                if !rest.is_empty() {
                    return Err(format!("{} unexpected bytes after the last step", rest.len()));
                }
            }
        }
        Ok(())
    });
    (port, h)
}

fn join(h: Server) {
    h.join()
        .unwrap_or_else(|_| panic!("fake broker panicked"))
        .unwrap_or_else(|e| panic!("fake broker: {e}"));
}

fn bootstrap(port: u16) -> Value {
    s(&format!("127.0.0.1:{port}"))
}

/// One fake that is both bootstrap and leader (node 5): connect (corr 1), then metadata for `topic` (corr 2); the
/// steps in `rest` start at correlation id 3.
fn single(topic: &str, parts: i32, rest: Vec<Step>) -> (u16, Server, i32) {
    let (port, h) = serve_single(topic, parts, rest);
    (port, h, 3)
}

fn serve_single(topic: &str, parts: i32, rest: Vec<Step>) -> (u16, Server) {
    // the port must be known to build the metadata reply, so reserve it first
    let (l, port) = listen();
    let topic = topic.to_string();
    let h = std::thread::spawn(move || {
        let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let mut steps = vec![
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(
                metadata_req(2, Some(&topic)),
                metadata_resp(2, 5, port, &[(topic.as_str(), parts, 5)]),
            ),
        ];
        steps.extend(rest);
        for (i, st) in steps.iter().enumerate() {
            let mut got = vec![0u8; st.expect.len()];
            c.read_exact(&mut got).map_err(|e| format!("step {i}: {e}"))?;
            if got != st.expect {
                let at = got.iter().zip(&st.expect).position(|(a, b)| a != b).unwrap_or(0);
                return Err(format!(
                    "step {i}: request differs at byte {at}: expected {:02x?}, got {:02x?}",
                    &st.expect[at..(at + 8).min(st.expect.len())],
                    &got[at..(at + 8).min(got.len())]
                ));
            }
            c.write_all(&st.reply).map_err(|e| e.to_string())?;
        }
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
        if rest.is_empty() {
            Ok(())
        } else {
            Err(format!("{} unexpected bytes after the last step", rest.len()))
        }
    });
    (port, h)
}

// ---------------------------------------------------------------------------------------------------------------
// tests against the fake broker

#[test]
fn connect_lists_topics_sorted_with_partition_counts() {
    let body = cat(&[
        i32b(0),
        i32b(1),
        i32b(5),
        kstr("127.0.0.1"),
        i32b(9092),
        i16b(-1),
        kstr("cluster-1"),
        i32b(5),
        i32b(2),
        i16b(0),
        kstr("zeta"),
        vec![0],
        i32b(1),
        i16b(0),
        i32b(0),
        i32b(5),
        i32b(0),
        i32b(0),
        i16b(0),
        kstr("__consumer_offsets"),
        vec![1],
        i32b(0),
    ]);
    let md = resp_frame(2, &body);
    let (port, h) = serve(
        vec![vec![
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(metadata_req(2, None), md),
        ]],
        End::Drain,
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let topics = ok(call("kafka_topics", std::slice::from_ref(&k)));
    assert_eq!(
        show(&topics),
        "[{name: __consumer_offsets, partitions: 0, internal: true}, {name: zeta, partitions: 1, internal: false}]"
    );
    assert_eq!(call("kafka_close", &[k]), Ok(Value::Bool(true)));
    join(h);
}

#[test]
fn produce_goes_to_the_leader_with_exact_bytes_and_returns_the_base_offset() {
    let msgs = [
        M {
            key: Some(b"k1"),
            value: Some(b"hello"),
            headers: vec![("src", Some(b"demo")), ("none", None)],
            ts: 1_700_000_000_000,
        },
        m(None, Some(b"12.5"), 1_700_000_000_007),
        m(Some(b"gone"), None, 1_700_000_000_007),
    ];
    let expected_batch = batch(0, &msgs);
    // bootstrap broker: ApiVersions (corr 1), Metadata (corr 2); leader (node 5, another port): corr 3 and 4
    let (leader_l, leader_port) = listen();
    let leader = std::thread::spawn(move || {
        let (mut c, _) = leader_l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let steps = [
            step(api_versions_req(3), api_versions_resp(3, GOOD_RANGES)),
            step(
                produce_req(4, 1, "t1", 1, &expected_batch),
                produce_resp(4, "t1", 1, 0, 42),
            ),
        ];
        for (i, st) in steps.iter().enumerate() {
            let mut got = vec![0u8; st.expect.len()];
            c.read_exact(&mut got).map_err(|e| format!("leader step {i}: {e}"))?;
            if got != st.expect {
                let at = got.iter().zip(&st.expect).position(|(a, b)| a != b).unwrap_or(0);
                return Err(format!("leader step {i}: differs at byte {at}"));
            }
            c.write_all(&st.reply).map_err(|e| e.to_string())?;
        }
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
        Ok(())
    });
    let (port, h) = serve(
        vec![vec![
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(
                metadata_req(2, Some("t1")),
                metadata_resp(2, 5, leader_port, &[("t1", 2, 5)]),
            ),
        ]],
        End::Drain,
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let messages = list(vec![
        dict(&[
            ("key", s("k1")),
            ("value", s("hello")),
            ("headers", dict(&[("src", s("demo")), ("none", Value::Null)])),
            ("timestamp", num(1_700_000_000_000.0)),
        ]),
        dict(&[("value", num(12.5)), ("timestamp", num(1_700_000_000_007.0))]),
        dict(&[
            ("key", s("gone")),
            ("value", Value::Null),
            ("timestamp", num(1_700_000_000_007.0)),
        ]),
    ]);
    let base = ok(call("kafka_produce", &[k.clone(), s("t1"), num(1.0), messages]));
    assert_eq!(show(&base), "42");
    call("kafka_close", &[k]).unwrap_or_else(|e| panic!("{e}"));
    join(h);
    leader
        .join()
        .unwrap_or_else(|_| panic!("leader panicked"))
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn acks_all_and_plain_string_messages() {
    let now_before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    // the timestamp of a plain message is "now", so the reply is built after the request arrives
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let mut pre = |expect: Vec<u8>, reply: Vec<u8>| -> Result<(), String> {
            let mut got = vec![0u8; expect.len()];
            c.read_exact(&mut got).map_err(|e| e.to_string())?;
            if got != expect {
                return Err("request differs".to_string());
            }
            c.write_all(&reply).map_err(|e| e.to_string())
        };
        pre(api_versions_req(1), api_versions_resp(1, GOOD_RANGES))?;
        pre(metadata_req(2, Some("t1")), metadata_resp(2, 5, port, &[("t1", 1, 5)]))?;
        // produce: read the whole frame, then check it field by field
        let mut len = [0u8; 4];
        c.read_exact(&mut len).map_err(|e| e.to_string())?;
        let mut frame = vec![0u8; u32::from_be_bytes(len) as usize];
        c.read_exact(&mut frame).map_err(|e| e.to_string())?;
        // header: key 0, version 3, correlation 3, "killer"; body: null txn id, acks -1, timeout
        let head = cat(&[
            i16b(0),
            i16b(3),
            i32b(3),
            kstr("killer"),
            i16b(-1),
            i16b(-1),
            i32b(10_000),
        ]);
        if frame[..head.len()] != head[..] {
            return Err(format!("bad produce header {:02x?}", &frame[..head.len()]));
        }
        // the batch starts after: topics(4) name(4) partitions(4) index(4) size(4)
        let at = head.len() + 4 + 4 + 4 + 4 + 4;
        let recs = &frame[at..];
        let ts = i64::from_be_bytes(recs[27..35].try_into().map_err(|_| "ts".to_string())?);
        let expected = batch(0, &[m(None, Some(b"a"), ts), m(None, Some(b"b"), ts)]);
        if recs != expected.as_slice() {
            return Err("batch differs".to_string());
        }
        if ts < now_before || ts > now_before + 60_000 {
            return Err(format!("timestamp {ts} is not 'now'"));
        }
        c.write_all(&produce_resp(3, "t1", 0, 0, 7))
            .map_err(|e| e.to_string())?;
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
        Ok(())
    });
    let k = ok(call("kafka_connect", &[bootstrap(port), dict(&[("acks", s("all"))])]));
    let base = ok(call(
        "kafka_produce",
        &[k.clone(), s("t1"), num(0.0), list(vec![s("a"), s("b")])],
    ));
    assert_eq!(show(&base), "7");
    let _ = call("kafka_close", &[k]);
    h.join()
        .unwrap_or_else(|_| panic!("panicked"))
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn fetch_decodes_batches_headers_nulls_and_ignores_a_partial_last_batch() {
    let first = batch(
        10,
        &[
            M {
                key: Some(b"k"),
                value: Some("h\u{e9}llo".as_bytes()),
                headers: vec![("a", Some(b"1")), ("b", None)],
                ts: 1_700_000_000_000,
            },
            m(None, None, 1_700_000_000_001),
        ],
    );
    let second = batch(12, &[m(Some(b"z"), Some(b"last"), 1_700_000_000_050)]);
    let third = batch(13, &[m(None, Some(b"cut off"), 1_700_000_000_051)]);
    let mut records = first;
    records.extend(second);
    records.extend(&third[..third.len() - 5]);
    let (port, h, _) = single(
        "t1",
        1,
        vec![step(
            fetch_req(3, "t1", 0, 11, 65_536),
            fetch_resp(3, "t1", 0, 0, 14, 2, &records),
        )],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let out = ok(call(
        "kafka_fetch",
        &[k.clone(), s("t1"), num(0.0), num(11.0), num(65_536.0)],
    ));
    // offset 10 is before the requested 11 (it shares a batch with 11), so it is dropped
    assert_eq!(
        show(&out),
        "[{offset: 11, timestamp: 1700000000001, key: null, value: null, headers: {}}, \
         {offset: 12, timestamp: 1700000000050, key: z, value: last, headers: {}}]"
    );
    let _ = call("kafka_close", &[k]);
    join(h);

    // headers and non-ASCII text
    let recs = batch(
        0,
        &[M {
            key: Some(b"k"),
            value: Some("h\u{e9}llo".as_bytes()),
            headers: vec![("a", Some(b"1")), ("b", None)],
            ts: 5,
        }],
    );
    let (port, h, _) = single(
        "t1",
        1,
        vec![step(
            fetch_req(3, "t1", 0, 0, 1_048_576),
            fetch_resp(3, "t1", 0, 0, 1, -1, &recs),
        )],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let out = ok(call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(0.0)]));
    assert_eq!(
        show(&out),
        "[{offset: 0, timestamp: 5, key: k, value: h\u{e9}llo, headers: {a: 1, b: null}}]"
    );
    let _ = call("kafka_close", &[k]);
    join(h);
}

#[test]
fn an_empty_fetch_and_aborted_transaction_lists_are_fine() {
    let (port, h, _) = single(
        "t1",
        1,
        vec![
            step(
                fetch_req(3, "t1", 0, 5, 1_048_576),
                fetch_resp(3, "t1", 0, 0, 5, 0, &[]),
            ),
            step(
                fetch_req(4, "t1", 0, 5, 1_048_576),
                fetch_resp(4, "t1", 0, 0, 5, 2, &[]),
            ),
        ],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    for _ in 0..2 {
        let out = ok(call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(5.0)]));
        assert_eq!(show(&out), "[]");
    }
    let _ = call("kafka_close", &[k]);
    join(h);
}

#[test]
fn offsets_asks_for_earliest_and_latest() {
    let (port, h, _) = single(
        "t1",
        1,
        vec![
            step(offsets_req(3, "t1", 0, -2), offsets_resp(3, "t1", 0, 0, 100)),
            step(offsets_req(4, "t1", 0, -1), offsets_resp(4, "t1", 0, 0, 250)),
        ],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let out = ok(call("kafka_offsets", &[k.clone(), s("t1"), num(0.0)]));
    assert_eq!(show(&out), "{earliest: 100, latest: 250}");
    let _ = call("kafka_close", &[k]);
    join(h);
}

#[test]
fn a_moved_leader_refreshes_the_metadata_and_retries() {
    let msgs = [m(None, Some(b"x"), 1)];
    let b = batch(0, &msgs);
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let steps = [
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(metadata_req(2, Some("t1")), metadata_resp(2, 5, port, &[("t1", 1, 5)])),
            step(produce_req(3, 1, "t1", 0, &b), produce_resp(3, "t1", 0, 6, -1)),
            step(metadata_req(4, Some("t1")), metadata_resp(4, 5, port, &[("t1", 1, 5)])),
            step(produce_req(5, 1, "t1", 0, &b), produce_resp(5, "t1", 0, 0, 9)),
        ];
        for (i, st) in steps.iter().enumerate() {
            let mut got = vec![0u8; st.expect.len()];
            c.read_exact(&mut got).map_err(|e| format!("step {i}: {e}"))?;
            if got != st.expect {
                return Err(format!("step {i}: request differs"));
            }
            c.write_all(&st.reply).map_err(|e| e.to_string())?;
        }
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
        Ok(())
    });
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let base = ok(call(
        "kafka_produce",
        &[
            k.clone(),
            s("t1"),
            num(0.0),
            list(vec![dict(&[("value", s("x")), ("timestamp", num(1.0))])]),
        ],
    ));
    assert_eq!(show(&base), "9");
    let _ = call("kafka_close", &[k]);
    h.join()
        .unwrap_or_else(|_| panic!("panicked"))
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn broker_errors_become_named_errors() {
    let b = batch(0, &[m(None, Some(b"x"), 1)]);
    let msg = || list(vec![dict(&[("value", s("x")), ("timestamp", num(1.0))])]);
    // produce: MESSAGE_TOO_LARGE
    let (port, h, _) = single(
        "t1",
        1,
        vec![step(produce_req(3, 1, "t1", 0, &b), produce_resp(3, "t1", 0, 10, -1))],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let e = call("kafka_produce", &[k.clone(), s("t1"), num(0.0), msg()]).unwrap_err();
    assert!(e.contains("MESSAGE_TOO_LARGE"), "{e}");
    let _ = call("kafka_close", &[k]);
    join(h);
    // fetch: OFFSET_OUT_OF_RANGE says where the log ends
    let (port, h, _) = single(
        "t1",
        1,
        vec![step(
            fetch_req(3, "t1", 0, 99, 1_048_576),
            fetch_resp(3, "t1", 0, 1, 10, -1, &[]),
        )],
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let e = call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(99.0)]).unwrap_err();
    assert!(e.contains("OFFSET_OUT_OF_RANGE") && e.contains("offset 10"), "{e}");
    let _ = call("kafka_close", &[k]);
    join(h);
    // a partition that does not exist
    let (port, h, _) = single("t1", 2, vec![]);
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let e = call("kafka_produce", &[k.clone(), s("t1"), num(5.0), msg()]).unwrap_err();
    assert!(e.contains("2 partition(s)") && e.contains("no partition 5"), "{e}");
    let _ = call("kafka_close", &[k]);
    join(h);
    // an unknown topic
    let body = cat(&[
        i32b(0),
        i32b(1),
        i32b(5),
        kstr("127.0.0.1"),
        i32b(9092),
        i16b(-1),
        i16b(-1),
        i32b(5),
        i32b(1),
        i16b(3),
        kstr("nope"),
        vec![0],
        i32b(0),
    ]);
    let (port, h) = serve(
        vec![vec![
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(metadata_req(2, Some("nope")), resp_frame(2, &body)),
        ]],
        End::Drain,
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    let e = call("kafka_produce", &[k.clone(), s("nope"), num(0.0), msg()]).unwrap_err();
    assert!(e.contains("UNKNOWN_TOPIC_OR_PARTITION"), "{e}");
    let _ = call("kafka_close", &[k]);
    join(h);
}

#[test]
fn a_broker_that_hangs_up_at_once_is_an_error() {
    let (port, h) = serve(vec![vec![]], End::Hangup);
    let e = call("kafka_connect", &[bootstrap(port)]).unwrap_err();
    assert!(e.contains("kafka_connect"), "{e}");
    join(h);
}

#[test]
fn a_broker_without_the_needed_versions_is_refused_with_what_it_offers() {
    for (ranges, needle) in [
        (
            &[(0i16, 0i16, 2i16), (1, 4, 13), (2, 1, 7), (3, 4, 12)][..],
            "Produce v0 to v2",
        ),
        (&[(0, 3, 9), (1, 0, 3), (2, 1, 7), (3, 4, 12)][..], "Fetch v0 to v3"),
        (&[(0, 3, 9), (1, 4, 13), (2, 1, 7)][..], "does not offer Metadata"),
    ] {
        let (port, h) = serve(
            vec![vec![step(api_versions_req(1), api_versions_resp(1, ranges))]],
            End::Drain,
        );
        let e = call("kafka_connect", &[bootstrap(port)]).unwrap_err();
        assert!(e.contains(needle), "{e}");
        join(h);
    }
}

/// A frame that is wrong in some way must end in an error, never a panic or a hang, and the next call must work
/// again: on the same connection when the frame was well formed but its content was bad, on a fresh one when the
/// framing itself was broken (the client drops such a connection).
fn hostile(reply_to_fetch: Vec<u8>, needle: &str) {
    hostile_with(reply_to_fetch, needle, false);
}

/// `close`: the broker hangs up right after the reply.
fn hostile_with(reply_to_fetch: Vec<u8>, needle: &str, close: bool) {
    let (l, port) = listen();
    let good = |corr: i32| fetch_resp(corr, "t1", 0, 0, 1, -1, &batch(0, &[m(None, Some(b"after"), 9)]));
    let h = std::thread::spawn(move || -> Result<(), String> {
        let read = |c: &mut std::net::TcpStream, n: usize| -> Result<Vec<u8>, String> {
            let mut b = vec![0u8; n];
            c.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(b)
        };
        let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        read(&mut c, api_versions_req(1).len())?;
        c.write_all(&api_versions_resp(1, GOOD_RANGES))
            .map_err(|e| e.to_string())?;
        read(&mut c, metadata_req(2, Some("t1")).len())?;
        c.write_all(&metadata_resp(2, 5, port, &[("t1", 1, 5)]))
            .map_err(|e| e.to_string())?;
        read(&mut c, fetch_req(3, "t1", 0, 0, 1_048_576).len())?;
        c.write_all(&reply_to_fetch).map_err(|e| e.to_string())?;
        if close {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
        let same = fetch_req(4, "t1", 0, 0, 1_048_576);
        match read(&mut c, same.len()) {
            Ok(got) => {
                // the connection was kept: the next fetch arrives on it
                if got != same {
                    return Err("the retry on the kept connection differs".to_string());
                }
                c.write_all(&good(4)).map_err(|e| e.to_string())?;
                let mut rest = Vec::new();
                let _ = c.read_to_end(&mut rest);
            }
            Err(_) => {
                let (mut c2, _) = l.accept().map_err(|e| e.to_string())?;
                c2.set_read_timeout(Some(Duration::from_secs(5)))
                    .map_err(|e| e.to_string())?;
                read(&mut c2, api_versions_req(4).len())?;
                c2.write_all(&api_versions_resp(4, GOOD_RANGES))
                    .map_err(|e| e.to_string())?;
                let f2 = fetch_req(5, "t1", 0, 0, 1_048_576);
                if read(&mut c2, f2.len())? != f2 {
                    return Err("the fetch on the new connection differs".to_string());
                }
                c2.write_all(&good(5)).map_err(|e| e.to_string())?;
                let mut rest = Vec::new();
                let _ = c2.read_to_end(&mut rest);
            }
        }
        Ok(())
    });
    let k = ok(call(
        "kafka_connect",
        &[bootstrap(port), dict(&[("timeout_ms", num(2000.0))])],
    ));
    let t0 = Instant::now();
    let e = call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(0.0)]).unwrap_err();
    assert!(e.contains(needle), "wanted '{needle}' in: {e}");
    assert!(t0.elapsed() < Duration::from_secs(4), "took {:?}", t0.elapsed());
    let out = ok(call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(0.0)]));
    assert!(show(&out).contains("value: after"), "{}", show(&out));
    let _ = call("kafka_close", &[k]);
    h.join()
        .unwrap_or_else(|_| panic!("panicked"))
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn truncated_oversized_mismatched_and_garbage_responses_are_errors() {
    let good = fetch_resp(3, "t1", 0, 0, 1, -1, &batch(0, &[m(None, Some(b"x"), 1)]));
    // closed in the middle of a frame
    hostile_with(good[..good.len() - 3].to_vec(), "closed the connection", true);
    // a frame length that claims far more than allowed, and a negative one
    hostile(i32b(i32::MAX), "announced a response");
    hostile(i32b(-5), "announced a response");
    hostile(i32b(2), "announced a response");
    // a wrong correlation id
    let mut wrong = good.clone();
    wrong[4..8].copy_from_slice(&99i32.to_be_bytes());
    hostile(wrong, "correlation id 99");
    // arrays that claim more elements than bytes
    hostile(resp_frame(3, &cat(&[i32b(0), i32b(i32::MAX)])), "bad array length");
    hostile(resp_frame(3, &cat(&[i32b(0), i32b(-3)])), "bad array length");
    // a record set that claims more bytes than the frame holds
    let mut body = cat(&[
        i32b(0),
        i32b(1),
        kstr("t1"),
        i32b(1),
        i32b(0),
        i16b(0),
        i64b(1),
        i64b(1),
        i32b(-1),
    ]);
    body.extend(i32b(1 << 30));
    hostile(resp_frame(3, &body), "truncated");
    // a corrupt batch and a compressed one
    let mut corrupt = batch(0, &[m(None, Some(b"x"), 1)]);
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0x40;
    hostile(fetch_resp(3, "t1", 0, 0, 1, -1, &corrupt), "CRC-32C");
    for (code, name) in [(1i16, "gzip"), (2, "snappy"), (3, "lz4"), (4, "zstd")] {
        let comp = batch_with(0, &[m(None, Some(b"x"), 1)], code);
        hostile(fetch_resp(3, "t1", 0, 0, 1, -1, &comp), name);
    }
    // an old message format
    let mut v1 = batch(0, &[m(None, Some(b"x"), 1)]);
    v1[16] = 1;
    hostile(fetch_resp(3, "t1", 0, 0, 1, -1, &v1), "magic 1");
    // pure garbage
    hostile(
        vec![0xde, 0xad, 0xbe, 0xef, 0, 0, 0, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        "announced a response",
    );
}

#[test]
fn a_silent_broker_hits_the_deadline_instead_of_hanging() {
    let (port, h) = serve(
        vec![vec![
            step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES)),
            step(metadata_req(2, None), vec![]),
        ]],
        End::Drain,
    );
    let k = ok(call(
        "kafka_connect",
        &[bootstrap(port), dict(&[("timeout_ms", num(400.0))])],
    ));
    let t0 = Instant::now();
    let e = call("kafka_topics", std::slice::from_ref(&k)).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(4), "took {:?}", t0.elapsed());
    let _ = call("kafka_close", &[k]);
    join(h);
}

#[test]
fn a_broker_trickling_bytes_cannot_stretch_the_deadline() {
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        if let Ok((mut c, _)) = l.accept() {
            let mut buf = vec![0u8; api_versions_req(1).len()];
            let _ = c.read_exact(&mut buf);
            let _ = c.write_all(&i32b(1000));
            for _ in 0..60 {
                std::thread::sleep(Duration::from_millis(100));
                if c.write_all(&[0]).is_err() {
                    break;
                }
            }
        }
    });
    let t0 = Instant::now();
    let e = call("kafka_connect", &[bootstrap(port), dict(&[("timeout_ms", num(500.0))])]).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
    let _ = h.join();
}

#[test]
fn connection_failures_and_bad_arguments_are_errors() {
    let (l, port) = listen();
    drop(l);
    let e = call(
        "kafka_connect",
        &[bootstrap(port), dict(&[("connect_timeout_ms", num(2000.0))])],
    )
    .unwrap_err();
    assert!(e.contains("cannot connect"), "{e}");
    for (args, needle) in [
        (vec![num(1.0)], "bootstrap"),
        (vec![s("SSL://h:9093")], "not supported"),
        (vec![s("")], "empty"),
        (vec![s("h:99999")], "bad port"),
        (vec![s("127.0.0.1:1"), s("x")], "options must be a dict"),
        (vec![s("127.0.0.1:1"), dict(&[("acks", num(0.0))])], "acks"),
    ] {
        let e = call("kafka_connect", &args).unwrap_err();
        assert!(e.contains(needle), "{e}");
    }
    let (port, h) = serve(
        vec![vec![step(api_versions_req(1), api_versions_resp(1, GOOD_RANGES))]],
        End::Drain,
    );
    let k = ok(call("kafka_connect", &[bootstrap(port)]));
    for (name, args, needle) in [
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(0.0), list(vec![])],
            "between 1 and",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(0.0), s("x")],
            "list of messages",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(-1.0), list(vec![s("x")])],
            "partition",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s(""), num(0.0), list(vec![s("x")])],
            "topic",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(0.0), list(vec![Value::Bool(true)])],
            "message 1",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(0.0), list(vec![dict(&[("bogus", num(1.0))])])],
            "unknown field",
        ),
        (
            "kafka_produce",
            vec![k.clone(), s("t1"), num(0.0), list(vec![dict(&[("headers", s("x"))])])],
            "headers must be",
        ),
        ("kafka_fetch", vec![k.clone(), s("t1"), num(0.0), num(-1.0)], "offset"),
        (
            "kafka_fetch",
            vec![k.clone(), s("t1"), num(0.0), num(0.0), num(0.0)],
            "max_bytes",
        ),
        (
            "kafka_fetch",
            vec![k.clone(), s("t1"), num(0.0), num(0.0), num(1e12)],
            "max_bytes",
        ),
        ("kafka_offsets", vec![k.clone(), s("t1"), num(0.5)], "partition"),
        ("kafka_topics", vec![num(999.0)], "not an open Kafka connection"),
        ("kafka_topics", vec![s("x")], "connection from kafka_connect"),
    ] {
        let e = call(name, &args).unwrap_err();
        assert!(e.contains(needle), "{name}: {e}");
    }
    assert_eq!(call("kafka_close", std::slice::from_ref(&k)), Ok(Value::Bool(true)));
    assert_eq!(call("kafka_close", &[k]), Ok(Value::Bool(false)));
    join(h);
}

#[test]
fn arbitrary_arguments_never_panic() {
    let values = [
        Value::Null,
        Value::Bool(true),
        num(f64::NAN),
        num(-1.0),
        num(1e300),
        s(""),
        s("\0"),
        s(&"a".repeat(3000)),
        list(vec![]),
        list(vec![list(vec![Value::Null, num(f64::NAN)])]),
        dict(&[("timeout_ms", s("x"))]),
    ];
    for name in killer_native::kafka_native::NAMES {
        for v in &values {
            for args in [
                vec![v.clone()],
                vec![v.clone(), v.clone()],
                vec![num(1.0), v.clone()],
                vec![num(1.0), v.clone(), v.clone()],
                vec![num(1.0), s("t"), v.clone(), v.clone()],
                vec![num(1.0), s("t"), num(0.0), v.clone(), v.clone()],
            ] {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(name, &args)));
                assert!(r.is_ok(), "{name} panicked on {args:?}");
            }
        }
    }
}

#[test]
fn network_capability_is_required() {
    let _g = CapabilityScopeGuard::install(CapabilitySet::restricted());
    for (name, args) in [
        ("kafka_connect", vec![s("127.0.0.1:20001")]),
        ("kafka_topics", vec![num(1.0)]),
        ("kafka_produce", vec![num(1.0), s("t"), num(0.0), list(vec![s("x")])]),
        ("kafka_fetch", vec![num(1.0), s("t"), num(0.0), num(0.0)]),
        ("kafka_offsets", vec![num(1.0), s("t"), num(0.0)]),
        ("kafka_close", vec![num(1.0)]),
    ] {
        let e = call(name, &args).unwrap_err();
        assert!(e.contains("Capability denied"), "{name}: {e}");
    }
}

fn run_script(src: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_kafka_{}_{}",
        std::process::id(),
        NEXT_PORT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap_or_default();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap_or_default();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .output();
    let _ = std::fs::remove_dir_all(&dir);
    match out {
        Ok(o) => (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"),
            String::from_utf8_lossy(&o.stderr).replace("\r\n", "\n"),
        ),
        Err(e) => (false, String::new(), e.to_string()),
    }
}

#[test]
fn killer_script_end_to_end_against_the_fake_broker() {
    let b = batch(
        0,
        &[M {
            key: Some(b"k"),
            value: Some(b"v"),
            headers: vec![("h", Some(b"1"))],
            ts: 1_700_000_000_000,
        }],
    );
    let (port, h, _) = single(
        "t1",
        1,
        vec![
            step(produce_req(3, 1, "t1", 0, &b), produce_resp(3, "t1", 0, 0, 20)),
            step(
                fetch_req(4, "t1", 0, 20, 1_048_576),
                fetch_resp(
                    4,
                    "t1",
                    0,
                    0,
                    21,
                    -1,
                    &batch(
                        20,
                        &[M {
                            key: Some(b"k"),
                            value: Some(b"v"),
                            headers: vec![("h", Some(b"1"))],
                            ts: 1_700_000_000_000,
                        }],
                    ),
                ),
            ),
            step(offsets_req(5, "t1", 0, -2), offsets_resp(5, "t1", 0, 0, 0)),
            step(offsets_req(6, "t1", 0, -1), offsets_resp(6, "t1", 0, 0, 21)),
        ],
    );
    let src = format!(
        r#"k = kafka_connect("127.0.0.1:{port}")
base = kafka_produce(k, "t1", 0, [{{"key": "k", "value": "v", "headers": {{"h": 1}}, "timestamp": 1700000000000}}])
println(base)
for m in kafka_fetch(k, "t1", 0, base) {{
  println(m["offset"], m["key"], m["value"], m["headers"]["h"], m["timestamp"])
}}
o = kafka_offsets(k, "t1", 0)
println(o["earliest"], o["latest"])
println(kafka_close(k))
"#
    );
    let (ok_run, out, err) = run_script(&src);
    assert!(ok_run, "{err}");
    assert_eq!(out.trim_end(), "20\n20 k v 1 1700000000000\n0 21\ntrue");
    join(h);
}

// ---------------------------------------------------------------------------------------------------------------
// the reference broker built on Apache Kafka's own protocol classes

struct Child {
    child: std::process::Child,
    port: u16,
    lines: Arc<Mutex<Vec<String>>>,
    dir: std::path::PathBuf,
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn find_java_tool(tool: &str) -> Option<std::path::PathBuf> {
    let exe = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    };
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(h) = std::env::var("JAVA_HOME") {
        roots.push(std::path::Path::new(&h).join("bin"));
    }
    if let Ok(p) = std::env::var("PATH") {
        roots.extend(std::env::split_paths(&p));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        if let Ok(rd) = std::fs::read_dir(std::path::Path::new(&home).join(".java")) {
            roots.extend(rd.flatten().map(|e| e.path().join("bin")));
        }
    }
    roots.into_iter().map(|r| r.join(&exe)).find(|p| p.is_file())
}

fn kafka_classpath() -> Option<String> {
    if let Ok(cp) = std::env::var("KILLER_KAFKA_CLASSPATH") {
        return Some(cp);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let m2 = std::path::Path::new(&home).join(".m2").join("repository");
    let clients = m2.join("org/apache/kafka/kafka-clients/3.4.1/kafka-clients-3.4.1.jar");
    let slf4j = m2.join("org/slf4j/slf4j-api/2.0.7/slf4j-api-2.0.7.jar");
    if clients.is_file() && slf4j.is_file() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        return Some(format!("{}{sep}{}", clients.display(), slf4j.display()));
    }
    None
}

/// Compile and start RefBroker, or None (with a note) when there is no JDK or no kafka-clients jar.
fn start_reference(mode: &str, min_produce: &str) -> Option<Child> {
    let (Some(javac), Some(java), Some(cp)) = (find_java_tool("javac"), find_java_tool("java"), kafka_classpath())
    else {
        eprintln!("skipped: no JDK or kafka-clients/slf4j-api jars (set KILLER_KAFKA_CLASSPATH)");
        return None;
    };
    let dir = std::env::temp_dir().join(format!(
        "killer_kref_{}_{}",
        std::process::id(),
        NEXT_PORT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).ok()?;
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kafka_ref/RefBroker.java");
    let st = std::process::Command::new(javac)
        .args(["-cp", &cp, "-d"])
        .arg(&dir)
        .arg(&src)
        .status()
        .ok()?;
    if !st.success() {
        eprintln!("skipped: RefBroker.java did not compile with this classpath");
        let _ = std::fs::remove_dir_all(&dir);
        return None;
    }
    let (l, port) = listen();
    drop(l);
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut child = std::process::Command::new(java)
        .arg("-cp")
        .arg(format!("{}{sep}{cp}", dir.display()))
        .arg("RefBroker")
        .arg(port.to_string())
        .arg(mode)
        .arg(min_produce)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let lines = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = lines.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if line.starts_with("READY") {
                let _ = tx.send(());
            } else if let Ok(mut g) = sink.lock() {
                g.push(line);
            }
        }
    });
    if rx.recv_timeout(Duration::from_secs(30)).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("skipped: the reference broker did not start");
        let _ = std::fs::remove_dir_all(&dir);
        return None;
    }
    Some(Child {
        child,
        port,
        lines,
        dir,
    })
}

fn requests(c: &Child) -> Vec<(String, String)> {
    let g = c.lines.lock().map(|g| g.clone()).unwrap_or_default();
    g.iter()
        .filter_map(|l| {
            let mut it = l.split(' ');
            (it.next() == Some("REQ"))
                .then(|| (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string()))
        })
        .collect()
}

#[test]
fn reference_codecs_when_kafka_clients_is_available() {
    let Some(rb) = start_reference("none", "0") else { return };
    let k = ok(call("kafka_connect", &[bootstrap(rb.port)]));
    // topics: t1 with two partitions comes preloaded
    assert_eq!(
        show(&ok(call("kafka_topics", std::slice::from_ref(&k)))),
        "[{name: t1, partitions: 2, internal: false}]"
    );
    assert_eq!(
        show(&ok(call("kafka_offsets", &[k.clone(), s("t1"), num(0.0)]))),
        "{earliest: 0, latest: 0}"
    );
    // strings, dicts, numbers, null value, headers, timestamps
    let messages = list(vec![
        s("plain"),
        dict(&[
            ("key", s("k1")),
            ("value", s("v1")),
            ("headers", dict(&[("a", s("1")), ("b", Value::Null)])),
            ("timestamp", num(1_700_000_000_000.0)),
        ]),
        dict(&[("key", num(7.0)), ("value", num(2.5))]),
        dict(&[("key", s("tomb")), ("value", Value::Null)]),
        dict(&[("value", s("h\u{e9}llo \u{4e16}\u{754c}"))]),
    ]);
    assert_eq!(
        show(&ok(call("kafka_produce", &[k.clone(), s("t1"), num(0.0), messages]))),
        "0"
    );
    assert_eq!(
        show(&ok(call(
            "kafka_produce",
            &[k.clone(), s("t1"), num(0.0), list(vec![s("second batch")])]
        ))),
        "5"
    );
    assert_eq!(
        show(&ok(call("kafka_offsets", &[k.clone(), s("t1"), num(0.0)]))),
        "{earliest: 0, latest: 6}"
    );
    assert_eq!(
        show(&ok(call("kafka_offsets", &[k.clone(), s("t1"), num(1.0)]))),
        "{earliest: 0, latest: 0}"
    );
    let got = ok(call(
        "kafka_fetch",
        &[k.clone(), s("t1"), num(0.0), num(0.0), num(1_048_576.0)],
    ));
    let text = show(&got);
    assert!(
        text.contains("{offset: 0, timestamp: ") && text.contains("key: null, value: plain, headers: {}}"),
        "{text}"
    );
    assert!(
        text.contains("{offset: 1, timestamp: 1700000000000, key: k1, value: v1, headers: {a: 1, b: null}}"),
        "{text}"
    );
    assert!(text.contains("key: 7, value: 2.5"), "{text}");
    assert!(text.contains("key: tomb, value: null"), "{text}");
    assert!(text.contains("value: h\u{e9}llo \u{4e16}\u{754c}"), "{text}");
    assert!(
        text.contains("{offset: 5, ") && text.contains("value: second batch"),
        "{text}"
    );
    // starting in the middle, and a small max_bytes still returns something
    let tail = ok(call(
        "kafka_fetch",
        &[k.clone(), s("t1"), num(0.0), num(4.0), num(50.0)],
    ));
    assert!(show(&tail).starts_with("[{offset: 4, "), "{}", show(&tail));
    // the end of the log: nothing yet
    assert_eq!(
        show(&ok(call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(6.0)]))),
        "[]"
    );
    // beyond the end
    let e = call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(99.0)]).unwrap_err();
    assert!(e.contains("OFFSET_OUT_OF_RANGE") && e.contains("offset 6"), "{e}");
    // unknown topic, then auto creation
    let e = call("kafka_produce", &[k.clone(), s("fresh"), num(0.0), list(vec![s("x")])]).unwrap_err();
    assert!(e.contains("UNKNOWN_TOPIC_OR_PARTITION"), "{e}");
    let auto = ok(call(
        "kafka_connect",
        &[
            bootstrap(rb.port),
            dict(&[
                ("auto_create", Value::Bool(true)),
                ("acks", num(-1.0)),
                ("client_id", s("killer")),
            ]),
        ],
    ));
    assert_eq!(
        show(&ok(call(
            "kafka_produce",
            &[auto.clone(), s("fresh"), num(0.0), list(vec![s("x")])]
        ))),
        "0"
    );
    let e = call("kafka_produce", &[auto.clone(), s("t1"), num(9.0), list(vec![s("x")])]).unwrap_err();
    assert!(e.contains("no partition 9"), "{e}");
    let _ = call("kafka_close", &[auto]);
    let _ = call("kafka_close", &[k]);
    // every request the reference broker parsed used the versions this client documents
    let seen = requests(&rb);
    let apis: std::collections::BTreeSet<_> = seen.iter().map(|(a, v)| format!("{a} {v}")).collect();
    assert_eq!(
        apis.into_iter().collect::<Vec<_>>(),
        [
            "API_VERSIONS v0",
            "FETCH v4",
            "LIST_OFFSETS v1",
            "METADATA v4",
            "PRODUCE v3"
        ]
    );
}

#[test]
fn reference_broker_compressed_fetch_is_a_clear_error() {
    let Some(rb) = start_reference("gzip", "0") else { return };
    let k = ok(call("kafka_connect", &[bootstrap(rb.port)]));
    ok(call(
        "kafka_produce",
        &[k.clone(), s("t1"), num(0.0), list(vec![s("a")])],
    ));
    let e = call("kafka_fetch", &[k.clone(), s("t1"), num(0.0), num(0.0)]).unwrap_err();
    assert!(e.contains("gzip"), "{e}");
    let _ = call("kafka_close", &[k]);
}

#[test]
fn reference_broker_that_dropped_old_produce_versions_is_refused() {
    let Some(rb) = start_reference("none", "9") else { return };
    // the broker offers Produce v9 and up, the client speaks v3
    let e = call("kafka_connect", &[bootstrap(rb.port)]).unwrap_err();
    assert!(e.contains("Produce v9") && e.contains("v3"), "{e}");
}
