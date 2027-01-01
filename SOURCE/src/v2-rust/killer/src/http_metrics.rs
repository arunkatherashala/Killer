//! Prometheus metrics for `serve` and for scripts.
//!
//! The server metrics are kept per server ([`ServerMetrics`], atomics only, no lock on the request
//! path): a request counter per method (a fixed set of eight, anything else is `OTHER`) and status code
//! (100-599), a duration histogram with fixed buckets, the in-flight and queue-depth gauges, and the
//! count of connections refused with `503` because the queue was full. Every series carries a `server`
//! label: the `name` option of `serve`, else the port. A `serve` call with a label already used (the
//! same port again, a restart in the same process) continues that label's series. At most
//! [`MAX_SERVERS`] labels exist per process; servers beyond that share the label `other`, so the
//! number of series stays bounded. [`render`] writes them in the Prometheus text exposition format
//! 0.0.4, followed by the script's own metrics.
//!
//! `process_start_time_seconds` is read from the OS where that is cheap: `GetProcessTimes` on Windows,
//! `/proc/self/stat` (start time in clock ticks after boot) plus `btime` from `/proc/stat` on Linux
//! (whole seconds). Elsewhere (macOS, BSD) it is the moment the `killer` binary's `main` started
//! ([`mark_process_start`]), a few milliseconds later.
//!
//! Script metrics: `metric_inc(name[, labels[, by]])` adds to a counter (or to a gauge that
//! `metric_set` created), `metric_set(name, value[, labels])` sets a gauge, and `metrics_text()`
//! returns the whole exposition. Names must match `[a-zA-Z_:][a-zA-Z0-9_:]*` and may not use the
//! server's own names; label names must match `[a-zA-Z_][a-zA-Z0-9_]*` and may not start with `__`.
//! One metric holds at most [`MAX_LABEL_SETS`] distinct label sets and a process at most
//! [`MAX_FAMILIES`] script metrics, so a label fed from user input cannot grow memory (or the
//! scrape) without bound. Script metrics take a read lock to find an existing series (a write lock
//! only to create one) and update it with an atomic.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::VmError;
use crate::value::Value;

/// Methods with their own label value; any other method is counted as `OTHER`.
const METHODS: [&str; 8] = ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "OTHER"];
/// Status codes 100..=599 each have a counter.
const CODES: usize = 500;
/// Upper bounds (seconds) of the duration histogram buckets; `+Inf` follows.
pub const BUCKETS: [f64; 11] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];
/// Most distinct label sets one script metric may hold.
pub const MAX_LABEL_SETS: usize = 1000;
/// Most script metrics (names) per process.
pub const MAX_FAMILIES: usize = 1000;
/// Longest label value kept (longer values are an error, not truncated).
const MAX_LABEL_VALUE: usize = 1024;

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const ROW: [AtomicU64; CODES] = [ZERO; CODES];

/// Most distinct `server` label values per process; later servers share the label `other`.
pub const MAX_SERVERS: usize = 32;
/// Longest `name` option accepted for the `server` label.
pub const MAX_SERVER_NAME: usize = 128;

/// The metrics of one server (one `server` label value).
pub struct ServerMetrics {
    label: String,
    requests: [[AtomicU64; CODES]; 8],
    /// Non-cumulative bucket counts (the last one is `+Inf`).
    buckets: [AtomicU64; 12],
    sum_ns: AtomicU64,
    count: AtomicU64,
    in_flight: AtomicI64,
    queued: AtomicI64,
    rejected: AtomicU64,
}

static SERVERS: Mutex<Vec<Arc<ServerMetrics>>> = Mutex::new(Vec::new());
static START: OnceLock<f64> = OnceLock::new();

fn servers() -> std::sync::MutexGuard<'static, Vec<Arc<ServerMetrics>>> {
    SERVERS.lock().unwrap_or_else(|p| p.into_inner())
}

/// The metrics for the `server` label `label`, created on first use. Past [`MAX_SERVERS`] labels the
/// shared `other` entry is returned.
pub fn server(label: &str) -> Arc<ServerMetrics> {
    let mut all = servers();
    if let Some(m) = all.iter().find(|m| m.label == label) {
        return Arc::clone(m);
    }
    let label = if all.len() >= MAX_SERVERS { "other" } else { label };
    if let Some(m) = all.iter().find(|m| m.label == label) {
        return Arc::clone(m);
    }
    let m = Arc::new(ServerMetrics {
        label: label.to_string(),
        requests: [ROW; 8],
        buckets: [ZERO; 12],
        sum_ns: AtomicU64::new(0),
        count: AtomicU64::new(0),
        in_flight: AtomicI64::new(0),
        queued: AtomicI64::new(0),
        rejected: AtomicU64::new(0),
    });
    all.push(Arc::clone(&m));
    m
}

/// Record the process start time (the `killer` binary calls this first thing; otherwise the first
/// use of the metrics records it). Where the OS tells when the process was created, that is used.
pub fn mark_process_start() {
    let _ = START.get_or_init(|| os_process_start().unwrap_or_else(now_secs));
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// When the OS created this process (unix seconds), where that is cheap to ask.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn os_process_start() -> Option<f64> {
    type Handle = *mut std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetProcessTimes(h: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing; the four pointers are live
    // u64s (a FILETIME is two u32 words, 8 bytes, and u64 is at least as aligned).
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } != 0;
    // FILETIME: 100 ns intervals since 1601-01-01; 11644473600 s separate that from the unix epoch
    if ok && c > 0 {
        Some(c as f64 / 1e7 - 11_644_473_600.0).filter(|t| *t > 0.0)
    } else {
        None
    }
}

/// When the OS created this process (unix seconds): `/proc/self/stat` field 22 (clock ticks after
/// boot) plus `btime` from `/proc/stat`.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn os_process_start() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // the command name (field 2) is in parentheses and may contain spaces: count from the last ')'
    let after = &stat[stat.rfind(')')? + 1..];
    let ticks: f64 = after.split_whitespace().nth(19)?.parse().ok()?;
    let boot: f64 = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("btime "))
        .and_then(|v| v.trim().parse().ok())?;
    // SAFETY: sysconf only reads a system constant.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz > 0 {
        Some(boot + ticks / hz as f64)
    } else {
        None
    }
}

/// Not asked of the OS here (macOS would need `sysctl kern.proc.pid`): the time of `main` is used.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn os_process_start() -> Option<f64> {
    None
}

fn method_index(m: &str) -> usize {
    METHODS[..7].iter().position(|x| *x == m).unwrap_or(7)
}

impl ServerMetrics {
    /// The `server` label value.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Count one answered request (and its handling time when `took` is given).
    pub fn record(&self, method: &str, status: u16, took: Option<Duration>) {
        let code = (status as usize).clamp(100, 599) - 100;
        self.requests[method_index(method)][code].fetch_add(1, Ordering::Relaxed);
        if let Some(d) = took {
            let s = d.as_secs_f64();
            let b = BUCKETS.iter().position(|le| s <= *le).unwrap_or(BUCKETS.len());
            self.buckets[b].fetch_add(1, Ordering::Relaxed);
            self.sum_ns
                .fetch_add(d.as_nanos().min(u64::MAX as u128) as u64, Ordering::Relaxed);
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// One connection refused because the queue was full.
    pub fn rejected(&self) {
        self.rejected.fetch_add(1, Ordering::Relaxed);
    }

    /// Requests of this server read in full and waiting for a worker.
    pub fn queued(&self) -> i64 {
        self.queued.load(Ordering::SeqCst)
    }

    pub fn queue_add(&self, n: i64) {
        self.queued.fetch_add(n, Ordering::SeqCst);
    }

    /// Handlers of this server running now.
    pub fn in_flight(&self) -> i64 {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// Requests read in full and waiting for a worker, all servers of the process together.
pub fn queued() -> i64 {
    servers().iter().map(|m| m.queued()).sum()
}

/// Handlers running now, all servers of the process together.
pub fn in_flight() -> i64 {
    servers().iter().map(|m| m.in_flight()).sum()
}

/// Counts a running handler of one server for as long as it lives (also on unwind).
pub struct InFlight<'a>(&'a ServerMetrics);

impl<'a> InFlight<'a> {
    pub fn enter(m: &'a ServerMetrics) -> InFlight<'a> {
        m.in_flight.fetch_add(1, Ordering::SeqCst);
        InFlight(m)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

// --- script metrics ------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Counter,
    Gauge,
}

struct Family {
    kind: Kind,
    /// Sorted label pairs -> f64 bits.
    series: RwLock<HashMap<Vec<(String, String)>, Arc<AtomicU64>>>,
}

static FAMILIES: OnceLock<RwLock<HashMap<String, Arc<Family>>>> = OnceLock::new();

fn families() -> &'static RwLock<HashMap<String, Arc<Family>>> {
    FAMILIES.get_or_init(|| RwLock::new(HashMap::new()))
}

/// The names the server uses itself.
const RESERVED: [&str; 3] = ["killer_build_info", "process_start_time_seconds", "killer_http_"];

pub fn valid_metric_name(n: &str) -> bool {
    let mut cs = n.chars();
    match cs.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' || c == ':' => {}
        _ => return false,
    }
    cs.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

pub fn valid_label_name(n: &str) -> bool {
    let mut cs = n.chars();
    match cs.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    !n.starts_with("__") && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn bad<T>(msg: String) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg))
}

fn label_value(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone().into_string(),
        other => format!("{}", other),
    }
}

fn parse_labels(who: &str, v: Option<&Value>) -> Result<Vec<(String, String)>, VmError> {
    let d = match v {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Dict(d)) => d,
        Some(other) => return bad(format!("{}(): labels must be a dict, got {}", who, other.type_name())),
    };
    let mut out = Vec::with_capacity(d.len());
    for (k, v) in d.iter() {
        if !valid_label_name(&k) {
            return bad(format!(
                "{}(): invalid label name {:?} (use [a-zA-Z_][a-zA-Z0-9_]*, not starting with __)",
                who, k
            ));
        }
        let s = label_value(&v);
        if s.len() > MAX_LABEL_VALUE {
            return bad(format!(
                "{}(): label {} is longer than {} bytes",
                who, k, MAX_LABEL_VALUE
            ));
        }
        out.push((k, s));
    }
    out.sort();
    Ok(out)
}

fn number(who: &str, what: &str, v: &Value) -> Result<f64, VmError> {
    let n = match v {
        Value::Number(n) => *n,
        Value::Integer(i) => *i as f64,
        other => {
            return bad(format!(
                "{}(): {} must be a number, got {}",
                who,
                what,
                other.type_name()
            ))
        }
    };
    if !n.is_finite() {
        return bad(format!("{}(): {} must be finite", who, what));
    }
    Ok(n)
}

fn check_name(who: &str, v: Option<&Value>) -> Result<String, VmError> {
    let name = match v {
        Some(Value::Str(s)) => s.clone(),
        _ => return bad(format!("{}(): the first argument must be a metric name", who)),
    };
    if !valid_metric_name(&name) {
        return bad(format!(
            "{}(): invalid metric name {:?} (use [a-zA-Z_:][a-zA-Z0-9_:]*)",
            who, name
        ));
    }
    if RESERVED.iter().any(|r| {
        if r.ends_with('_') {
            name.starts_with(r)
        } else {
            name == *r
        }
    }) {
        return bad(format!("{}(): {} is reserved for the server's own metrics", who, name));
    }
    Ok(name.into_string())
}

/// The series cell for `name`/`labels`, created (as `kind`) when missing. `allowed` checks the kind
/// of the metric before anything is created, so a refused call leaves no empty series behind.
fn cell(
    who: &str,
    name: &str,
    kind: Kind,
    labels: Vec<(String, String)>,
    allowed: impl Fn(Kind) -> Result<(), VmError>,
) -> Result<Arc<AtomicU64>, VmError> {
    let existing = families()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(name)
        .map(|f| f.kind);
    allowed(existing.unwrap_or(kind))?;
    let fam = {
        let found = families().read().unwrap_or_else(|p| p.into_inner()).get(name).cloned();
        match found {
            Some(f) => f,
            None => {
                let mut all = families().write().unwrap_or_else(|p| p.into_inner());
                if !all.contains_key(name) && all.len() >= MAX_FAMILIES {
                    return bad(format!("{}(): too many metrics (at most {})", who, MAX_FAMILIES));
                }
                Arc::clone(all.entry(name.to_string()).or_insert_with(|| {
                    Arc::new(Family {
                        kind,
                        series: RwLock::new(HashMap::new()),
                    })
                }))
            }
        }
    };
    let found = fam
        .series
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(&labels)
        .cloned();
    let c = match found {
        Some(c) => c,
        None => {
            let mut series = fam.series.write().unwrap_or_else(|p| p.into_inner());
            if !series.contains_key(&labels) && series.len() >= MAX_LABEL_SETS {
                return bad(format!("{}(): metric {} already has {} label sets (the cap; do not put unbounded values such as ids or paths in labels)", who, name, MAX_LABEL_SETS));
            }
            Arc::clone(
                series
                    .entry(labels)
                    .or_insert_with(|| Arc::new(AtomicU64::new(0f64.to_bits()))),
            )
        }
    };
    Ok(c)
}

fn metric_inc(args: &[Value]) -> Result<Value, VmError> {
    let who = "metric_inc";
    let name = check_name(who, args.first())?;
    let labels = parse_labels(who, args.get(1))?;
    let by = match args.get(2) {
        None | Some(Value::Null) => 1.0,
        Some(v) => number(who, "by", v)?,
    };
    let c = cell(who, &name, Kind::Counter, labels, |kind| {
        if kind == Kind::Counter && by < 0.0 {
            return bad(format!("{}(): counter {} can only go up (by must be >= 0)", who, name));
        }
        Ok(())
    })?;
    let mut cur = c.load(Ordering::Relaxed);
    loop {
        let next = (f64::from_bits(cur) + by).to_bits();
        match c.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(Value::Number(f64::from_bits(next))),
            Err(actual) => cur = actual,
        }
    }
}

fn metric_set(args: &[Value]) -> Result<Value, VmError> {
    let who = "metric_set";
    let name = check_name(who, args.first())?;
    let value = match args.get(1) {
        Some(v) => number(who, "value", v)?,
        None => return bad(format!("{}(name, value[, labels]) needs a value", who)),
    };
    let labels = parse_labels(who, args.get(2))?;
    let c = cell(who, &name, Kind::Gauge, labels, |kind| {
        if kind == Kind::Counter {
            return bad(format!("{}(): {} is a counter (use metric_inc)", who, name));
        }
        Ok(())
    })?;
    c.store(value.to_bits(), Ordering::Relaxed);
    Ok(Value::Number(value))
}

// --- exposition ------------------------------------------------------------------

/// Escape a label value: backslash, double quote and line feed.
pub fn escape_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

/// A sample value: integers without a fraction, `+Inf`/`-Inf`/`NaN` spelled as Prometheus does.
fn fmt_num(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v.is_infinite() {
        if v > 0.0 {
            "+Inf".to_string()
        } else {
            "-Inf".to_string()
        }
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

fn head(out: &mut String, name: &str, kind: &str, help: &str) {
    out.push_str("# HELP ");
    out.push_str(name);
    out.push(' ');
    out.push_str(help);
    out.push_str("\n# TYPE ");
    out.push_str(name);
    out.push(' ');
    out.push_str(kind);
    out.push('\n');
}

fn labels_text(labels: &[(String, String)]) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = labels
        .iter()
        .map(|(k, v)| format!("{}=\"{}\"", k, escape_label(v)))
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// The whole exposition (text format 0.0.4), ending with a line feed.
pub fn render() -> String {
    mark_process_start();
    let mut out = String::with_capacity(4096);
    let all: Vec<Arc<ServerMetrics>> = {
        let mut v: Vec<Arc<ServerMetrics>> = servers().iter().map(Arc::clone).collect();
        v.sort_by(|a, b| a.label.cmp(&b.label));
        v
    };
    let srv_labels: Vec<String> = all
        .iter()
        .map(|m| format!("server=\"{}\"", escape_label(&m.label)))
        .collect();
    head(
        &mut out,
        "killer_http_requests_total",
        "counter",
        "HTTP requests answered, by server, method and status code.",
    );
    for (m, srv) in all.iter().zip(&srv_labels) {
        for (mi, method) in METHODS.iter().enumerate() {
            for (ci, c) in m.requests[mi].iter().enumerate() {
                let n = c.load(Ordering::Relaxed);
                if n > 0 {
                    out.push_str(&format!(
                        "killer_http_requests_total{{{},method=\"{}\",status=\"{}\"}} {}\n",
                        srv,
                        method,
                        ci + 100,
                        n
                    ));
                }
            }
        }
    }
    head(
        &mut out,
        "killer_http_request_duration_seconds",
        "histogram",
        "Time from a worker taking a request to the reply being written.",
    );
    for (m, srv) in all.iter().zip(&srv_labels) {
        // the count is the sum of the buckets, so `+Inf` and `_count` always agree within one scrape
        let mut cum = 0u64;
        for (i, le) in BUCKETS.iter().enumerate() {
            cum += m.buckets[i].load(Ordering::Relaxed);
            out.push_str(&format!(
                "killer_http_request_duration_seconds_bucket{{{},le=\"{}\"}} {}\n",
                srv, le, cum
            ));
        }
        cum += m.buckets[BUCKETS.len()].load(Ordering::Relaxed);
        out.push_str(&format!(
            "killer_http_request_duration_seconds_bucket{{{},le=\"+Inf\"}} {}\n",
            srv, cum
        ));
        out.push_str(&format!(
            "killer_http_request_duration_seconds_sum{{{}}} {}\n",
            srv,
            fmt_num(m.sum_ns.load(Ordering::Relaxed) as f64 / 1e9)
        ));
        out.push_str(&format!(
            "killer_http_request_duration_seconds_count{{{}}} {}\n",
            srv, cum
        ));
    }
    head(
        &mut out,
        "killer_http_in_flight",
        "gauge",
        "Requests being handled by a worker now.",
    );
    for (m, srv) in all.iter().zip(&srv_labels) {
        out.push_str(&format!("killer_http_in_flight{{{}}} {}\n", srv, m.in_flight().max(0)));
    }
    head(
        &mut out,
        "killer_http_queue_depth",
        "gauge",
        "Requests read in full and waiting for a free worker.",
    );
    for (m, srv) in all.iter().zip(&srv_labels) {
        out.push_str(&format!("killer_http_queue_depth{{{}}} {}\n", srv, m.queued().max(0)));
    }
    head(
        &mut out,
        "killer_http_rejected_total",
        "counter",
        "Connections answered 503 (or closed) because the request queue was full.",
    );
    for (m, srv) in all.iter().zip(&srv_labels) {
        out.push_str(&format!(
            "killer_http_rejected_total{{{}}} {}\n",
            srv,
            m.rejected.load(Ordering::Relaxed)
        ));
    }
    head(
        &mut out,
        "process_start_time_seconds",
        "gauge",
        "Start time of the process since unix epoch in seconds.",
    );
    out.push_str(&format!(
        "process_start_time_seconds {}\n",
        fmt_num((START.get().copied().unwrap_or(0.0) * 1000.0).round() / 1000.0)
    ));
    head(
        &mut out,
        "killer_build_info",
        "gauge",
        "Killer build information; the value is always 1.",
    );
    out.push_str(&format!(
        "killer_build_info{{version=\"{}\"}} 1\n",
        escape_label(env!("CARGO_PKG_VERSION"))
    ));
    // script metrics, sorted by name and label set so the output is stable
    let fams: Vec<(String, Arc<Family>)> = {
        let all = families().read().unwrap_or_else(|p| p.into_inner());
        let mut v: Vec<(String, Arc<Family>)> = all.iter().map(|(k, f)| (k.clone(), Arc::clone(f))).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    for (name, fam) in fams {
        let kind = if fam.kind == Kind::Counter { "counter" } else { "gauge" };
        head(&mut out, &name, kind, "Defined by the script.");
        let mut series: Vec<(Vec<(String, String)>, f64)> = fam
            .series
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(k, c)| (k.clone(), f64::from_bits(c.load(Ordering::Relaxed))))
            .collect();
        series.sort_by(|a, b| a.0.cmp(&b.0));
        for (labels, v) in series {
            out.push_str(&name);
            out.push_str(&labels_text(&labels));
            out.push(' ');
            out.push_str(&fmt_num(v));
            out.push('\n');
        }
    }
    out
}

pub const NAMES: &[&str] = &["metric_inc", "metric_set", "metrics_text"];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    match name {
        "metric_inc" => Some(metric_inc(args)),
        "metric_set" => Some(metric_set(args)),
        "metrics_text" => Some(Ok(Value::Str(render().into()))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_escaping() {
        assert!(valid_metric_name("a_b:c1"));
        assert!(valid_metric_name(":x"));
        assert!(!valid_metric_name("1a"));
        assert!(!valid_metric_name("a-b"));
        assert!(!valid_metric_name(""));
        assert!(valid_label_name("_x"));
        assert!(!valid_label_name("__x"));
        assert!(!valid_label_name("a:b"));
        assert_eq!(escape_label("a\\b\"c\nd"), "a\\\\b\\\"c\\nd");
        assert_eq!(fmt_num(3.0), "3");
        assert_eq!(fmt_num(0.25), "0.25");
        assert_eq!(fmt_num(f64::INFINITY), "+Inf");
    }

    #[test]
    fn render_ends_with_newline_and_has_types() {
        let _ = server("unit-render");
        let t = render();
        assert!(t.ends_with('\n'));
        assert!(t.contains("# TYPE killer_http_request_duration_seconds histogram\n"));
        assert!(t.contains("killer_http_request_duration_seconds_bucket{server=\"unit-render\",le=\"+Inf\"}"));
    }

    #[test]
    fn two_servers_have_separate_series_and_the_labels_are_capped() {
        let a = server("unit-a");
        let b = server("unit-b");
        let _busy = InFlight::enter(&a);
        a.queue_add(3);
        b.record("GET", 200, Some(Duration::from_millis(1)));
        let t = render();
        assert!(t.contains("killer_http_in_flight{server=\"unit-a\"} 1\n"), "{}", t);
        assert!(t.contains("killer_http_in_flight{server=\"unit-b\"} 0\n"), "{}", t);
        assert!(t.contains("killer_http_queue_depth{server=\"unit-a\"} 3\n"), "{}", t);
        assert!(t.contains("killer_http_queue_depth{server=\"unit-b\"} 0\n"), "{}", t);
        assert!(
            t.contains("killer_http_requests_total{server=\"unit-b\",method=\"GET\",status=\"200\"} 1\n"),
            "{}",
            t
        );
        assert!(!t.contains("killer_http_requests_total{server=\"unit-a\""), "{}", t);
        a.queue_add(-3);
        // the same label is the same entry
        assert!(Arc::ptr_eq(&a, &server("unit-a")));
        // past the cap every new label shares `other`
        let many: Vec<Arc<ServerMetrics>> = (0..MAX_SERVERS + 5)
            .map(|i| server(&format!("unit-cap-{}", i)))
            .collect();
        assert!(servers().len() <= MAX_SERVERS + 1);
        assert_eq!(many.last().map(|m| m.label().to_string()).as_deref(), Some("other"));
    }

    #[test]
    fn the_process_start_time_comes_from_the_os_where_supported() {
        let now = now_secs();
        match os_process_start() {
            Some(t) => {
                // this test process started before now, and not days ago
                assert!(t <= now + 1.0 && t > now - 86400.0, "start {} now {}", t, now);
            }
            None => {
                if cfg!(any(windows, target_os = "linux")) {
                    panic!("the OS start time must be available here");
                }
            }
        }
    }
}
