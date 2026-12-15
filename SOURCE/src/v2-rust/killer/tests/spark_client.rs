//! `spark_open` / `spark_sql` / `spark_close` (src/std/spark.killer) against a scripted fake server that speaks the
//! Databricks SQL Statement Execution API 2.0 and the Apache Livy REST API, as documented at
//! https://docs.databricks.com/api/workspace/statementexecution and https://livy.apache.org/docs/latest/rest-api.html.
//! Nothing here talks to a real Databricks workspace or Livy server.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
struct Req {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn line(&self) -> String {
        format!("{} {}", self.method, self.target)
    }
}

struct Reply {
    status: u16,
    body: String,
    delay_ms: u64,
}

fn reply(status: u16, body: &str) -> Reply {
    Reply {
        status,
        body: body.to_string(),
        delay_ms: 0,
    }
}

fn ok(body: &str) -> Reply {
    reply(200, body)
}

type Handler = Box<dyn FnMut(&Req) -> Reply + Send>;

struct State {
    handler: Handler,
    log: Vec<Req>,
}

struct Fake {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl Fake {
    fn start(handler: impl FnMut(&Req) -> Reply + Send + 'static) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State {
            handler: Box::new(handler),
            log: Vec::new(),
        }));
        let shared = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { break };
                let shared = shared.clone();
                std::thread::spawn(move || serve(conn, shared));
            }
        });
        Fake { port, state }
    }

    fn lines(&self) -> Vec<String> {
        self.state.lock().unwrap().log.iter().map(Req::line).collect()
    }

    fn requests(&self) -> Vec<Req> {
        self.state.lock().unwrap().log.clone()
    }
}

fn serve(conn: TcpStream, state: Arc<Mutex<State>>) {
    let Ok(mut writer) = conn.try_clone() else { return };
    let mut reader = BufReader::new(conn);
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let mut headers = Vec::new();
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                if k == "content-length" {
                    len = v.parse().unwrap_or(0);
                }
                headers.push((k, v));
            }
        }
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let req = Req {
            method,
            target,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        };
        let rep = {
            let mut st = state.lock().unwrap();
            st.log.push(req.clone());
            let rep = (st.handler)(&req);
            if rep.delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(rep.delay_ms));
            }
            rep
        };
        let text = format!(
            "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            rep.status,
            rep.body.len(),
            rep.body
        );
        if writer.write_all(text.as_bytes()).is_err() {
            return;
        }
    }
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `src` (with `PORT` replaced) through the binary; returns (success, stdout, stderr).
fn run(port: u16, src: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_spark_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src.replace("PORT", &port.to_string())).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

fn run_ok(port: u16, src: &str) -> String {
    let (ok, out, err) = run(port, src);
    assert!(ok, "script failed: {err}\nstdout: {out}");
    out
}

const DB_OPEN: &str = r#"s = spark_open("databricks+http://127.0.0.1:PORT", {"token": "dapiSECRET", "warehouse_id": "wh1", "wait": 0, "poll_ms": 10, "allow_private": true})
"#;

const LIVY_OPEN: &str = r#"s = spark_open("livy://127.0.0.1:PORT", {"auth": "Bearer livytok", "poll_ms": 10, "allow_private": true, "conf": {"spark.executor.memory": "2g"}})
"#;

const STMTS: &str = "/api/2.0/sql/statements";

fn db_status(id: &str, state: &str) -> String {
    format!(r#"{{"statement_id":"{id}","status":{{"state":"{state}"}}}}"#)
}

fn db_table(id: &str, cols: &str, rows: &str, extra_result: &str) -> String {
    format!(
        r#"{{"statement_id":"{id}","status":{{"state":"SUCCEEDED"}},"manifest":{{"format":"JSON_ARRAY","schema":{{"column_count":1,"columns":{cols}}},"total_chunk_count":1,"total_row_count":1,"truncated":false}},"result":{{"chunk_index":0,"row_offset":0,"data_array":{rows}{extra_result}}}}}"#
    )
}

#[test]
fn databricks_posts_the_documented_body_polls_and_converts_types() {
    let cols = r#"[{"name":"id","position":0,"type_name":"LONG","type_text":"BIGINT"},{"name":"n","position":1,"type_name":"INT","type_text":"INT"},{"name":"price","position":2,"type_name":"DECIMAL","type_text":"DECIMAL(10,2)"},{"name":"ratio","position":3,"type_name":"DOUBLE","type_text":"DOUBLE"},{"name":"ok","position":4,"type_name":"BOOLEAN","type_text":"BOOLEAN"},{"name":"name","position":5,"type_name":"STRING","type_text":"STRING"},{"name":"day","position":6,"type_name":"DATE","type_text":"DATE"},{"name":"nothing","position":7,"type_name":"NULL","type_text":"VOID"},{"name":"big","position":8,"type_name":"LONG","type_text":"BIGINT"}]"#;
    let rows = r#"[["1","7","12.50","0.25","true","ann","2024-01-31",null,"9007199254740993"],["2","-3","0.10","NaN","false",null,"2024-02-01",null,"-5"]]"#;
    let fin = db_table("01ef-abc_1", cols, rows, "");
    let fake = Fake::start(move |r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", STMTS) => ok(&db_status("01ef-abc_1", "PENDING")),
        ("GET", "/api/2.0/sql/statements/01ef-abc_1") => {
            // first poll RUNNING, the second one SUCCEEDED
            static POLLS: AtomicUsize = AtomicUsize::new(0);
            if POLLS.fetch_add(1, Ordering::SeqCst) == 0 {
                ok(&db_status("01ef-abc_1", "RUNNING"))
            } else {
                ok(&fin)
            }
        }
        _ => reply(404, r#"{"error_code":"NOT_FOUND","message":"no route"}"#),
    });
    let src = format!(
        "{DB_OPEN}{}",
        r#"rows = spark_sql(s, "SELECT * FROM t")
println(len(rows), json_encode(rows[0]))
println(rows[1]["ratio"] != rows[1]["ratio"], rows[1]["name"], rows[1]["n"] + 1, type(rows[0]["big"]))
println(spark_close(s), spark_close(s))
try { spark_sql(s, "SELECT 1") } catch e { println(e) }
"#
    );
    let out = run_ok(fake.port, &src);
    assert_eq!(
        out,
        "2 {\"id\":1,\"n\":7,\"price\":12.5,\"ratio\":0.25,\"ok\":true,\"name\":\"ann\",\"day\":\"2024-01-31\",\"nothing\":null,\"big\":9007199254740993}\n\
         true null -2 bigint\ntrue false\nspark_sql: the session is closed\n"
    );
    let reqs = fake.requests();
    assert_eq!(
        fake.lines(),
        vec![
            "POST /api/2.0/sql/statements".to_string(),
            "GET /api/2.0/sql/statements/01ef-abc_1".to_string(),
            "GET /api/2.0/sql/statements/01ef-abc_1".to_string(),
        ]
    );
    assert_eq!(
        reqs[0].body,
        r#"{"warehouse_id":"wh1","statement":"SELECT * FROM t","wait_timeout":"0s","on_wait_timeout":"CONTINUE","format":"JSON_ARRAY","disposition":"INLINE"}"#
    );
    for r in &reqs {
        assert_eq!(r.header("authorization"), Some("Bearer dapiSECRET"));
        assert_eq!(r.header("accept"), Some("application/json"));
    }
    assert_eq!(reqs[0].header("content-type"), Some("application/json"));
    assert!(reqs[1].body.is_empty());
}

#[test]
fn databricks_defaults_catalog_schema_and_wait_timeout_are_sent() {
    let fake = Fake::start(|_| ok(&db_table("s1", r#"[{"name":"x","type_name":"INT"}]"#, "[[\"5\"]]", "")));
    let src = r#"s = spark_open("databricks+http://127.0.0.1:PORT/", {"token": "t", "warehouse_id": "w", "catalog": "main", "schema": "sales", "allow_private": true})
println(json_encode(spark_sql(s, "SELECT 5 AS x")))
"#;
    assert_eq!(run_ok(fake.port, src), "[{\"x\":5}]\n");
    assert_eq!(
        fake.requests()[0].body,
        r#"{"warehouse_id":"w","statement":"SELECT 5 AS x","wait_timeout":"10s","on_wait_timeout":"CONTINUE","format":"JSON_ARRAY","disposition":"INLINE","catalog":"main","schema":"sales"}"#
    );
    assert_eq!(fake.lines(), vec!["POST /api/2.0/sql/statements"]);
}

#[test]
fn databricks_follows_chunk_links_and_chunk_indexes() {
    let cols = r#"[{"name":"id","type_name":"INT"},{"name":"id","type_name":"STRING"}]"#;
    let first = db_table(
        "st9",
        cols,
        r#"[["1","a"],["2","b"]]"#,
        r#","next_chunk_index":1,"next_chunk_internal_link":"/api/2.0/sql/statements/st9/result/chunks/1?row_offset=2""#,
    );
    let fake = Fake::start(move |r| match r.target.as_str() {
        STMTS => ok(&first),
        "/api/2.0/sql/statements/st9/result/chunks/1?row_offset=2" => {
            ok(r#"{"chunk_index":1,"row_offset":2,"row_count":1,"data_array":[["3","c"]],"next_chunk_index":2}"#)
        }
        "/api/2.0/sql/statements/st9/result/chunks/2" => {
            ok(r#"{"chunk_index":2,"row_offset":3,"data_array":[["4",null]]}"#)
        }
        _ => reply(404, "{}"),
    });
    let src = format!(
        "{DB_OPEN}{}",
        r#"rows = spark_sql(s, "SELECT id, id FROM t")
println(len(rows), json_encode(rows))
"#
    );
    assert_eq!(
        run_ok(fake.port, &src),
        "4 [{\"id\":1,\"id_2\":\"a\"},{\"id\":2,\"id_2\":\"b\"},{\"id\":3,\"id_2\":\"c\"},{\"id\":4,\"id_2\":null}]\n"
    );
    assert_eq!(
        fake.lines(),
        vec![
            "POST /api/2.0/sql/statements",
            "GET /api/2.0/sql/statements/st9/result/chunks/1?row_offset=2",
            "GET /api/2.0/sql/statements/st9/result/chunks/2",
        ]
    );
}

#[test]
fn databricks_binds_named_parameters_and_rejects_the_rest() {
    let fake = Fake::start(|_| ok(&db_table("p1", r#"[{"name":"x","type_name":"INT"}]"#, "[]", "")));
    let src = format!(
        "{DB_OPEN}{}",
        r#"println(spark_sql(s, "SELECT :a, :b, :c, :d, :e", {"a": "o'brien", "b": 42, "c": 1.5, "d": true, "e": null, "f": json_parse("9007199254740993")}))
println(spark_sql(s, "SELECT 1", {}))
for bad in [[1, 2], {"1x": 1}, {"a": [1]}, {"a": 1e999}] {
  try { spark_sql(s, "SELECT :a", bad) } catch e { println(e) }
}
"#
    );
    let out = run_ok(fake.port, &src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "[]");
    assert_eq!(lines[1], "[]");
    assert!(
        lines[2].starts_with("spark_sql: Databricks takes named parameters only"),
        "{out}"
    );
    assert!(lines[3].starts_with("spark_sql: bad parameter name \"1x\""), "{out}");
    assert!(
        lines[4].starts_with("spark_sql: parameter \"a\" must be a string"),
        "{out}"
    );
    assert!(
        lines[5].starts_with("spark_sql: parameter \"a\" is not a finite number"),
        "{out}"
    );
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2, "rejected parameters must not reach the server");
    assert!(reqs[0].body.ends_with(
        r#""parameters":[{"name":"a","value":"o'brien"},{"name":"b","value":"42","type":"BIGINT"},{"name":"c","value":"1.5","type":"DOUBLE"},{"name":"d","value":"true","type":"BOOLEAN"},{"name":"e","value":null},{"name":"f","value":"9007199254740993","type":"BIGINT"}]}"#
    ), "{}", reqs[0].body);
    assert!(!reqs[1].body.contains("parameters"), "{}", reqs[1].body);
}

#[test]
fn databricks_statement_failures_carry_the_server_message() {
    let fake = Fake::start(|r| {
        let body = &r.body;
        if body.contains("FAIL ") {
            return ok(
                r#"{"statement_id":"f1","status":{"state":"FAILED","error":{"error_code":"BAD_REQUEST","message":"[TABLE_OR_VIEW_NOT_FOUND] The table or view `nope` cannot be found.","sql_state":"42P01"}}}"#,
            );
        }
        if body.contains("CANCEL") {
            return ok(&db_status("c1", "CANCELED"));
        }
        if body.contains("CLOSE") {
            return ok(&db_status("k1", "CLOSED"));
        }
        if body.contains("ODD") {
            return ok(&db_status("o1", "EXPLODED"));
        }
        if body.contains("NOERR") {
            return ok(r#"{"statement_id":"n1","status":{"state":"FAILED"}}"#);
        }
        if body.contains("TRUNC") {
            return ok(
                r#"{"statement_id":"t1","status":{"state":"SUCCEEDED"},"manifest":{"truncated":true,"schema":{"columns":[]}}}"#,
            );
        }
        if body.contains("DDL") {
            return ok(r#"{"statement_id":"d1","status":{"state":"SUCCEEDED"}}"#);
        }
        reply(500, "unreachable")
    });
    let src = format!(
        "{DB_OPEN}{}",
        r#"for q in ["SELECT * FROM nope FAIL ", "CANCEL", "CLOSE", "ODD", "NOERR", "TRUNC"] {
  try { spark_sql(s, q) } catch e { println(e) }
}
println(spark_sql(s, "DDL"))
"#
    );
    let out = run_ok(fake.port, &src);
    assert_eq!(
        out,
        "spark_sql: statement failed [BAD_REQUEST, SQLSTATE 42P01]: [TABLE_OR_VIEW_NOT_FOUND] The table or view `nope` cannot be found. (statement_id f1)\n\
         spark_sql: statement was canceled (statement_id c1)\n\
         spark_sql: statement was closed before its result could be read (statement_id k1)\n\
         spark_sql: unexpected statement state EXPLODED (statement_id o1)\n\
         spark_sql: statement failed: no message (statement_id n1)\n\
         spark_sql: the server truncated the result (statement_id t1)\n\
         []\n"
    );
}

#[test]
fn databricks_times_out_cancels_the_statement_and_never_waits_forever() {
    let fake = Fake::start(|r| {
        if r.target.ends_with("/cancel") {
            return ok("{}");
        }
        if r.method == "POST" {
            return ok(&db_status("slow1", "PENDING"));
        }
        ok(&db_status("slow1", "RUNNING"))
    });
    let src = r#"s = spark_open("databricks+http://127.0.0.1:PORT", {"token": "t", "warehouse_id": "w", "wait": 0, "poll_ms": 20, "max_wait": 1, "allow_private": true})
t0 = time_ms()
try { spark_sql(s, "SELECT slow") } catch e { println(e) }
println(time_ms() - t0 < 5000)
"#;
    let out = run_ok(fake.port, src);
    assert_eq!(
        out,
        "spark_sql: timed out after 1 s waiting for statement slow1; cancel requested\ntrue\n"
    );
    let lines = fake.lines();
    assert_eq!(lines.first().map(String::as_str), Some("POST /api/2.0/sql/statements"));
    assert_eq!(
        lines.last().map(String::as_str),
        Some("POST /api/2.0/sql/statements/slow1/cancel")
    );
    assert!(lines.len() > 3, "should have polled several times: {lines:?}");
}

#[test]
fn databricks_http_and_protocol_errors_are_clear() {
    let fake = Fake::start(|r| match r.body.as_str() {
        b if b.contains("S401") => reply(
            401,
            r#"{"error_code":"UNAUTHENTICATED","message":"Invalid access token.","details":[]}"#,
        ),
        b if b.contains("S500") => reply(500, "<html>upstream exploded</html>"),
        b if b.contains("S503") => reply(503, ""),
        b if b.contains("BADJSON") => ok("<html>login</html>"),
        b if b.contains("LISTREPLY") => ok("[1,2]"),
        b if b.contains("NOID") => ok(r#"{"status":{"state":"PENDING"}}"#),
        b if b.contains("EVILID") => ok(r#"{"statement_id":"../../x","status":{"state":"PENDING"}}"#),
        b if b.contains("SHORTROW") => ok(&db_table(
            "r1",
            r#"[{"name":"a","type_name":"INT"},{"name":"b","type_name":"INT"}]"#,
            "[[\"1\"]]",
            "",
        )),
        b if b.contains("EVILLINK") => ok(&db_table(
            "r2",
            r#"[{"name":"a","type_name":"INT"}]"#,
            "[[\"1\"]]",
            r#","next_chunk_internal_link":"/other/place""#,
        )),
        _ => reply(404, "{}"),
    });
    let src = format!(
        "{DB_OPEN}{}",
        r#"for q in ["S401", "S500", "S503", "BADJSON", "LISTREPLY", "NOID", "EVILID", "SHORTROW", "EVILLINK"] {
  try { spark_sql(s, q) } catch e { println(e) }
}
"#
    );
    let out = run_ok(fake.port, &src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 9, "{out}");
    assert_eq!(
        lines[0],
        "spark_sql: server answered HTTP 401 UNAUTHENTICATED: Invalid access token. (check the token or credentials)"
    );
    assert_eq!(
        lines[1],
        "spark_sql: server answered HTTP 500: <html>upstream exploded</html>"
    );
    assert_eq!(lines[2], "spark_sql: server answered HTTP 503: (empty response)");
    assert!(
        lines[3].starts_with("spark_sql: malformed JSON in the reply to POST /api/2.0/sql/statements"),
        "{}",
        lines[3]
    );
    assert!(lines[3].contains("<html>login</html>"), "{}", lines[3]);
    assert!(lines[4].contains("expected a JSON object"), "{}", lines[4]);
    assert_eq!(lines[5], "spark_sql: the reply has no usable statement_id");
    assert_eq!(lines[6], "spark_sql: the reply has no usable statement_id");
    assert!(
        lines[7].contains("a result row does not match the schema (2 columns expected)"),
        "{}",
        lines[7]
    );
    assert!(lines[8].contains("unusable next-chunk link"), "{}", lines[8]);
    // the token never appears in an error text
    assert!(!out.contains("dapiSECRET"), "{out}");
}

#[test]
fn databricks_a_stalled_server_and_a_dead_port_fail_instead_of_hanging() {
    let fake = Fake::start(|_| Reply {
        status: 200,
        body: "{}".into(),
        delay_ms: 4000,
    });
    let src = r#"s = spark_open("databricks+http://127.0.0.1:PORT", {"token": "t", "warehouse_id": "w", "wait": 0, "timeout": 1, "allow_private": true})
try { spark_sql(s, "SELECT 1") } catch e { println(e) }
"#;
    let out = run_ok(fake.port, src);
    assert!(
        out.starts_with("spark_sql: cannot complete POST /api/2.0/sql/statements on http://127.0.0.1:"),
        "{out}"
    );
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let out = run_ok(dead, src);
    assert!(out.starts_with("spark_sql: cannot complete POST"), "{out}");
}

#[test]
fn open_validates_addresses_and_options_without_any_network() {
    let src = r#"cases = [
  ["sc://host:15002", {}],
  ["spark://host:7077", {}],
  ["host", {}],
  ["databricks://user:pw@host", {"token": "t", "warehouse_id": "w"}],
  ["databricks://host/api", {"token": "t", "warehouse_id": "w"}],
  ["databricks://host", {"warehouse_id": "w"}],
  ["databricks://host", {"token": "t"}],
  ["databricks://host", {"token": "t", "warehouse_id": "w", "warehouse": "x"}],
  ["databricks://host", {"token": "t", "warehouse_id": "w", "wait": 3}],
  ["databricks://host", {"token": "t", "warehouse_id": "w", "timeout": 0}],
  ["databricks://host", {"token": "t", "warehouse_id": "w", "headers": {"authorization": "x"}}],
  ["livy://host", {"token": "t", "auth": "Basic x"}],
  ["livy://host", {"conf": 5}]
]
for c in cases {
  try { spark_open(c[0], c[1]) } catch e { println(e) }
}
s = spark_open("databricks://adb-1.azuredatabricks.net:443", {"token": "t", "warehouse_id": "w"})
println(type(s), s)
try { spark_sql(5, "SELECT 1") } catch e { println(e) }
try { spark_sql(s, "") } catch e { println(e) }
try { spark_close(null) } catch e { println(e) }
"#;
    let out = run_ok(1, src);
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].contains("unsupported scheme \"sc://\"") && lines[0].contains("Spark Connect"),
        "{out}"
    );
    assert!(lines[1].contains("unsupported scheme \"spark://\""), "{out}");
    assert!(lines[2].contains("needs a scheme"), "{out}");
    assert!(
        lines[3].contains("credentials, query strings and spaces do not belong"),
        "{out}"
    );
    assert!(lines[4].contains("just the workspace host"), "{out}");
    assert!(lines[5].contains("needs opts.token"), "{out}");
    assert!(lines[6].contains("needs opts.warehouse_id"), "{out}");
    assert!(
        lines[7].contains("unknown option \"warehouse\"; allowed: token, warehouse_id"),
        "{out}"
    );
    assert!(lines[8].contains("opts.wait must be 0"), "{out}");
    assert!(lines[9].contains("opts.timeout must be a number >= 1"), "{out}");
    assert!(lines[10].contains("not in opts.headers"), "{out}");
    assert!(lines[11].contains("not both"), "{out}");
    assert!(lines[12].contains("opts.conf must be a dict"), "{out}");
    assert_eq!(lines[13], "__SparkSession <__SparkSession instance>");
    assert!(
        lines[14].contains("must be the session returned by spark_open"),
        "{out}"
    );
    assert!(lines[15].contains("the SQL must be a non-empty string"), "{out}");
    assert!(lines[16].starts_with("spark_close: the argument must be"), "{out}");
    assert_eq!(lines.len(), 17, "{out}");
}

#[test]
fn plain_http_and_private_hosts_need_the_scheme_or_the_option() {
    let (ok_run, out, err) = run(
        1,
        r#"s = spark_open("databricks+http://127.0.0.1:PORT", {"token": "t", "warehouse_id": "w", "wait": 0, "timeout": 2})
try { spark_sql(s, "SELECT 1") } catch e { println(e) }
"#,
    );
    assert!(ok_run, "{err}");
    // a loopback address is refused by the SSRF guard unless allow_private is set; the error says so
    assert!(out.contains("allow_private"), "{out}");
}

fn livy_state(state: &str) -> String {
    format!(r#"{{"id":7,"state":"{state}"}}"#)
}

fn livy_stmt(state: &str, output: &str) -> String {
    format!(r#"{{"id":3,"code":"x","state":"{state}","output":{output},"progress":0.0}}"#)
}

const LIVY_TABLE: &str = r#"{"status":"ok","execution_count":3,"data":{"application/json":{"schema":{"type":"struct","fields":[{"name":"id","type":"integer","nullable":false,"metadata":{}},{"name":"price","type":"decimal(10,2)","nullable":true,"metadata":{}},{"name":"name","type":"string","nullable":true,"metadata":{}},{"name":"big","type":"long","nullable":true,"metadata":{}},{"name":"ok","type":"boolean","nullable":true,"metadata":{}}]},"data":[[1,12.5,"ann",9007199254740993,true],[2,null,null,-5,false]]}}}"#;

#[test]
fn livy_creates_a_session_waits_for_idle_polls_statements_and_deletes_on_close() {
    let fake = Fake::start(|r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", "/sessions") => ok(r#"{"id":7,"name":null,"state":"starting","kind":"sql","log":[]}"#),
        ("GET", "/sessions/7/state") => {
            static N: AtomicUsize = AtomicUsize::new(0);
            if N.fetch_add(1, Ordering::SeqCst) == 0 {
                ok(&livy_state("starting"))
            } else {
                ok(&livy_state("idle"))
            }
        }
        ("POST", "/sessions/7/statements") => ok(&livy_stmt("waiting", "null")),
        ("GET", "/sessions/7/statements/3") => {
            static N: AtomicUsize = AtomicUsize::new(0);
            match N.fetch_add(1, Ordering::SeqCst) {
                0 => ok(&livy_stmt("running", "null")),
                _ => ok(&livy_stmt("available", LIVY_TABLE)),
            }
        }
        ("DELETE", "/sessions/7") => ok(r#"{"msg":"deleted"}"#),
        _ => reply(404, r#"{"msg":"nope"}"#),
    });
    let src = format!(
        "{LIVY_OPEN}{}",
        r#"rows = spark_sql(s, "SELECT * FROM t")
println(len(rows), json_encode(rows[0]))
println(json_encode(rows[1]), type(rows[0]["big"]))
println(spark_close(s))
try { spark_sql(s, "SELECT 1") } catch e { println(e) }
"#
    );
    let out = run_ok(fake.port, &src);
    assert_eq!(
        out,
        "2 {\"id\":1,\"price\":12.5,\"name\":\"ann\",\"big\":9007199254740993,\"ok\":true}\n\
         {\"id\":2,\"price\":null,\"name\":null,\"big\":-5,\"ok\":false} bigint\ntrue\nspark_sql: the session is closed\n"
    );
    assert_eq!(
        fake.lines(),
        vec![
            "POST /sessions",
            "GET /sessions/7/state",
            "GET /sessions/7/state",
            "POST /sessions/7/statements",
            "GET /sessions/7/statements/3",
            "GET /sessions/7/statements/3",
            "DELETE /sessions/7",
        ]
    );
    let reqs = fake.requests();
    assert_eq!(reqs[0].body, r#"{"kind":"sql","conf":{"spark.executor.memory":"2g"}}"#);
    assert_eq!(reqs[3].body, r#"{"code":"SELECT * FROM t","kind":"sql"}"#);
    for r in &reqs {
        assert_eq!(r.header("authorization"), Some("Bearer livytok"));
        assert_eq!(r.header("x-requested-by"), Some("killer"));
    }
}

#[test]
fn livy_statement_errors_cancellation_and_params() {
    let fake = Fake::start(|r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", "/sessions") => ok(&livy_state("idle")),
        ("POST", "/sessions/7/statements") => {
            let id = if r.body.contains("BADSQL") {
                "10"
            } else if r.body.contains("CANC") {
                "11"
            } else if r.body.contains("STATERR") {
                "12"
            } else if r.body.contains("TEXT") {
                "13"
            } else {
                "14"
            };
            ok(&format!(r#"{{"id":{id},"state":"waiting","output":null}}"#))
        }
        ("GET", "/sessions/7/statements/10") => ok(
            r#"{"id":10,"state":"available","output":{"status":"error","execution_count":10,"ename":"Error","evalue":"org.apache.spark.sql.AnalysisException: Table or view not found: nope; line 1 pos 14","traceback":["..."]}}"#,
        ),
        ("GET", "/sessions/7/statements/11") => ok(r#"{"id":11,"state":"cancelled","output":null}"#),
        ("GET", "/sessions/7/statements/12") => {
            ok(r#"{"id":12,"state":"error","output":{"status":"error","ename":"Boom"}}"#)
        }
        ("GET", "/sessions/7/statements/13") => ok(
            r#"{"id":13,"state":"available","output":{"status":"ok","execution_count":1,"data":{"text/plain":"done"}}}"#,
        ),
        ("GET", "/sessions/7/statements/14") => ok(r#"{"id":14,"state":"running","output":null}"#),
        ("POST", "/sessions/7/statements/14/cancel") => ok(r#"{"msg":"canceled"}"#),
        ("DELETE", "/sessions/7") => ok(r#"{"msg":"deleted"}"#),
        _ => reply(404, r#"{"msg":"nope"}"#),
    });
    let src = r#"s = spark_open("livy://127.0.0.1:PORT", {"poll_ms": 10, "max_wait": 1, "allow_private": true})
for q in ["BADSQL", "CANC", "STATERR", "TEXT", "SLOW"] {
  try { println(spark_sql(s, q)) } catch e { println(e) }
}
for p in [[1], {"a": 1}] {
  try { spark_sql(s, "SELECT ?", p) } catch e { println(e) }
}
println(spark_sql(s, "TEXT", {}))
spark_close(s)
"#;
    let out = run_ok(fake.port, src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        "spark_sql: statement failed: org.apache.spark.sql.AnalysisException: Table or view not found: nope; line 1 pos 14"
    );
    assert_eq!(lines[1], "spark_sql: statement was canceled (statement 11)");
    assert_eq!(lines[2], "spark_sql: statement failed: Boom");
    assert_eq!(lines[3], "[]");
    assert_eq!(
        lines[4],
        "spark_sql: timed out after 1 s waiting for statement 14; cancel requested"
    );
    assert!(
        lines[5].starts_with("spark_sql: Livy has no parameter binding"),
        "{out}"
    );
    assert!(
        lines[6].starts_with("spark_sql: Livy has no parameter binding"),
        "{out}"
    );
    assert_eq!(lines[7], "[]");
    assert_eq!(lines.len(), 8, "{out}");
    let all = fake.lines();
    assert!(
        all.contains(&"POST /sessions/7/statements/14/cancel".to_string()),
        "{all:?}"
    );
    assert_eq!(all.last().map(String::as_str), Some("DELETE /sessions/7"));
    // no Authorization header when none was configured; Livy's CSRF header is always sent
    let reqs = fake.requests();
    assert_eq!(reqs[0].header("authorization"), None);
    assert_eq!(reqs[0].header("x-requested-by"), Some("killer"));
    assert_eq!(reqs[0].body, r#"{"kind":"sql"}"#);
}

#[test]
fn livy_session_that_dies_while_starting_reports_the_log_and_is_deleted() {
    let fake = Fake::start(|r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", "/sessions") => ok(r#"{"id":7,"state":"starting"}"#),
        ("GET", "/sessions/7/state") => ok(&livy_state("dead")),
        ("GET", "/sessions/7/log?size=20") => {
            ok(r#"{"id":7,"from":0,"size":2,"log":["YARN queue is full","Application failed"]}"#)
        }
        ("DELETE", "/sessions/7") => ok(r#"{"msg":"deleted"}"#),
        _ => reply(404, "{}"),
    });
    let out = run_ok(
        fake.port,
        r#"try { spark_open("livy://127.0.0.1:PORT", {"poll_ms": 10, "allow_private": true, "user": "ann", "name": "kt"}) } catch e { println(e) }
"#,
    );
    assert_eq!(
        out,
        "spark_open: the Livy session ended in state \"dead\" before it was ready; log: YARN queue is full | Application failed\n"
    );
    assert_eq!(
        fake.lines(),
        vec![
            "POST /sessions",
            "GET /sessions/7/state",
            "GET /sessions/7/log?size=20",
            "DELETE /sessions/7"
        ]
    );
    assert_eq!(
        fake.requests()[0].body,
        r#"{"kind":"sql","proxyUser":"ann","name":"kt"}"#
    );
}

#[test]
fn livy_session_that_never_becomes_idle_times_out_and_is_deleted() {
    let fake = Fake::start(|r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", "/sessions") => ok(r#"{"id":7,"state":"starting"}"#),
        ("GET", "/sessions/7/state") => ok(&livy_state("starting")),
        ("DELETE", "/sessions/7") => ok(r#"{"msg":"deleted"}"#),
        _ => reply(404, "{}"),
    });
    let out = run_ok(
        fake.port,
        r#"try { spark_open("livy://127.0.0.1:PORT", {"poll_ms": 20, "start_timeout": 1, "allow_private": true}) } catch e { println(e) }
"#,
    );
    assert_eq!(
        out,
        "spark_open: timed out after 1 s waiting for Livy session 7 to become idle (state \"starting\"); session deleted\n"
    );
    assert_eq!(fake.lines().last().map(String::as_str), Some("DELETE /sessions/7"));
}

#[test]
fn livy_http_errors_malformed_json_and_flaky_polls() {
    let fake = Fake::start(|r| match (r.method.as_str(), r.target.as_str()) {
        ("POST", "/sessions") => ok(&livy_state("idle")),
        ("POST", "/sessions/7/statements") => {
            let id = if r.body.contains("FLAKY") {
                20
            } else if r.body.contains("BADJSON") {
                21
            } else if r.body.contains("NOID") {
                22
            } else if r.body.contains("S500") {
                23
            } else {
                24
            };
            if id == 22 {
                return ok("{}");
            }
            if id == 23 {
                return reply(500, r#"{"msg":"Session '7' is in state dead"}"#);
            }
            if id == 24 {
                return reply(401, "Unauthorized");
            }
            ok(&format!(r#"{{"id":{id},"state":"waiting"}}"#))
        }
        ("GET", "/sessions/7/statements/20") => {
            static N: AtomicUsize = AtomicUsize::new(0);
            if N.fetch_add(1, Ordering::SeqCst) == 0 {
                reply(502, "bad gateway")
            } else {
                ok(
                    r#"{"id":20,"state":"available","output":{"status":"ok","data":{"application/json":{"schema":{"fields":[{"name":"n","type":"integer"}]},"data":[["5"]]}}}}"#,
                )
            }
        }
        ("GET", "/sessions/7/statements/21") => ok("not json at all"),
        ("DELETE", "/sessions/7") => reply(404, r#"{"msg":"Session '7' not found."}"#),
        _ => reply(404, r#"{"msg":"nope"}"#),
    });
    let src = r#"s = spark_open("livy://127.0.0.1:PORT", {"poll_ms": 10, "allow_private": true})
for q in ["FLAKY", "BADJSON", "NOID", "S500", "OTHER"] {
  try { println(json_encode(spark_sql(s, q))) } catch e { println(e) }
}
try { spark_close(s) } catch e { println(e) }
println(spark_close(s))
"#;
    let out = run_ok(fake.port, src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "[{\"n\":5}]");
    assert!(
        lines[1].starts_with("spark_sql: malformed JSON in the reply to GET /sessions/7/statements/21"),
        "{out}"
    );
    assert!(lines[2].contains("has no statement id"), "{out}");
    assert_eq!(
        lines[3],
        "spark_sql: server answered HTTP 500: Session '7' is in state dead"
    );
    assert_eq!(
        lines[4],
        "spark_sql: server answered HTTP 401: Unauthorized (check the token or credentials)"
    );
    assert_eq!(
        lines[5],
        "spark_close: server answered HTTP 404: Session '7' not found."
    );
    assert_eq!(lines[6], "false");
    let flaky_gets = fake
        .lines()
        .iter()
        .filter(|l| *l == "GET /sessions/7/statements/20")
        .count();
    assert_eq!(flaky_gets, 2, "one failed poll is retried");
}

#[test]
fn spark_tables_runs_show_tables_and_checks_the_name() {
    let fake = Fake::start(|r| {
        let table = db_table(
            "tb",
            r#"[{"name":"namespace","type_name":"STRING"},{"name":"tableName","type_name":"STRING"},{"name":"isTemporary","type_name":"BOOLEAN"}]"#,
            r#"[["default","users","false"]]"#,
            "",
        );
        assert!(r.method == "POST");
        ok(&table)
    });
    let src = format!(
        "{DB_OPEN}{}",
        r#"println(json_encode(spark_tables(s)))
spark_tables(s, "main.sales")
try { spark_tables(s, "x; DROP TABLE y") } catch e { println(e) }
"#
    );
    let out = run_ok(fake.port, &src);
    assert_eq!(
        out,
        "[{\"namespace\":\"default\",\"tableName\":\"users\",\"isTemporary\":false}]\nspark_tables: the database name may only contain letters, digits, _ and .\n"
    );
    let reqs = fake.requests();
    assert!(
        reqs[0].body.contains(r#""statement":"SHOW TABLES""#),
        "{}",
        reqs[0].body
    );
    assert!(
        reqs[1].body.contains(r#""statement":"SHOW TABLES IN main.sales""#),
        "{}",
        reqs[1].body
    );
    assert_eq!(reqs.len(), 2);
}

#[test]
fn a_script_that_defines_its_own_spark_open_keeps_it() {
    let (ok_run, out, err) = run(1, "fn spark_open(a) { return a + 1 }\nprintln(spark_open(1))\n");
    assert!(ok_run, "{err}");
    assert_eq!(out, "2\n");
}
