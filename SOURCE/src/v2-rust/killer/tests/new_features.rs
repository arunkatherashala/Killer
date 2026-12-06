//! Tests that need more than one process or a piped stdin: the step debugger and the browser-window helper
//! `gui_show` (run without opening a browser).
mod common;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn script(src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_nf_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    file
}

fn lf(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

const PROGRAM: &str =
    "fn add(a, b) {\n  c = a + b\n  return c\n}\nx = 1\ny = add(x, 2)\nprintln(y)\nprintln(\"done\")\n";

fn debug(input: &str, extra: &[&str]) -> (bool, String, String) {
    let file = script(PROGRAM);
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("debug")
        .arg(&file)
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = common::proc::wait_output(child, std::time::Duration::from_secs(120));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    (out.status.success(), lf(&out.stdout), lf(&out.stderr))
}

#[test]
fn debugger_steps_into_a_call_and_shows_the_call_stack_and_locals() {
    let (ok, out, err) = debug("s\ns\ns\nbt\nlocals\nc\n", &[]);
    assert!(ok, "{err}");
    assert!(out.contains("c = a + b"), "stopped inside add: {out}");
    assert!(out.contains("called from") && out.contains(":6"), "call stack: {out}");
    assert!(
        out.contains("a = 1") && out.contains("b = 2"),
        "locals by source name: {out}"
    );
    assert!(out.contains("3\n") && out.contains("done"), "program output: {out}");
}

#[test]
fn debugger_stops_at_a_breakpoint_and_can_quit() {
    let (ok, out, err) = debug("c\nq\n", &["--break", "3"]);
    assert!(!ok);
    assert!(out.contains("[breakpoint]") && out.contains(":3:"), "{out}");
    assert!(err.contains("stopped by the user"), "{err}");
    assert!(!out.contains("done"), "the program must not continue after quit: {out}");
}

#[test]
fn debugger_next_steps_over_a_call() {
    let (ok, out, err) = debug("n\nn\nn\nc\n", &[]);
    assert!(ok, "{err}");
    assert!(!out.contains("c = a + b"), "next must not enter add: {out}");
    assert!(out.contains("done"));
}

/// A closure with read-only captures (kept in frame slots after its parameter) and an anonymous
/// `fn(v)` passed to `map`: `locals` names every slot after the source.
const CLOSURES: &str = "fn make(base, step) {\n  return fn(x) {\n    y = x + base\n    return y * step\n  }\n}\nf = make(10, 2)\nprintln(f(5))\nsq = map([3], fn(v) {\n  w = v * v\n  return w\n})\nprintln(sq)\n";

#[test]
fn debugger_names_captured_variables_and_lambda_parameters() {
    let file = script(CLOSURES);
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("debug")
        .arg(&file)
        .args(["--break", "3", "--break", "10"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"c\nlocals\nc\nlocals\nc\n")
        .unwrap();
    let out = common::proc::wait_output(child, std::time::Duration::from_secs(120));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    let (text, err) = (lf(&out.stdout), lf(&out.stderr));
    assert!(out.status.success(), "{err}");
    let shown = |part: &str, want: &str| part.lines().any(|l| l.trim_start_matches("(kdb) ") == want);
    let inner = text
        .split(":3:")
        .nth(1)
        .unwrap_or("")
        .split(":10:")
        .next()
        .unwrap_or("");
    for want in ["x = 5", "base = 10", "step = 2"] {
        assert!(shown(inner, want), "closure locals must show {want}: {text}");
    }
    let lambda = text.split(":10:").nth(1).unwrap_or("");
    {
        let want = "v = 3";
        assert!(shown(lambda, want), "lambda locals must show {want}: {text}");
    }
    assert!(
        !text.contains("slot ") && !text.contains("arg0"),
        "no unnamed slots: {text}"
    );
    assert!(text.contains("30\n") && text.contains("[9]"), "program output: {text}");
}

#[test]
fn gui_show_serves_a_page_and_handles_events_then_quits() {
    let src = r#"fn client(port) {
  base = "http://127.0.0.1:" + str(port)
  a = http_get(base + "/", {}, 10)
  b = http_request({"method": "POST", "url": base + "/event/add", "body": 5, "timeout": 10})
  c = http_request({"method": "POST", "url": base + "/event/none", "body": "", "timeout": 10})
  d = http_request({"method": "POST", "url": base + "/quit", "body": "", "timeout": 10})
  return [contains(a, "<h1>hi</h1>") and contains(a, "function send"), b["body"], c["status"], d["status"]]
}
port = free_port()
h = async_spawn(client, port)
n = gui_show("Demo", "<h1>hi</h1>", {"add": fn(d) { return d * 2 }}, {"open": false, "port": port, "max_seconds": 30})
r = async_await(h)
println(r[0], r[1], r[2], r[3], n)
"#;
    let file = script(src);
    // the page is served on 127.0.0.1: the SSRF guard blocks loopback unless it is allowed explicitly
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .env("KILLER_ALLOW_PRIVATE_NET", "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    assert!(out.status.success(), "{}", lf(&out.stderr));
    assert_eq!(lf(&out.stdout).trim(), "true {\"result\":10} 404 200 4");
}

#[test]
fn gui_open_refuses_bad_targets() {
    let file = script("gui_open(\"ftp://example.com/x\")\n");
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    assert!(!out.status.success());
    assert!(
        lf(&out.stderr).contains("not an http(s) address"),
        "{}",
        lf(&out.stderr)
    );
}

/// Breakpoints and stepping in closures and in callbacks run by builtins (OPEN_ITEMS #60).
const CALLBACKS: &str = "xs = [3, 1, 2]
ev = filter(xs, fn(v) {
  keep = v > 1
  return keep
})
total = reduce(xs, fn(acc, v) {
  s = acc + v
  return s
}, 0)
ys = sort(xs, fn(a) {
  d = 0 - a
  return d
})
sq = map(xs, fn(v) { return v * v })
fn outer(n) {
  k = 2
  f = fn(x) {
    print(x * k)
  }
  f(n)
  fn inner(m) {
    t = m * k
    return t
  }
  return inner(n) + 1
}
println(ev, total, ys, sq, outer(4))
";

fn debug_src(src: &str, input: &str, extra: &[&str]) -> (bool, String, String) {
    let file = script(src);
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("debug")
        .arg(&file)
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = common::proc::wait_output(child, std::time::Duration::from_secs(120));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    (out.status.success(), lf(&out.stdout), lf(&out.stderr))
}

/// The source lines the debugger stopped at, in order (`<script>:N:` after each prompt).
fn stops(out: &str) -> Vec<u32> {
    out.split("(kdb) ")
        .flat_map(|part| part.lines())
        .filter_map(|l| {
            let l = l.strip_prefix("[breakpoint] ").unwrap_or(l);
            let rest = l.strip_prefix("<script>:")?;
            rest.split(':').next()?.parse().ok()
        })
        .collect()
}

#[test]
fn debugger_breakpoints_on_callback_return_lines_hit_once_per_call() {
    let cont = "c\n".repeat(40);
    let (ok, out, err) = debug_src(CALLBACKS, &cont, &["-b", "4", "-b", "8", "-b", "12", "-b", "23"]);
    assert!(ok, "{err}");
    let s = stops(&out);
    // first stop is the program's first line; then filter, reduce and sort run their callbacks 3 times each
    // (sort may call its key function in any order, but once per element), and inner once
    let count = |n: u32| s.iter().filter(|&&l| l == n).count();
    assert_eq!(count(4), 3, "filter callback `return keep`: {out}");
    assert_eq!(count(8), 3, "reduce callback `return s`: {out}");
    assert_eq!(count(12), 3, "sort callback `return d`: {out}");
    assert_eq!(count(23), 1, "nested function `return t`: {out}");
    assert!(out.contains("[3, 2] 6 [3, 2, 1] [9, 1, 4] 9"), "program output: {out}");
}

#[test]
fn debugger_breakpoint_on_a_closures_last_line_stops_only_when_it_runs() {
    let (ok, out, err) = debug_src(CALLBACKS, &"c\n".repeat(10), &["-b", "18"]);
    assert!(ok, "{err}");
    // once, inside the call `f(n)`: not again while the closure value is built in outer's frame
    assert_eq!(stops(&out), vec![1, 18], "{out}");
    // stepping through outer: the closure's body is not visited when it is defined
    let (ok, out, err) = debug_src(CALLBACKS, &format!("c\n{}", "s\n".repeat(12)), &["-b", "16"]);
    assert!(ok, "{err}");
    let s = stops(&out);
    let at = s.iter().position(|&l| l == 16).unwrap();
    assert_eq!(&s[at..at + 8], &[16, 17, 20, 18, 20, 21, 25, 22], "{out}");
}

#[test]
fn debugger_breakpoint_on_a_calling_line_does_not_fire_again_after_the_call() {
    let (ok, out, err) = debug_src(CALLBACKS, &"c\n".repeat(10), &["-b", "2", "-b", "20", "-b", "25"]);
    assert!(ok, "{err}");
    assert_eq!(stops(&out), vec![1, 2, 20, 25], "{out}");
}

#[test]
fn debugger_breakpoint_on_a_one_line_callback_hits_for_every_call() {
    let (ok, out, err) = debug_src(CALLBACKS, &"c\n".repeat(10), &["-b", "14"]);
    assert!(ok, "{err}");
    // the statement itself, then each of the three calls of `fn(v) { return v * v }`
    assert_eq!(stops(&out), vec![1, 14, 14, 14, 14], "{out}");
}

#[test]
fn debugger_next_does_not_enter_callbacks_and_finish_leaves_them() {
    let (ok, out, err) = debug_src(CALLBACKS, &"n\n".repeat(20), &[]);
    assert!(ok, "{err}");
    assert_eq!(stops(&out), vec![1, 2, 6, 10, 14, 15, 27], "{out}");
    // finish inside a callback: back at the statement that called filter, then on to the next one
    let (ok, out, err) = debug_src(CALLBACKS, "c\nd 3\nf\nn\nc\n", &["-b", "3"]);
    assert!(ok, "{err}");
    assert_eq!(stops(&out), vec![1, 3, 2, 6], "{out}");
    // next on a callback's last line: the next call of the callback, not its builtin's internals
    let (ok, out, err) = debug_src(CALLBACKS, "c\nd 4\nn\nn\nc\n", &["-b", "4"]);
    assert!(ok, "{err}");
    assert_eq!(stops(&out), vec![1, 4, 3, 4], "{out}");
}
