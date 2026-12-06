//! Prometheus metrics: `serve(..., {metrics: true})` serves the text exposition format 0.0.4 on
//! `/metrics` (off by default), the request counters and the duration histogram move exactly with the
//! requests under concurrency, label values are escaped, the queue-full path counts rejections and
//! answers the scrape 503 too, and the script API (`metric_inc`, `metric_set`) validates names and
//! caps label sets.
//!
//! Every server runs in a child process; ports come from 20000..32000; timeouts are generous.
mod common;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn free_port() -> u16 {
    static USED: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut used = USED.lock().unwrap();
    let start = 20000 + (std::process::id() as u16).wrapping_mul(71).wrapping_add(4000) % 11000;
    for step in 0..12000u16 {
        let port = 20000 + (start - 20000 + step) % 12000;
        if used.contains(&port) {
            continue;
        }
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            used.push(port);
            return port;
        }
    }
    panic!("no free port in 20000..32000")
}

/// A file a handler writes when it starts (`file_write("<lit>", "1")` in the script), so a test waits until
/// the handler runs instead of sleeping a fixed time and hoping. Removed on drop.
struct Started(std::path::PathBuf);

impl Started {
    fn new() -> Started {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "killer_started_{}_{}_{}.txt",
            module_path!(),
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_file(&p);
        Started(p)
    }

    /// The path for a Killer string literal (forward slashes, nothing to escape).
    fn lit(&self) -> String {
        self.0.to_string_lossy().replace('\\', "/")
    }

    fn wait(&self) {
        let started = Instant::now();
        while !self.0.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the handler never started ({})",
                self.0.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Connect and send a GET on this thread, read the reply on another. The server accepts connections in the
/// order they were made, so a connection made after this returns is accepted after this one.
fn send_get(port: u16, path: &str, timeout_s: u64) -> std::thread::JoinHandle<(u16, String)> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let nl = crlf();
    s.write_all(format!("GET {} HTTP/1.1{nl}Host: localhost{nl}Connection: close{nl}{nl}", path).as_bytes())
        .expect("send");
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf).to_string();
        let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let sep = format!("{nl}{nl}");
        let body = text.find(&sep).map(|i| text[i + 4..].to_string()).unwrap_or_default();
        (status, body)
    })
}

struct Server {
    child: Option<Child>,
    path: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn script_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "killer_metrics_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ))
}

fn start(src: &str) -> Server {
    let path = script_path();
    std::fs::write(&path, src).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    Server {
        child: Some(child),
        path,
    }
}

/// Run a script to the end; returns (success, stdout+stderr).
fn run(src: &str) -> (bool, String) {
    let path = script_path();
    std::fs::write(&path, src).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    (
        o.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .replace(&crlf(), "\n"),
    )
}

fn crlf() -> String {
    [13u8 as char, 10u8 as char].iter().collect()
}

/// One GET; returns (status, headers (lower-case names), body). Status 0 = no reply.
fn get_full(port: u16, path: &str, timeout_s: u64) -> (u16, Vec<(String, String)>, String) {
    let mut s = match TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(_) => return (0, vec![], String::new()),
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(timeout_s)));
    let nl = crlf();
    if s.write_all(format!("GET {} HTTP/1.1{nl}Host: localhost{nl}Connection: close{nl}{nl}", path).as_bytes())
        .is_err()
    {
        return (0, vec![], String::new());
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let sep = format!("{nl}{nl}");
    let (head, body) = match text.find(&sep) {
        Some(i) => (text[..i].to_string(), text[i + 4..].to_string()),
        None => (text.clone(), String::new()),
    };
    let headers = head
        .split(&nl)
        .skip(1)
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    (status, headers, body)
}

fn get(port: u16, path: &str, timeout_s: u64) -> (u16, String) {
    let (s, _, b) = get_full(port, path, timeout_s);
    (s, b)
}

fn wait_ready(port: u16) {
    let started = Instant::now();
    loop {
        if get(port, "/ping", 30).0 == 200 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "server never came up on port {}",
            port
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

// --- a tiny parser for the text exposition format 0.0.4 ----------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Sample {
    name: String,
    labels: Vec<(String, String)>,
    value: f64,
}

#[derive(Debug, Default)]
struct Scrape {
    types: HashMap<String, String>,
    samples: Vec<Sample>,
}

fn valid_name(n: &str) -> bool {
    let mut cs = n.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == ':')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

fn parse_value(v: &str) -> Result<f64, String> {
    match v {
        "+Inf" => Ok(f64::INFINITY),
        "-Inf" => Ok(f64::NEG_INFINITY),
        "NaN" => Ok(f64::NAN),
        _ => v.parse::<f64>().map_err(|_| format!("bad value {:?}", v)),
    }
}

/// The family a sample belongs to (`_bucket`/`_sum`/`_count` of a histogram belong to its base name).
fn family_of(name: &str, types: &HashMap<String, String>) -> String {
    if types.contains_key(name) {
        return name.to_string();
    }
    for suf in ["_bucket", "_sum", "_count"] {
        if let Some(base) = name.strip_suffix(suf) {
            if types.get(base).map(|t| t == "histogram") == Some(true) {
                return base.to_string();
            }
        }
    }
    name.to_string()
}

/// Parse and check an exposition: line feed at the end, no blank lines, HELP then TYPE once per
/// family before its samples, valid names, label values with only the three escapes, numeric values.
fn parse(text: &str) -> Result<Scrape, String> {
    if !text.ends_with('\n') {
        return Err("does not end with a line feed".into());
    }
    let mut out = Scrape::default();
    let mut helped: Vec<String> = Vec::new();
    for line in text[..text.len() - 1].split('\n') {
        if line.is_empty() {
            return Err("blank line".into());
        }
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let (name, help) = rest.split_once(' ').ok_or("HELP without text")?;
            if !valid_name(name) || helped.contains(&name.to_string()) {
                return Err(format!("bad or repeated HELP {:?}", name));
            }
            // only \\ and \n may be escaped in HELP
            let mut cs = help.chars();
            while let Some(c) = cs.next() {
                if c == '\\' && !matches!(cs.next(), Some('\\') | Some('n')) {
                    return Err(format!("bad escape in HELP {:?}", help));
                }
            }
            helped.push(name.to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let (name, ty) = rest.split_once(' ').ok_or("TYPE without type")?;
            if !["counter", "gauge", "histogram", "summary", "untyped"].contains(&ty) {
                return Err(format!("bad type {:?}", ty));
            }
            if out.types.contains_key(name) {
                return Err(format!("repeated TYPE {:?}", name));
            }
            if out.samples.iter().any(|s| family_of(&s.name, &out.types) == name) {
                return Err(format!("TYPE {:?} after its samples", name));
            }
            if helped.last().map(|h| h.as_str()) != Some(name) {
                return Err(format!("TYPE {:?} not right after its HELP", name));
            }
            out.types.insert(name.to_string(), ty.to_string());
            continue;
        }
        if line.starts_with('#') {
            return Err(format!("unexpected comment {:?}", line));
        }
        // sample: name[{labels}] value
        let name_end = line.find(['{', ' ']).ok_or("sample without value")?;
        let name = &line[..name_end];
        if !valid_name(name) {
            return Err(format!("bad metric name {:?}", name));
        }
        let mut labels = Vec::new();
        let mut rest = &line[name_end..];
        if rest.starts_with('{') {
            let b = rest.as_bytes();
            let mut i = 1;
            loop {
                if b.get(i) == Some(&b'}') {
                    i += 1;
                    break;
                }
                let eq = rest[i..].find('=').ok_or("label without =")? + i;
                let lname = &rest[i..eq];
                if lname.is_empty()
                    || !lname.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    || lname.starts_with(|c: char| c.is_ascii_digit())
                {
                    return Err(format!("bad label name {:?}", lname));
                }
                if b.get(eq + 1) != Some(&b'"') {
                    return Err("label value not quoted".into());
                }
                let mut j = eq + 2;
                let mut val = String::new();
                loop {
                    match b.get(j) {
                        None => return Err("unterminated label value".into()),
                        Some(b'"') => break,
                        Some(b'\\') => {
                            match b.get(j + 1) {
                                Some(b'\\') => val.push('\\'),
                                Some(b'"') => val.push('"'),
                                Some(b'n') => val.push('\n'),
                                _ => return Err("bad escape in label value".into()),
                            }
                            j += 2;
                        }
                        Some(_) => {
                            let ch = rest[j..].chars().next().unwrap();
                            if ch == '\n' {
                                return Err("raw line feed in label value".into());
                            }
                            val.push(ch);
                            j += ch.len_utf8();
                        }
                    }
                }
                labels.push((lname.to_string(), val));
                i = j + 1;
                match b.get(i) {
                    Some(b',') => i += 1,
                    Some(b'}') => {}
                    _ => return Err("expected , or } after a label".into()),
                }
            }
            rest = &rest[i..];
        }
        let value = rest.strip_prefix(' ').ok_or("no space before the value")?;
        let value = parse_value(value.split(' ').next().unwrap_or(""))?;
        let fam = family_of(name, &out.types);
        if !out.types.contains_key(&fam) {
            return Err(format!("sample {:?} before its TYPE", name));
        }
        out.samples.push(Sample {
            name: name.to_string(),
            labels,
            value,
        });
    }
    // histograms, per label set (the labels apart from `le`): cumulative buckets, +Inf equals _count
    for (fam, ty) in &out.types {
        if ty != "histogram" {
            continue;
        }
        let series_of =
            |s: &Sample| -> Vec<(String, String)> { s.labels.iter().filter(|(k, _)| k != "le").cloned().collect() };
        let mut sets: Vec<Vec<(String, String)>> = Vec::new();
        for s in out.samples.iter().filter(|s| s.name == format!("{}_bucket", fam)) {
            if !sets.contains(&series_of(s)) {
                sets.push(series_of(s));
            }
        }
        for set in sets {
            let buckets: Vec<&Sample> = out
                .samples
                .iter()
                .filter(|s| s.name == format!("{}_bucket", fam) && series_of(s) == set)
                .collect();
            let mut last = 0.0;
            for b in &buckets {
                if b.value < last {
                    return Err(format!("{} buckets are not cumulative", fam));
                }
                last = b.value;
            }
            let inf = buckets
                .iter()
                .find(|b| b.labels.iter().any(|(k, v)| k == "le" && v == "+Inf"))
                .ok_or("no +Inf bucket")?;
            let count = out
                .samples
                .iter()
                .find(|s| s.name == format!("{}_count", fam) && s.labels == set)
                .ok_or("no _count")?;
            if inf.value != count.value {
                return Err(format!("{}: +Inf bucket {} != count {}", fam, inf.value, count.value));
            }
        }
    }
    Ok(out)
}

impl Scrape {
    /// The sample `name` with exactly `labels`. The `server` label (every server series has one) is
    /// ignored unless `labels` names it: these tests run one server per process.
    fn value(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        let with_server = labels.iter().any(|(k, _)| *k == "server");
        self.samples
            .iter()
            .find(|s| {
                let own: Vec<&(String, String)> =
                    s.labels.iter().filter(|(k, _)| with_server || k != "server").collect();
                s.name == name
                    && own.len() == labels.len()
                    && labels.iter().all(|(k, v)| own.iter().any(|(a, b)| a == k && b == v))
            })
            .map(|s| s.value)
    }
    fn or0(&self, name: &str, labels: &[(&str, &str)]) -> f64 {
        self.value(name, labels).unwrap_or(0.0)
    }
}

fn scrape(port: u16, path: &str) -> Scrape {
    let (status, headers, body) = get_full(port, path, 60);
    assert_eq!(status, 200, "scrape failed: {}", body);
    let ct = headers
        .iter()
        .find(|(k, _)| k == "content-type")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    assert!(ct.starts_with("text/plain; version=0.0.4"), "content type {:?}", ct);
    parse(&body).unwrap_or_else(|e| panic!("exposition does not parse: {}\n{}", e, body))
}

#[test]
fn the_parser_rejects_broken_expositions() {
    assert!(parse("# HELP a x\n# TYPE a counter\na 1\n").is_ok());
    assert!(
        parse("# HELP a x\n# TYPE a counter\na 1").is_err(),
        "no final line feed"
    );
    assert!(parse("a 1\n").is_err(), "sample without TYPE");
    assert!(
        parse("# HELP a x\n# TYPE a counter\na{l=\"x\ny\"} 1\n").is_err(),
        "raw line feed"
    );
    assert!(
        parse("# HELP a x\n# TYPE a counter\na{l=\"x\\q\"} 1\n").is_err(),
        "bad escape"
    );
    assert!(parse("# HELP a x\n# TYPE a counter\na one\n").is_err(), "bad value");
}

#[test]
fn metrics_are_off_by_default() {
    let port = free_port();
    let _srv = start(&format!(
        r#"fn h(req) {{ return "handler " + req["path"] }}
serve({port}, h, {{"workers": 2}})
"#
    ));
    wait_ready(port);
    assert_eq!(get(port, "/metrics", 60), (200, "handler /metrics".to_string()));
    assert_eq!(get(port, "/healthz", 60), (200, "handler /healthz".to_string()));
    let port2 = free_port();
    let _srv2 = start(&format!(
        r#"fn h(req) {{ return "handler " + req["path"] }}
serve({port2}, h, {{"metrics": false, "health": false}})
"#
    ));
    wait_ready(port2);
    assert_eq!(get(port2, "/metrics", 60), (200, "handler /metrics".to_string()));
    assert_eq!(get(port2, "/readyz", 60), (200, "handler /readyz".to_string()));
}

#[test]
fn bad_metrics_options_are_errors() {
    let (ok, out) = run("fn h(req) { return \"x\" }\nserve(0, h, {\"metrics\": \"metrics\"})\n");
    assert!(!ok && out.contains("metrics must be true, false or a path"), "{}", out);
    let (ok, out) = run("fn h(req) { return \"x\" }\nserve(0, h, {\"metrics\": 3})\n");
    assert!(!ok && out.contains("metrics must be"), "{}", out);
}

#[test]
fn scrape_parses_and_counts_by_method_and_status() {
    let port = free_port();
    let _srv = start(&format!(
        r#"metric_inc("jobs_done_total", {{"queue": "mail"}}, 3)
metric_set("workers_busy_ratio", 0.25)
fn h(req) {{
  if req["path"] == "/missing" {{
    return {{"status": 404, "body": "no"}}
  }}
  if req["path"] == "/boom" {{
    throw "boom"
  }}
  return "ok"
}}
serve({port}, h, {{"workers": 2, "metrics": "/internal/metrics"}})
"#
    ));
    wait_ready(port);
    // the custom path is served, /metrics is the handler's
    assert_eq!(get(port, "/metrics", 60), (200, "ok".to_string()));
    assert_eq!(get(port, "/missing", 60).0, 404);
    assert_eq!(get(port, "/boom", 60).0, 500);
    let s = scrape(port, "/internal/metrics");
    for (name, ty) in [
        ("killer_http_requests_total", "counter"),
        ("killer_http_request_duration_seconds", "histogram"),
        ("killer_http_in_flight", "gauge"),
        ("killer_http_queue_depth", "gauge"),
        ("killer_http_rejected_total", "counter"),
        ("process_start_time_seconds", "gauge"),
        ("killer_build_info", "gauge"),
        ("jobs_done_total", "counter"),
        ("workers_busy_ratio", "gauge"),
    ] {
        assert_eq!(s.types.get(name).map(|s| s.as_str()), Some(ty), "{}", name);
    }
    // /ping (wait_ready, maybe more than once) and /metrics answered 200; the scrapes are not counted
    assert!(s.or0("killer_http_requests_total", &[("method", "GET"), ("status", "200")]) >= 2.0);
    assert_eq!(
        s.or0("killer_http_requests_total", &[("method", "GET"), ("status", "404")]),
        1.0
    );
    assert_eq!(
        s.or0("killer_http_requests_total", &[("method", "GET"), ("status", "500")]),
        1.0
    );
    let total: f64 = s
        .samples
        .iter()
        .filter(|x| x.name == "killer_http_requests_total")
        .map(|x| x.value)
        .sum();
    assert_eq!(s.value("killer_http_request_duration_seconds_count", &[]), Some(total));
    assert_eq!(s.value("killer_http_in_flight", &[]), Some(0.0));
    assert_eq!(s.value("killer_http_queue_depth", &[]), Some(0.0));
    assert_eq!(s.value("killer_http_rejected_total", &[]), Some(0.0));
    assert_eq!(
        s.value("killer_build_info", &[("version", env!("CARGO_PKG_VERSION"))]),
        Some(1.0)
    );
    let started = s.value("process_start_time_seconds", &[]).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!(started > now - 3600.0 && started <= now + 5.0, "start time {}", started);
    assert_eq!(s.value("jobs_done_total", &[("queue", "mail")]), Some(3.0));
    assert_eq!(s.value("workers_busy_ratio", &[]), Some(0.25));
    // a POST is its own label value; an unknown method is OTHER (bounded label set)
    let post = |method: &str| {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let nl = crlf();
        c.write_all(format!("{method} /x HTTP/1.1{nl}Host: x{nl}Content-Length: 0{nl}{nl}").as_bytes())
            .unwrap();
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
    };
    post("POST");
    post("BREW");
    post("FROB");
    let s = scrape(port, "/internal/metrics");
    assert_eq!(
        s.or0("killer_http_requests_total", &[("method", "POST"), ("status", "200")]),
        1.0
    );
    assert_eq!(
        s.or0("killer_http_requests_total", &[("method", "OTHER"), ("status", "200")]),
        2.0
    );
    assert!(
        !s.samples
            .iter()
            .any(|x| x.labels.iter().any(|(_, v)| v == "BREW" || v == "/x")),
        "method or path leaked into a label"
    );
}

#[test]
fn counters_move_exactly_under_concurrent_requests_twenty_rounds() {
    let port = free_port();
    let _srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/nf" {{
    return {{"status": 404, "body": "nf"}}
  }}
  if req["path"] == "/slowish" {{
    sleep_ms(30)
  }}
  return "ok"
}}
serve({port}, h, {{"workers": 4, "metrics": true}})
"#
    ));
    wait_ready(port);
    let mut before = scrape(port, "/metrics");
    for round in 0..20 {
        let clients: Vec<_> = (0..12)
            .map(|i| {
                std::thread::spawn(move || {
                    let path = match i % 3 {
                        0 => "/nf",
                        1 => "/slowish",
                        _ => "/a",
                    };
                    get(port, path, 120).0
                })
            })
            .collect();
        let codes: Vec<u16> = clients.into_iter().map(|c| c.join().unwrap()).collect();
        assert_eq!(
            codes.iter().filter(|c| **c == 404).count(),
            4,
            "round {}: {:?}",
            round,
            codes
        );
        assert_eq!(
            codes.iter().filter(|c| **c == 200).count(),
            8,
            "round {}: {:?}",
            round,
            codes
        );
        let after = scrape(port, "/metrics");
        let d = |labels: &[(&str, &str)]| {
            after.or0("killer_http_requests_total", labels) - before.or0("killer_http_requests_total", labels)
        };
        assert_eq!(d(&[("method", "GET"), ("status", "200")]), 8.0, "round {}", round);
        assert_eq!(d(&[("method", "GET"), ("status", "404")]), 4.0, "round {}", round);
        let count = |s: &Scrape| s.or0("killer_http_request_duration_seconds_count", &[]);
        assert_eq!(count(&after) - count(&before), 12.0, "round {}", round);
        // the 30 ms requests are in the 0.025 s bucket or above, never below
        let le = |s: &Scrape, b: &str| s.or0("killer_http_request_duration_seconds_bucket", &[("le", b)]);
        assert!(le(&after, "0.025") - le(&before, "0.025") <= 8.0, "round {}", round);
        assert!(
            after.or0("killer_http_request_duration_seconds_sum", &[])
                >= before.or0("killer_http_request_duration_seconds_sum", &[]) + 4.0 * 0.03
        );
        assert_eq!(after.value("killer_http_in_flight", &[]), Some(0.0), "round {}", round);
        assert_eq!(
            after.value("killer_http_queue_depth", &[]),
            Some(0.0),
            "round {}",
            round
        );
        before = after;
    }
}

#[test]
fn a_full_queue_counts_rejections_and_the_scrape_gets_503_too() {
    let port = free_port();
    let started = Started::new();
    let marker = started.lit();
    let srv = start(&format!(
        r#"fn h(req) {{
  if req["path"] == "/slow" {{
    file_write("{marker}", "1")
    sleep_ms(5000)
    return "slow"
  }}
  return "ok"
}}
n = serve({port}, h, {{"workers": 1, "queue": 1, "max_requests": 4, "metrics": true}})
println("served", n)
"#
    ));
    wait_ready(port);
    // A takes the only worker, B waits in the queue (size 1); C and the scrape find the queue full
    let a = std::thread::spawn(move || get(port, "/slow", 120));
    started.wait();
    // B is accepted before every later connection: it takes the queue's only place
    let b = send_get(port, "/b", 120);
    assert_eq!(get(port, "/c", 60).0, 503);
    let busy = get(port, "/metrics", 60);
    assert_eq!(busy.0, 503, "the scrape must not hide an overload: {:?}", busy);
    assert_eq!(a.join().unwrap(), (200, "slow".to_string()));
    assert_eq!(b.join().unwrap(), (200, "ok".to_string()));
    let s = scrape(port, "/metrics");
    assert_eq!(s.value("killer_http_rejected_total", &[]), Some(2.0));
    assert_eq!(s.value("killer_http_queue_depth", &[]), Some(0.0));
    // the rejected ones are not in the request counter (they never reached a worker)
    assert_eq!(
        s.or0("killer_http_requests_total", &[("method", "GET"), ("status", "503")]),
        0.0
    );
    assert_eq!(get(port, "/last", 60), (200, "ok".to_string()));
    assert_eq!(srv.finish(60), "served 4");
}

impl Server {
    fn finish(mut self, secs: u64) -> String {
        let mut child = self.child.take().unwrap();
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(secs) {
                let _ = child.kill();
                panic!("server script hung for more than {} s", secs);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let o = common::proc::wait_output(child, std::time::Duration::from_secs(120));
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .replace(&crlf(), "\n")
        .trim()
        .to_string()
    }
}

#[test]
fn label_values_are_escaped_and_round_trip() {
    let (ok, out) = run(r#"q = chr(34)
bs = chr(92)
nl = chr(10)
metric_inc("odd_total", {"v": "a" + q + "b" + bs + "c" + nl + "d", "w": "plain"})
metric_inc("odd_total", {"v": "x"}, 0.5)
metric_set("odd_gauge", -2, {"z": "ü"})
print(metrics_text())
"#);
    assert!(ok, "{}", out);
    // print adds a line feed of its own
    let out = format!("{}\n", out.trim_end());
    let s = parse(&out).unwrap_or_else(|e| panic!("{}\n{}", e, out));
    assert!(
        out.contains("odd_total{v=\"a\\\"b\\\\c\\nd\",w=\"plain\"} 1\n"),
        "{}",
        out
    );
    assert_eq!(s.value("odd_total", &[("v", "a\"b\\c\nd"), ("w", "plain")]), Some(1.0));
    assert_eq!(s.value("odd_total", &[("v", "x")]), Some(0.5));
    assert_eq!(s.value("odd_gauge", &[("z", "ü")]), Some(-2.0));
    assert_eq!(s.types.get("odd_gauge").map(|s| s.as_str()), Some("gauge"));
}

#[test]
fn script_metrics_validate_names_and_values() {
    let (ok, out) = run(r#"fn check(f) {
  try {
    f()
    println("accepted")
  } catch e {
    println("rejected")
  }
}
check(fn() { metric_inc("9lives") })
check(fn() { metric_inc("has-dash") })
check(fn() { metric_inc("") })
check(fn() { metric_inc("ok:name_1") })
check(fn() { metric_inc("killer_http_requests_total") })
check(fn() { metric_inc("killer_build_info") })
check(fn() { metric_inc("c_total", {"__reserved": "x"}) })
check(fn() { metric_inc("c_total", {"bad-label": "x"}) })
check(fn() { metric_inc("c_total", null, -1) })
check(fn() { metric_inc("c_total", "notadict") })
check(fn() { metric_set("never_made", "x") })
println(contains(metrics_text(), "c_total") or contains(metrics_text(), "never_made"))
check(fn() { metric_inc("c_total") })
check(fn() { metric_set("c_total", 3) })
check(fn() { metric_set("g", 1) })
check(fn() { metric_inc("g", null, -5) })
check(fn() { metric_set("g", "x") })
println(metric_inc("c_total", {"a": 1}, 2), metric_inc("c_total", {"a": 1}))
"#);
    assert!(ok, "{}", out);
    let got: Vec<&str> = out.lines().collect();
    assert_eq!(
        got,
        vec![
            "rejected", "rejected", "rejected", "accepted", "rejected", "rejected", "rejected", "rejected", "rejected",
            "rejected", "rejected", "false", "accepted", "rejected", "accepted", "accepted", "rejected", "2 3"
        ],
        "{}",
        out
    );
}

#[test]
fn label_sets_are_capped_per_metric() {
    let (ok, out) = run(r#"i = 0
while i < 1000 {
  metric_inc("by_user_total", {"user": str(i)})
  i = i + 1
}
try {
  metric_inc("by_user_total", {"user": "one-too-many"})
  println("not capped")
} catch e {
  println("capped:", str(e))
}
metric_inc("by_user_total", {"user": "7"})
metric_inc("other_total", {"user": "one-too-many"})
t = metrics_text()
println(len(split(trim(t), chr(10))))
"#);
    assert!(ok, "{}", out);
    assert!(out.contains("capped:") && out.contains("label sets"), "{}", out);
    // existing series still update, other metrics are not affected, and the exposition stays bounded
    let lines: usize = out.lines().last().unwrap().trim().parse().unwrap();
    assert!(lines > 1000 && lines < 1100, "{} lines", lines);
}

/// Two servers in one process: each has its own `server` label (the `name` option, else the port), so the
/// in-flight and queue gauges and the request counters of one never show up under the other.
#[test]
fn two_servers_in_one_process_report_separate_series() {
    let (pa, pb) = (free_port(), free_port());
    let _srv = start(&format!(
        r#"fn ha(req) {{
  if req["path"] == "/slow" {{
    sleep_ms(6000)
    return "a slow"
  }}
  return "a"
}}
fn hb(req) {{
  return "b"
}}
fn run_b(port) {{
  return serve(port, hb, {{"workers": 2, "metrics": true, "name": "beta"}})
}}
t = async_spawn(run_b, {pb})
serve({pa}, ha, {{"workers": 2, "metrics": true}})
"#
    ));
    wait_ready(pa);
    wait_ready(pb);
    for _ in 0..3 {
        assert_eq!(get(pb, "/x", 60), (200, "b".to_string()));
    }
    let slow = std::thread::spawn(move || get(pa, "/slow", 120));
    let a = pa.to_string();
    let started = Instant::now();
    // the scrape of either server shows both label sets; wait until A's slow handler is running
    let s = loop {
        let s = scrape(pb, "/metrics");
        if s.value("killer_http_in_flight", &[("server", &a)]) == Some(1.0) {
            break s;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "server A never showed the request in flight"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(s.value("killer_http_in_flight", &[("server", "beta")]), Some(0.0));
    assert_eq!(s.value("killer_http_queue_depth", &[("server", &a)]), Some(0.0));
    assert_eq!(s.value("killer_http_queue_depth", &[("server", "beta")]), Some(0.0));
    // wait_ready's /ping and the three /x went to B; only wait_ready's /ping to A so far
    assert!(
        s.or0(
            "killer_http_requests_total",
            &[("server", "beta"), ("method", "GET"), ("status", "200")]
        ) >= 4.0
    );
    let on_a = s.or0(
        "killer_http_requests_total",
        &[("server", &a), ("method", "GET"), ("status", "200")],
    );
    assert!((1.0..4.0).contains(&on_a), "server A counted {} requests", on_a);
    assert_eq!(slow.join().unwrap(), (200, "a slow".to_string()));
    let s = scrape(pa, "/metrics");
    assert_eq!(s.value("killer_http_in_flight", &[("server", &a)]), Some(0.0));
    assert_eq!(
        s.or0(
            "killer_http_requests_total",
            &[("server", &a), ("method", "GET"), ("status", "200")]
        ),
        on_a + 1.0
    );
}

#[test]
fn a_bad_name_option_is_an_error() {
    let (ok, out) =
        run("fn h(req) { return \"x\" }\ntry {\n  serve(0, h, {\"name\": 3})\n} catch e {\n  println(e)\n}\n");
    assert!(ok, "{}", out);
    assert!(out.contains("name must be a string of 1 to 128 bytes"), "{}", out);
}
