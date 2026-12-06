//! Fuzz entry points: one function per untrusted-input decoder, each taking raw bytes and
//! returning nothing. They must never panic, hang or overflow the native stack, whatever the
//! bytes are. The cargo-fuzz targets in `fuzz/fuzz_targets/` and the deterministic harness in
//! `tests/fuzz_smoke.rs` call exactly these functions, so a crash found by either one reproduces
//! with the other. [`TARGETS`] lists them with a small seed corpus each.
//!
//! Every entry runs with [`CapabilitySet::restricted`] installed, so no input can reach the
//! file system, the network or a child process.

use crate::security::{CapabilityScopeGuard, CapabilitySet};
use crate::value::{SharedDict, Value};

/// One fuzz target: its name (also the cargo-fuzz target name), the entry point, its seeds and
/// the native stack it runs on (0: the caller's; see [`run_target`]).
pub struct Target {
    pub name: &'static str,
    pub run: fn(&[u8]),
    pub seeds: fn() -> Vec<Vec<u8>>,
    pub stack: usize,
}

/// The compiler and the SQL parser recurse once per level of nesting (bounded by
/// `limits::MAX_EXPR_DEPTH` and the SQL parser's own limit) and only ever run on a script thread:
/// 512 MB in `killer`, 128 MB in `spawn` threads (which run `eval` and `sql_*` too). Their targets
/// get the smallest of those.
pub const SCRIPT_STACK: usize = 128 * 1024 * 1024;
/// Every other decoder must work on an ordinary thread (libFuzzer's main thread has 8 MB on Linux).
pub const DECODER_STACK: usize = 8 * 1024 * 1024;

/// Run `t` on `data` on a thread with `t.stack` bytes of stack; a panic is passed on to the caller.
pub fn run_target(t: &Target, data: &[u8]) {
    if t.stack == 0 {
        return (t.run)(data);
    }
    let run = t.run;
    let r = std::thread::scope(|sc| {
        match std::thread::Builder::new()
            .name(format!("fuzz-{}", t.name))
            .stack_size(t.stack)
            .spawn_scoped(sc, move || run(data))
        {
            Ok(h) => h.join(),
            Err(_) => {
                // no thread available: run on this one
                run(data);
                Ok(())
            }
        }
    });
    if let Err(p) = r {
        std::panic::resume_unwind(p);
    }
}

pub const TARGETS: &[Target] = &[
    Target {
        name: "lexer",
        run: lexer,
        seeds: killer_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "compiler",
        run: compiler,
        seeds: killer_seeds,
        stack: SCRIPT_STACK,
    },
    Target {
        name: "json",
        run: json,
        seeds: json_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "csv",
        run: csv,
        seeds: csv_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "http_request",
        run: http_request,
        seeds: http_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "websocket",
        run: websocket,
        seeds: ws_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "sql",
        run: sql,
        seeds: sql_seeds,
        stack: SCRIPT_STACK,
    },
    Target {
        name: "gguf",
        run: gguf,
        seeds: gguf_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "kore",
        run: kore,
        seeds: kore_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "jwt",
        run: jwt,
        seeds: jwt_seeds,
        stack: DECODER_STACK,
    },
    Target {
        name: "polyglot",
        run: polyglot,
        seeds: polyglot_seeds,
        stack: DECODER_STACK,
    },
];

/// The target called `name`.
pub fn target(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.name == name)
}

fn sandbox() -> CapabilityScopeGuard {
    CapabilityScopeGuard::install(CapabilitySet::restricted())
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

fn s(v: &str) -> Value {
    Value::Str(v.to_string().into())
}

// ------------------------------------------------------------------------------------------------
// Entry points

/// The tokenizer, with and without newline tokens.
pub fn lexer(data: &[u8]) {
    let src = text(data);
    let _ = crate::lexer::lex(&src);
    let _ = crate::lexer::lex_with_newlines(&src);
}

/// The whole front end: imports, `@lang` blocks, sugar, parser and bytecode compiler (no run).
pub fn compiler(data: &[u8]) {
    let _g = sandbox();
    let _ = crate::compiler::compile_killer_subset(&text(data));
}

/// `json_parse` (strict parser) and, for what parses, `json_stringify` of the result.
pub fn json(data: &[u8]) {
    if let Ok(v) = crate::json_lang::parse(&text(data)) {
        let _ = crate::json_lang::stringify(&v, 0);
        let _ = crate::json_lang::stringify(&v, 2);
    }
}

/// `parse_csv` and `csv_columns` with the default and a `;` delimiter, then `to_csv` of the rows.
pub fn csv(data: &[u8]) {
    let t = s(&text(data));
    for args in [vec![t.clone()], vec![t.clone(), s(";")]] {
        if let Ok(rows) = crate::csv_builtins::parse_csv(&args) {
            let _ = crate::csv_builtins::to_csv(&[rows]);
        }
        let _ = crate::csv_builtins::csv_columns(&args);
    }
}

/// The HTTP server's request-head parser and the HTTP client's response parser.
pub fn http_request(data: &[u8]) {
    let head = text(data);
    let head = match head.find("\r\n\r\n") {
        Some(i) => &head[..i],
        None => &head[..],
    };
    let _ = crate::http_serve::parse_head(head);
    let _ = crate::http_req::parse_response(data);
}

/// The WebSocket frame decoder, run over the bytes as a stream of frames the way `ws_recv` does.
pub fn websocket(data: &[u8]) {
    use crate::net_sock::{ws_parse_frame, WsParse};
    let mut buf = data;
    let mut message = 0usize;
    loop {
        match ws_parse_frame(buf, message) {
            WsParse::Need(n) => {
                assert!(
                    n > buf.len(),
                    "ws_parse_frame asked for {} bytes with {} buffered",
                    n,
                    buf.len()
                );
                return;
            }
            WsParse::Fail(..) => return,
            WsParse::Frame {
                fin,
                opcode,
                payload,
                consumed,
            } => {
                assert!(
                    consumed >= 2 && consumed <= buf.len(),
                    "ws_parse_frame consumed {} of {}",
                    consumed,
                    buf.len()
                );
                if opcode <= 2 {
                    message = if fin { 0 } else { message + payload.len() };
                }
                buf = &buf[consumed..];
            }
        }
    }
}

/// The SQL engine: each line is one statement run with `sql_exec` and `sql_query` on an in-memory
/// database; the bytes are also loaded as a saved database file.
pub fn sql(data: &[u8]) {
    let _g = sandbox();
    let src = text(data);
    let _ = crate::sql_engine::load_table_count(&src);
    let db = match crate::sql_engine::call("sql_open", &[s(":memory:")]) {
        Some(Ok(v)) => v,
        _ => return,
    };
    for stmt in src.lines().take(64) {
        let params = Value::from(vec![Value::Number(1.0), s("x"), Value::Null]);
        let _ = crate::sql_engine::call("sql_exec", &[db.clone(), s(stmt)]);
        let _ = crate::sql_engine::call("sql_query", &[db.clone(), s(stmt), params]);
    }
    let _ = crate::sql_engine::call("sql_close", &[db]);
}

/// The GGUF header, metadata and tensor-descriptor parser (the model loader's first step).
pub fn gguf(data: &[u8]) {
    if let Ok(f) = crate::inference::gguf::GgufFile::from_bytes(data) {
        let _ = f.meta_str("general.architecture");
        let _ = f.meta_u64("general.alignment");
        let _ = f.meta_array_strings("tokenizer.ggml.tokens");
        let _ = f.meta_array_f32("tokenizer.ggml.scores");
        let _ = f.meta_array_u32("tokenizer.ggml.token_type");
        for t in f.tensors.values() {
            let _ = t.checked_n_bytes();
        }
    }
}

/// The `.kore` columnar file reader: open, read every column, stats and info.
pub fn kore(data: &[u8]) {
    use crate::kore_v2::KoreReader;
    if let Ok(r) = KoreReader::from_bytes(data.to_vec()) {
        let _ = r.read_all();
        let _ = r.info();
        let names: Vec<String> = r.columns.iter().map(|c| c.name.clone()).collect();
        for n in &names {
            let _ = r.read_column(n);
            let _ = r.column_stats(n);
        }
    }
}

/// Secret used by the jwt target; a token is re-signed with it so the claim checks after the
/// signature are reached too.
pub const JWT_SECRET: &str = "fuzz-secret-of-at-least-32-bytes!!";

/// `jwt_verify` on the bytes as a token, then on the same header and payload with a valid
/// HS256 signature (so mutations of the claims get past the signature check).
pub fn jwt(data: &[u8]) {
    let token = text(data);
    let opts = Value::Dict(SharedDict::from_pairs(vec![
        (
            "algorithms".to_string(),
            Value::from(vec![s("HS256"), s("HS384"), s("HS512"), s("none")]),
        ),
        ("leeway".to_string(), Value::Number(5.0)),
    ]));
    let _ = crate::jwt::call("jwt_verify", &[s(&token), s(JWT_SECRET)]);
    let _ = crate::jwt::call("jwt_verify", &[s(&token), s(JWT_SECRET), opts.clone()]);
    if let Some(i) = token.rfind('.') {
        let signed = jwt_resign(&token[..i]);
        let _ = crate::jwt::call("jwt_verify", &[s(&signed), s(JWT_SECRET)]);
        let _ = crate::jwt::call("jwt_verify", &[s(&signed), s(JWT_SECRET), opts]);
    }
}

/// `head` (`header.payload`) followed by its HS256 signature under [`JWT_SECRET`].
pub fn jwt_resign(head: &str) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = match <Hmac<sha2::Sha256> as hmac::digest::KeyInit>::new_from_slice(JWT_SECRET.as_bytes()) {
        Ok(m) => m,
        Err(_) => return head.to_string(),
    };
    mac.update(head.as_bytes());
    format!("{}.{}", head, crate::jwt::b64url_encode(&mac.finalize().into_bytes()))
}

/// The `@lang { ... }` front-end pass and the decoder of the bodies it produces.
pub fn polyglot(data: &[u8]) {
    let src = text(data);
    if let Ok(out) = crate::polyglot_front::extract(&src) {
        assert_eq!(
            out.split('\n').count(),
            src.split('\n').count(),
            "extract changed the line count"
        );
        let mut rest = &out[..];
        while let Some(i) = rest.find(crate::polyglot_front::BLOCK_PREFIX) {
            let lit = &rest[i..];
            let end = lit.find('"').unwrap_or(lit.len());
            let _ = crate::polyglot_front::decode(&lit[..end]);
            rest = &lit[end..];
        }
    }
    let _ = crate::polyglot_front::decode(&src);
    let _ = crate::polyglot_front::decode(&format!("{}{}", crate::polyglot_front::BLOCK_PREFIX, src));
}

// ------------------------------------------------------------------------------------------------
// Seed corpora

fn lines(items: &[&str]) -> Vec<Vec<u8>> {
    items.iter().map(|s| s.as_bytes().to_vec()).collect()
}

fn killer_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "x = 1 + 2 * 3\nprint(x)\n",
        "fn fib(n) {\n  if n < 2 { return n }\n  return fib(n - 1) + fib(n - 2)\n}\nprint(fib(10))\n",
        "let xs = [1, 2, 3]\nfor x in xs {\n  print(x * 2)\n}\n",
        "d = {\"a\": 1, \"b\": [1, 2, {\"c\": null}]}\nprint(d[\"b\"][2])\n",
        "class P {\n  fn init(self, x) { self.x = x }\n  fn get(self) { return self.x }\n}\np = P(3)\nprint(p.get())\n",
        "s = \"hello\"\nprint(s.upper() + f\"{s} {1 + 1}\")\nprint('''multi\nline''')\n",
        "i = 0\nwhile i < 3 {\n  i += 1\n  if i == 2 { continue }\n}\n",
        "try {\n  throw \"bad\"\n} catch e {\n  print(e)\n}\n",
        "f = |a, b| a + b\nprint(f(1, 2))\nprint([x * x for x in range(5) if x % 2 == 0])\n",
        "x = @python { print(1) }\n// comment\n# also\n/* block */\n",
        "match 3 {\n  1 => print(\"one\")\n  _ => print(\"other\")\n}\n",
        "async fn g() { return await h() }\nprint(0x1F, 1e9, 3.5, -2, !true, a && b || c)\n",
    ])
}

fn json_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "{\"a\": 1, \"b\": [true, false, null], \"c\": {\"d\": \"e\\u00e9\\n\"}}",
        "[1, -2.5e10, 0.0001, 1E+2, \"\\ud83d\\ude00\", [], {}]",
        "\"just a string with \\\" escapes \\\\ \\/ \\b\\f\\r\\t\"",
        "  123456789012345678901234567890  ",
        "[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]",
        "{\"k\": {\"k\": {\"k\": {\"k\": []}}}}",
    ])
}

fn csv_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "id,name,score\n1,ann,3.5\n2,bob,4\n",
        "a,b\n\"x, y\",\"he said \"\"hi\"\"\"\n\"multi\nline\",2\n",
        "a;b;c\r\n1;2;3\r\n;;\r\n",
        "h1,h2\n1\n1,2,3\n",
        "\"unterminated,field\n1,2\n",
        "x\n\n\n\"\"\n",
    ])
}

fn http_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "GET /path/to?x=1&y=%20a+b&z HTTP/1.1\r\nHost: localhost\r\nAccept: */*\r\n\r\n",
        "POST /api/items HTTP/1.1\r\nHost: h\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{\"name\":\"x\"}",
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello",
        "HTTP/1.1 301 Moved\r\nLocation: /new\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\nX: y\r\n\r\n",
        "DELETE /%zz%4 HTTP/1.0\r\nbad header line\r\n: empty\r\n\r\n",
    ])
}

fn ws_frame(fin: bool, opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
    let m = if mask.is_some() { 0x80 } else { 0 };
    let n = payload.len();
    if n < 126 {
        out.push(m | n as u8);
    } else if n <= 0xFFFF {
        out.push(m | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i % 4]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

fn ws_seeds() -> Vec<Vec<u8>> {
    let k = Some([1, 2, 3, 4]);
    let mut frag = ws_frame(false, 1, b"hel", k);
    frag.extend(ws_frame(true, 9, b"ping", k));
    frag.extend(ws_frame(true, 0, b"lo", k));
    vec![
        ws_frame(true, 1, b"hello", None),
        ws_frame(true, 2, &[0u8, 1, 2, 255], k),
        ws_frame(true, 1, &vec![b'a'; 300], k),
        frag,
        ws_frame(true, 8, &1000u16.to_be_bytes(), k),
        ws_frame(true, 10, b"", None),
    ]
}

fn sql_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL)\nINSERT INTO t (name, score) VALUES ('a', 1.5), ('b', 2)\nSELECT * FROM t WHERE score > ? ORDER BY name DESC LIMIT 10\n",
        "CREATE TABLE u (a, b)\nINSERT INTO u VALUES (?, ?)\nUPDATE u SET a = a + 1 WHERE b IS NULL\nDELETE FROM u WHERE a IN (1, 2, 3)\n",
        "SELECT name, COUNT(*), SUM(score), AVG(score) FROM t GROUP BY name HAVING COUNT(*) > 1\n",
        "SELECT t.id, u.b FROM t JOIN u ON t.id = u.a LEFT JOIN t AS x ON x.id = t.id\n",
        "SELECT * FROM t WHERE name LIKE 'a%' AND (id BETWEEN 1 AND 5 OR NOT score < 0)\n",
        "SELECT (SELECT MAX(id) FROM t), CASE WHEN 1 THEN 'y' ELSE 'n' END, 'it''s'\n",
        "KILLERSQL 1\nT\tt\tid\tname\nR\t1\ts:abc\nR\t2\t\\N\n",
    ])
}

fn gguf_seeds() -> Vec<Vec<u8>> {
    fn gstr(b: &mut Vec<u8>, s: &str) {
        b.extend_from_slice(&(s.len() as u64).to_le_bytes());
        b.extend_from_slice(s.as_bytes());
    }
    let mut b = Vec::new();
    b.extend_from_slice(&crate::inference::gguf::GGUF_MAGIC.to_le_bytes());
    b.extend_from_slice(&3u32.to_le_bytes());
    b.extend_from_slice(&1u64.to_le_bytes()); // tensors
    b.extend_from_slice(&4u64.to_le_bytes()); // kv
    gstr(&mut b, "general.architecture");
    b.extend_from_slice(&8u32.to_le_bytes());
    gstr(&mut b, "llama");
    gstr(&mut b, "general.alignment");
    b.extend_from_slice(&4u32.to_le_bytes());
    b.extend_from_slice(&32u32.to_le_bytes());
    gstr(&mut b, "tokenizer.ggml.tokens");
    b.extend_from_slice(&9u32.to_le_bytes());
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&2u64.to_le_bytes());
    gstr(&mut b, "a");
    gstr(&mut b, "b");
    gstr(&mut b, "tokenizer.ggml.scores");
    b.extend_from_slice(&9u32.to_le_bytes());
    b.extend_from_slice(&6u32.to_le_bytes());
    b.extend_from_slice(&2u64.to_le_bytes());
    b.extend_from_slice(&1.0f32.to_le_bytes());
    b.extend_from_slice(&2.0f32.to_le_bytes());
    gstr(&mut b, "w");
    b.extend_from_slice(&2u32.to_le_bytes()); // dims
    b.extend_from_slice(&2u64.to_le_bytes());
    b.extend_from_slice(&2u64.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // F32
    b.extend_from_slice(&0u64.to_le_bytes()); // offset
    while b.len() % 32 != 0 {
        b.push(0);
    }
    b.extend_from_slice(&[0u8; 16]);
    vec![b]
}

fn kore_seeds() -> Vec<Vec<u8>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "killer_fuzz_seed_kore_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    if std::fs::create_dir_all(&dir).is_err() {
        return Vec::new();
    }
    let (csv_p, kore_p) = (dir.join("s.csv"), dir.join("s.kore"));
    let mut t = String::from("id,name,score,city,flag\n");
    for i in 0..60 {
        t.push_str(&format!(
            "{},user{},{}.{},{},{}\n",
            i,
            i % 7,
            i * 3 % 101,
            i % 10,
            ["paris", "rome", "oslo"][i % 3],
            i % 2 == 0
        ));
    }
    let mut out = Vec::new();
    if std::fs::write(&csv_p, t).is_ok() {
        if let (Some(c), Some(k)) = (csv_p.to_str(), kore_p.to_str()) {
            if crate::kore_v2::csv_to_kore(c, k).is_ok() {
                if let Ok(b) = std::fs::read(&kore_p) {
                    out.push(b);
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn jwt_seeds() -> Vec<Vec<u8>> {
    let b = |j: &str| crate::jwt::b64url_encode(j.as_bytes());
    let h = b("{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
    vec![
        jwt_resign(&format!("{}.{}", h, b("{\"sub\":\"1\",\"name\":\"x\",\"iat\":1}"))).into_bytes(),
        jwt_resign(&format!(
            "{}.{}",
            h,
            b("{\"exp\":1,\"nbf\":99999999999,\"aud\":[\"a\"],\"iss\":\"i\"}")
        ))
        .into_bytes(),
        jwt_resign(&format!("{}.{}", b("{\"alg\":\"none\"}"), b("{}"))).into_bytes(),
        jwt_resign(&format!(
            "{}.{}",
            b("{\"alg\":\"HS512\",\"kid\":\"k\",\"crit\":[\"x\"]}"),
            b("[1,2]")
        ))
        .into_bytes(),
        b"a.b.c".to_vec(),
    ]
}

fn polyglot_seeds() -> Vec<Vec<u8>> {
    lines(&[
        "@python {\n    print(\"hi\")\n    x = {1: 2}\n}\nprint(1)\n",
        "x = @js { return 1 + 1 }\ny = @python(a, b) {\n  print(a + b)\n}\n",
        "s = \"@python { not a block }\"\nt = '''\n@ruby { also not }\n'''\n",
        "f(@bash(n) {\n  echo \"$n\" # } brace in comment\n})\n",
        "@python {\n  s = '}'\n  t = \"\"\"\n}\n\"\"\"\n}\n",
        "@unknown {\n",
    ])
}
