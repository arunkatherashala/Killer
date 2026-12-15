//! Redis client builtins (`src/redis_native.rs`) against an in-test FAKE server that speaks RESP2 on 127.0.0.1
//! (ports 20000-32000): every request is compared byte for byte with what a Redis server would receive. The
//! optional live test at the end runs only when the environment variable KILLER_REDIS_URL points at a real server.
use killer_native::builtin::BuiltinFunctions;
use killer_native::security::{CapabilityScopeGuard, CapabilitySet};
use killer_native::value::{SharedArray, SharedDict, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static NEXT_PORT: AtomicU32 = AtomicU32::new(0);

/// A listener on a free port in 20000-32000 (the range CI allows).
fn listen() -> (TcpListener, u16) {
    let span = 12000u32;
    let seed = (std::process::id().wrapping_mul(6007)) % span;
    for _ in 0..2000 {
        let k = NEXT_PORT.fetch_add(1, Ordering::SeqCst);
        let port = 20000 + ((seed + k * 41) % span) as u16;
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

fn cmd(parts: &[&str]) -> Value {
    list(parts.iter().map(|p| s(p)).collect())
}

fn dict(pairs: &[(&str, Value)]) -> Value {
    Value::Dict(SharedDict::from_pairs(
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
    ))
}

fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    BuiltinFunctions::call(name, args).map_err(|e| format!("{e}"))
}

/// The value of a successful call; a failure fails the test with its message
fn ok(r: Result<Value, String>) -> Value {
    r.unwrap_or_else(|e| panic!("unexpected error: {e}"))
}

/// A value as Killer prints it
fn show(v: &Value) -> String {
    format!("{v}")
}

/// The RESP bytes of a command
fn resp(parts: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", parts.len()).into_bytes();
    for p in parts {
        out.extend_from_slice(format!("${}\r\n{}\r\n", p.len(), p).as_bytes());
    }
    out
}

struct Step {
    expect: Vec<u8>,
    reply: Vec<u8>,
}

fn step(expect: Vec<u8>, reply: &[u8]) -> Step {
    Step {
        expect,
        reply: reply.to_vec(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    /// read until the client closes and hand back what it still sent (QUIT)
    Drain,
    /// close the socket at once
    Hangup,
    /// keep the socket open and silent until the client leaves (or 5 s pass)
    Silent,
}

/// Accept one client; for each step read exactly the expected bytes (a mismatch ends the server with an error),
/// then write the reply in pieces of `chunk` bytes (0: all at once).
fn serve(steps: Vec<Step>, chunk: usize, end: End) -> (u16, JoinHandle<Result<Vec<u8>, String>>) {
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        let (mut c, _) = l.accept().map_err(|e| e.to_string())?;
        c.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        c.set_nodelay(true).map_err(|e| e.to_string())?;
        for (i, st) in steps.iter().enumerate() {
            let mut got = vec![0u8; st.expect.len()];
            c.read_exact(&mut got).map_err(|e| format!("step {i}: {e}"))?;
            if got != st.expect {
                return Err(format!(
                    "step {i}: expected {:?}, got {:?}",
                    String::from_utf8_lossy(&st.expect),
                    String::from_utf8_lossy(&got)
                ));
            }
            if chunk == 0 {
                c.write_all(&st.reply).map_err(|e| e.to_string())?;
            } else {
                for piece in st.reply.chunks(chunk) {
                    c.write_all(piece).map_err(|e| e.to_string())?;
                    c.flush().map_err(|e| e.to_string())?;
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        match end {
            End::Hangup => Ok(Vec::new()),
            End::Drain | End::Silent => {
                let mut rest = Vec::new();
                let _ = c.read_to_end(&mut rest);
                Ok(rest)
            }
        }
    });
    (port, h)
}

fn url(port: u16) -> Value {
    s(&format!("redis://127.0.0.1:{port}"))
}

fn connect(port: u16) -> Value {
    call("redis_connect", &[url(port)]).unwrap_or_else(|e| panic!("connect: {e}"))
}

fn join(h: JoinHandle<Result<Vec<u8>, String>>) -> Vec<u8> {
    h.join()
        .unwrap_or_else(|_| panic!("fake server panicked"))
        .unwrap_or_else(|e| panic!("fake server: {e}"))
}

#[test]
fn auth_select_commands_and_every_reply_type() {
    let steps = vec![
        step(resp(&["AUTH", "alice", "p@ss"]), b"+OK\r\n"),
        step(resp(&["SELECT", "2"]), b"+OK\r\n"),
        step(resp(&["SET", "n", "10"]), b"+OK\r\n"),
        step(resp(&["INCRBY", "n", "2.5"]), b":12\r\n"),
        step(resp(&["GET", "n"]), b"$2\r\n12\r\n"),
        step(resp(&["GET", "missing"]), b"$-1\r\n"),
        step(resp(&["LRANGE", "l", "0", "-1"]), b"*3\r\n$1\r\na\r\n$-1\r\n:7\r\n"),
        step(
            resp(&["EXEC"]),
            b"*3\r\n+QUEUED\r\n-WRONGTYPE bad\r\n*2\r\n*1\r\n:1\r\n*0\r\n",
        ),
        step(resp(&["SMEMBERS", "empty"]), b"*0\r\n"),
        step(resp(&["BLPOP", "q", "1"]), b"*-1\r\n"),
        step(resp(&["ECHO", "h\u{e9}llo"]), "$6\r\nh\u{e9}llo\r\n".as_bytes()),
    ];
    let (port, h) = serve(steps, 0, End::Drain);
    let c = call(
        "redis_connect",
        &[s(&format!("redis://alice:p%40ss@127.0.0.1:{port}/2"))],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let r = |parts: Vec<Value>| call("redis_cmd", &[c.clone(), list(parts)]);
    assert_eq!(show(&ok(r(vec![s("SET"), s("n"), num(10.0)]))), "OK");
    assert_eq!(show(&ok(r(vec![s("INCRBY"), s("n"), num(2.5)]))), "12");
    assert_eq!(show(&ok(r(vec![s("GET"), s("n")]))), "12");
    assert_eq!(r(vec![s("GET"), s("missing")]), Ok(Value::Null));
    let items = ok(r(vec![s("LRANGE"), s("l"), num(0.0), num(-1.0)]));
    assert_eq!(show(&items), "[a, null, 7]");
    assert!(matches!(items, Value::Array(ref a) if matches!(a.get(2), Some(Value::Number(n)) if n == 7.0)));
    assert_eq!(
        show(&ok(r(vec![s("EXEC")]))),
        "[QUEUED, {error: WRONGTYPE bad}, [[1], []]]"
    );
    assert_eq!(show(&ok(r(vec![s("SMEMBERS"), s("empty")]))), "[]");
    assert_eq!(r(vec![s("BLPOP"), s("q"), num(1.0)]), Ok(Value::Null));
    assert_eq!(show(&ok(r(vec![s("ECHO"), s("h\u{e9}llo")]))), "h\u{e9}llo");
    assert_eq!(call("redis_close", std::slice::from_ref(&c)), Ok(Value::Bool(true)));
    assert_eq!(join(h), resp(&["QUIT"]));
}

#[test]
fn password_only_auth_and_no_select_for_a_bare_url() {
    let (port, h) = serve(vec![step(resp(&["AUTH", "hunter2"]), b"+OK\r\n")], 0, End::Drain);
    let c =
        call("redis_connect", &[s(&format!("redis://:hunter2@127.0.0.1:{port}"))]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(call("redis_close", &[c]), Ok(Value::Bool(true)));
    assert_eq!(join(h), resp(&["QUIT"]));

    // nothing is sent on connect without credentials or a database
    let (port, h) = serve(vec![], 0, End::Drain);
    let c = connect(port);
    assert_eq!(call("redis_close", &[c]), Ok(Value::Bool(true)));
    assert_eq!(join(h), resp(&["QUIT"]));
}

#[test]
fn failed_auth_and_select_are_errors_that_do_not_echo_the_password() {
    let (port, h) = serve(
        vec![step(
            resp(&["AUTH", "hunter2"]),
            b"-WRONGPASS invalid username-password pair\r\n",
        )],
        0,
        End::Drain,
    );
    let e = call("redis_connect", &[s(&format!("redis://:hunter2@127.0.0.1:{port}"))]).unwrap_err();
    assert!(e.contains("AUTH failed") && e.contains("WRONGPASS"), "{e}");
    assert!(!e.contains("hunter2"), "{e}");
    join(h);

    let (port, h) = serve(
        vec![step(resp(&["SELECT", "99"]), b"-ERR DB index is out of range\r\n")],
        0,
        End::Drain,
    );
    let e = call("redis_connect", &[s(&format!("redis://127.0.0.1:{port}/99"))]).unwrap_err();
    assert!(e.contains("SELECT failed") && e.contains("out of range"), "{e}");
    join(h);

    let e = call("redis_connect", &[s("redis://bob@127.0.0.1:1/0")]);
    assert!(e.is_err()); // `bob@` alone is a password, so this fails on the refused port, not on the URL
    let e = call("redis_connect", &[s("redis://127.0.0.1:1/x")]).unwrap_err();
    assert!(e.contains("bad database"), "{e}");
}

#[test]
fn a_server_error_reply_is_an_error_and_the_connection_stays_usable() {
    let steps = vec![
        step(resp(&["NOSUCH"]), b"-ERR unknown command 'NOSUCH'\r\n"),
        step(resp(&["PING"]), b"+PONG\r\n"),
    ];
    let (port, h) = serve(steps, 0, End::Drain);
    let c = connect(port);
    let e = call("redis_cmd", &[c.clone(), cmd(&["NOSUCH"])]).unwrap_err();
    assert!(
        e.contains("redis_cmd") && e.contains("ERR unknown command 'NOSUCH'"),
        "{e}"
    );
    assert_eq!(show(&ok(call("redis_cmd", &[c.clone(), cmd(&["PING"])]))), "PONG");
    let _ = call("redis_close", &[c]);
    join(h);
}

#[test]
fn pipeline_sends_one_batch_and_turns_errors_into_entries() {
    let mut batch = resp(&["SET", "a", "1"]);
    batch.extend(resp(&["GET", "a"]));
    batch.extend(resp(&["NOSUCH"]));
    batch.extend(resp(&["LRANGE", "l", "0", "1"]));
    let reply = b"+OK\r\n$1\r\n1\r\n-ERR unknown command\r\n*2\r\n$1\r\nx\r\n:2\r\n";
    // delivered one byte at a time: the parser has to cope with any split
    let (port, h) = serve(vec![step(batch, reply)], 1, End::Drain);
    let c = connect(port);
    let cmds = list(vec![
        cmd(&["SET", "a", "1"]),
        cmd(&["GET", "a"]),
        cmd(&["NOSUCH"]),
        cmd(&["LRANGE", "l", "0", "1"]),
    ]);
    let out = call("redis_pipeline", &[c.clone(), cmds]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(show(&out), "[OK, 1, {error: ERR unknown command}, [x, 2]]");
    assert_eq!(show(&ok(call("redis_pipeline", &[c.clone(), list(vec![])]))), "[]");
    let _ = call("redis_close", &[c]);
    join(h);
}

#[test]
fn bad_arguments_are_rejected_before_anything_is_sent() {
    let (port, h) = serve(vec![], 0, End::Drain);
    let c = connect(port);
    for (args, needle) in [
        (vec![c.clone(), cmd(&[])], "at least its name"),
        (vec![c.clone(), s("GET")], "must be a list"),
        (vec![c.clone(), list(vec![s("SET"), Value::Null])], "argument 2"),
        (
            vec![c.clone(), list(vec![s("SET"), Value::Bool(true)])],
            "string or a number",
        ),
        (vec![c.clone()], "missing the command"),
        (vec![s("x"), cmd(&["PING"])], "connection from redis_connect"),
        (vec![num(9999.0), cmd(&["PING"])], "not an open Redis connection"),
    ] {
        let e = call("redis_cmd", &args).unwrap_err();
        assert!(e.contains(needle), "{e}");
    }
    let e = call("redis_pipeline", &[c.clone(), list(vec![cmd(&["PING"]), s("oops")])]).unwrap_err();
    assert!(e.contains("must be a list"), "{e}");
    let e = call("redis_pipeline", &[c.clone(), s("x")]).unwrap_err();
    assert!(e.contains("needs a list"), "{e}");
    assert_eq!(call("redis_close", std::slice::from_ref(&c)), Ok(Value::Bool(true)));
    assert_eq!(call("redis_close", &[c]), Ok(Value::Bool(false)));
    assert_eq!(join(h), resp(&["QUIT"]));
}

fn broken_reply(reply: &[u8], end: End) -> String {
    let (port, h) = serve(vec![step(resp(&["GET", "k"]), reply)], 0, end);
    let c = connect(port);
    let e = call("redis_cmd", &[c.clone(), cmd(&["GET", "k"])]).unwrap_err();
    let again = call("redis_cmd", &[c.clone(), cmd(&["GET", "k"])]).unwrap_err();
    assert!(again.contains("broken") && again.contains("redis_close"), "{again}");
    assert_eq!(call("redis_close", &[c]), Ok(Value::Bool(true)));
    let _ = h.join();
    e
}

#[test]
fn truncated_garbage_and_oversized_replies_break_the_connection_with_an_error() {
    let e = broken_reply(b"$5\r\nhel", End::Hangup);
    assert!(e.contains("closed the connection"), "{e}");
    let e = broken_reply(b"", End::Hangup);
    assert!(e.contains("closed the connection"), "{e}");
    let e = broken_reply(b"*3\r\n:1\r\n", End::Hangup);
    assert!(e.contains("closed the connection"), "{e}");
    let e = broken_reply(b"HTTP/1.1 400 Bad Request\r\n\r\n", End::Silent);
    assert!(e.contains("unexpected type byte"), "{e}");
    let e = broken_reply(b"$999999999999\r\n", End::Silent);
    assert!(e.contains("64 MiB"), "{e}");
    let e = broken_reply(b"*99999999\r\n", End::Silent);
    assert!(e.contains("limit"), "{e}");
    let e = broken_reply(b"$3\r\nabcXY", End::Silent);
    assert!(e.contains("CRLF"), "{e}");
    let e = broken_reply(b":notanumber\r\n", End::Silent);
    assert!(e.contains("bad number"), "{e}");
    let mut deep = Vec::new();
    for _ in 0..40 {
        deep.extend_from_slice(b"*1\r\n");
    }
    deep.extend_from_slice(b":1\r\n");
    let e = broken_reply(&deep, End::Silent);
    assert!(e.contains("deeper"), "{e}");
}

#[test]
fn a_silent_server_hits_the_deadline_instead_of_hanging() {
    let (port, h) = serve(vec![step(resp(&["GET", "k"]), b"")], 0, End::Silent);
    let c = call("redis_connect", &[url(port), dict(&[("timeout_ms", num(300.0))])]).unwrap_or_else(|e| panic!("{e}"));
    let t0 = Instant::now();
    let e = call("redis_cmd", &[c.clone(), cmd(&["GET", "k"])]).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(4), "took {:?}", t0.elapsed());
    let _ = call("redis_close", &[c]);
    let _ = h.join();
}

#[test]
fn a_server_trickling_bytes_cannot_stretch_the_deadline() {
    let (l, port) = listen();
    let h = std::thread::spawn(move || {
        if let Ok((mut c, _)) = l.accept() {
            let mut buf = [0u8; 64];
            let _ = c.read(&mut buf);
            // one byte of a never-finishing line every 100 ms
            let _ = c.write_all(b"+");
            for _ in 0..60 {
                std::thread::sleep(Duration::from_millis(100));
                if c.write_all(b"x").is_err() {
                    break;
                }
            }
        }
    });
    let c = ok(call("redis_connect", &[url(port), dict(&[("timeout_ms", num(500.0))])]));
    let t0 = Instant::now();
    let e = call("redis_cmd", &[c.clone(), cmd(&["PING"])]).unwrap_err();
    assert!(e.contains("timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
    let _ = call("redis_close", &[c]);
    let _ = h.join();
}

#[test]
fn connection_failures_are_errors() {
    let (l, port) = listen();
    drop(l);
    let e = call(
        "redis_connect",
        &[url(port), dict(&[("connect_timeout_ms", num(2000.0))])],
    )
    .unwrap_err();
    assert!(e.contains("cannot connect"), "{e}");
    for (args, needle) in [
        (vec![s("http://127.0.0.1")], "redis:// or rediss://"),
        (vec![num(1.0)], "must be a URL"),
        (vec![url(1), s("x")], "options must be a dict"),
        (vec![url(1), dict(&[("bogus", num(1.0))])], "unknown option"),
        (vec![s("redis://user@h:1/0?x=1")], "query parameters"),
    ] {
        let e = call("redis_connect", &args).unwrap_err();
        assert!(e.contains(needle), "{e}");
    }
}

#[cfg(feature = "tls-rustls")]
#[test]
fn rediss_against_a_plaintext_server_fails_instead_of_sending_commands() {
    let (port, h) = serve(vec![], 0, End::Hangup);
    let c = ok(call("redis_connect", &[s(&format!("rediss://127.0.0.1:{port}"))]));
    let e = call("redis_cmd", &[c.clone(), cmd(&["PING"])]).unwrap_err();
    assert!(e.contains("redis_cmd"), "{e}");
    let _ = call("redis_close", &[c]);
    let _ = h.join();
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
    for name in killer_native::redis_native::NAMES {
        for v in &values {
            for args in [
                vec![v.clone()],
                vec![v.clone(), v.clone()],
                vec![num(1.0), v.clone()],
                vec![num(1.0), v.clone(), v.clone()],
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
        ("redis_connect", vec![s("redis://127.0.0.1:20001")]),
        ("redis_cmd", vec![num(1.0), cmd(&["PING"])]),
        ("redis_pipeline", vec![num(1.0), list(vec![])]),
        ("redis_close", vec![num(1.0)]),
    ] {
        let e = call(name, &args).unwrap_err();
        assert!(e.contains("Capability denied"), "{name}: {e}");
    }
}

fn run_script(src: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_redis_{}_{}",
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
fn killer_script_end_to_end() {
    let mut batch = resp(&["SET", "a", "1"]);
    batch.extend(resp(&["INCR", "a"]));
    batch.extend(resp(&["NOSUCH"]));
    let steps = vec![
        step(resp(&["SET", "visits", "10"]), b"+OK\r\n"),
        step(resp(&["INCR", "visits"]), b":11\r\n"),
        step(resp(&["GET", "nothing"]), b"$-1\r\n"),
        step(
            resp(&["LPUSH", "q", "x"]),
            b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n",
        ),
        step(batch, b"+OK\r\n:2\r\n-ERR unknown command\r\n"),
    ];
    let (port, h) = serve(steps, 0, End::Drain);
    let src = format!(
        r#"h = redis_connect("redis://127.0.0.1:{port}")
println(redis_cmd(h, ["SET", "visits", 10]))
n = redis_cmd(h, ["INCR", "visits"])
println(n + 1, type(n))
println(redis_cmd(h, ["GET", "nothing"]) == null)
try {{
  redis_cmd(h, ["LPUSH", "q", "x"])
}} catch e {{
  println("caught", contains(str(e), "WRONGTYPE"))
}}
r = redis_pipeline(h, [["SET", "a", "1"], ["INCR", "a"], ["NOSUCH"]])
println(r[0], r[1], r[2]["error"])
println(redis_close(h))
"#
    );
    let (ok, out, err) = run_script(&src);
    assert!(ok, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 6, "{out}");
    assert_eq!(lines[0], "OK");
    assert!(lines[1].starts_with("12 "), "{out}");
    assert_eq!(&lines[2..], ["true", "caught true", "OK 2 ERR unknown command", "true"]);
    assert_eq!(join(h), resp(&["QUIT"]));
}

#[test]
fn killer_script_reports_a_dead_server_as_a_catchable_error() {
    let (l, port) = listen();
    drop(l);
    let src = format!(
        r#"try {{
  redis_connect("redis://127.0.0.1:{port}", {{"connect_timeout_ms": 2000}})
}} catch e {{
  println("caught", contains(str(e), "cannot connect"))
}}
"#
    );
    let (ok, out, err) = run_script(&src);
    assert!(ok, "{err}");
    assert_eq!(out.trim_end(), "caught true");
}

/// Optional: a real Redis. Skipped unless KILLER_REDIS_URL is set, for example `redis://127.0.0.1:6379`.
#[test]
fn live_server_when_killer_redis_url_is_set() {
    let Ok(u) = std::env::var("KILLER_REDIS_URL") else {
        eprintln!("skipped: set KILLER_REDIS_URL to run against a real Redis server");
        return;
    };
    let c = call("redis_connect", &[s(&u)]).unwrap_or_else(|e| panic!("{e}"));
    let r = |parts: &[&str]| call("redis_cmd", &[c.clone(), cmd(parts)]);
    assert_eq!(show(&ok(r(&["PING"]))), "PONG");
    assert_eq!(show(&ok(r(&["SET", "killer:test", "h\u{e9}llo"]))), "OK");
    assert_eq!(show(&ok(r(&["GET", "killer:test"]))), "h\u{e9}llo");
    assert_eq!(r(&["GET", "killer:absent"]), Ok(Value::Null));
    let _ = r(&["DEL", "killer:list"]);
    assert_eq!(show(&ok(r(&["RPUSH", "killer:list", "a", "b", "c"]))), "3");
    assert_eq!(show(&ok(r(&["LRANGE", "killer:list", "0", "-1"]))), "[a, b, c]");
    let e = r(&["LPUSH", "killer:test", "x"]).unwrap_err();
    assert!(e.contains("WRONGTYPE"), "{e}");
    let out = ok(call(
        "redis_pipeline",
        &[
            c.clone(),
            list(vec![
                cmd(&["PING"]),
                cmd(&["NOSUCHCOMMAND"]),
                cmd(&["GET", "killer:test"]),
            ]),
        ],
    ));
    assert!(show(&out).starts_with("[PONG, {error: ERR"), "{}", show(&out));
    let _ = r(&["DEL", "killer:test", "killer:list"]);
    assert_eq!(call("redis_close", &[c]), Ok(Value::Bool(true)));
}
