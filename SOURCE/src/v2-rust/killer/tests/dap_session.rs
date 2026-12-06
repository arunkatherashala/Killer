//! A scripted Debug Adapter Protocol session against the real `killer_dap` binary over pipes.

mod common;
use common::proc::Proc;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Longest wait for one message from the adapter, or for it to exit.
const LIMIT: Duration = Duration::from_secs(60);

struct Dap {
    child: Proc,
    seq: i64,
    log: Vec<String>,
}

impl Dap {
    fn start() -> Dap {
        let child = Proc::spawn(
            Command::new(env!("CARGO_BIN_EXE_killer_dap"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            "killer_dap",
        );
        Dap {
            child,
            seq: 0,
            log: Vec::new(),
        }
    }

    fn send(&mut self, command: &str, args: &str) -> i64 {
        self.seq += 1;
        let body = format!(
            r#"{{"seq":{},"type":"request","command":"{}","arguments":{}}}"#,
            self.seq, command, args
        );
        let stdin = self.child.stdin();
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        stdin.flush().unwrap();
        self.seq
    }

    fn read(&mut self) -> String {
        let mut len = 0usize;
        loop {
            let line = match self.child.try_line(LIMIT) {
                Ok(Some(l)) => l,
                Ok(None) => self.child.fail(&format!("adapter closed; log: {:#?}", self.log)),
                Err(why) => self
                    .child
                    .fail(&format!("{why} waiting for a message; log: {:#?}", self.log)),
            };
            let t = line.trim();
            if t.is_empty() {
                break;
            }
            if let Some(v) = t.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap();
            }
        }
        let buf = self.child.exact(len, LIMIT);
        let m = String::from_utf8(buf).unwrap();
        self.log.push(m.clone());
        m
    }

    /// Read messages until one contains all of `needles`; returns it.
    fn until(&mut self, needles: &[&str]) -> String {
        for _ in 0..200 {
            let m = self.read();
            if needles.iter().all(|n| m.contains(n)) {
                return m;
            }
        }
        panic!("never saw {needles:?}; log: {:#?}", self.log);
    }

    fn request(&mut self, command: &str, args: &str) -> String {
        let id = self.send(command, args);
        self.until(&[&format!("\"request_seq\":{id}"), "\"type\":\"response\""])
    }
}

#[test]
fn breakpoint_step_variables_continue() {
    let dir = std::env::temp_dir().join(format!("killer_dap_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prog = dir.join("prog.killer");
    std::fs::write(
        &prog,
        "x = 1\nfn f(a) {\n  b = a + 1\n  return b\n}\ny = f(x)\nprint(\"finished\")\n",
    )
    .unwrap();
    let path = prog.display().to_string().replace('\\', "/");

    let mut d = Dap::start();
    let r = d.request("initialize", r#"{"adapterID":"killer"}"#);
    assert!(r.contains("supportsConfigurationDoneRequest"), "{r}");
    d.until(&["\"event\":\"initialized\""]);
    assert!(d
        .request("launch", &format!(r#"{{"program":"{path}"}}"#))
        .contains("\"success\":true"));
    let r = d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[{{"line":3}}]}}"#),
    );
    assert!(r.contains("\"verified\":true") && r.contains("\"line\":3"), "{r}");
    d.request("configurationDone", "{}");

    let stopped = d.until(&["\"event\":\"stopped\""]);
    assert!(stopped.contains("\"reason\":\"breakpoint\""), "{stopped}");

    let st = d.request("stackTrace", r#"{"threadId":1}"#);
    assert!(
        st.contains("\"line\":3") && st.contains("\"name\":\"f\"") && st.contains("prog.killer"),
        "{st}"
    );
    let sc = d.request("scopes", r#"{"frameId":1}"#);
    assert!(sc.contains("Locals") && sc.contains("Globals"), "{sc}");
    let locals = d.request("variables", r#"{"variablesReference":1}"#);
    assert!(
        locals.contains("\"name\":\"a\"") && locals.contains("\"value\":\"1\""),
        "{locals}"
    );
    let globals = d.request("variables", r#"{"variablesReference":2}"#);
    assert!(globals.contains("\"name\":\"x\""), "{globals}");

    // step to the next line: `b` now exists
    d.request("next", r#"{"threadId":1}"#);
    let stopped = d.until(&["\"event\":\"stopped\""]);
    assert!(stopped.contains("\"reason\":\"step\""), "{stopped}");
    let st = d.request("stackTrace", r#"{"threadId":1}"#);
    assert!(st.contains("\"line\":4"), "{st}");
    let locals = d.request("variables", r#"{"variablesReference":1}"#);
    assert!(
        locals.contains("\"name\":\"b\"") && locals.contains("\"value\":\"2\""),
        "{locals}"
    );

    d.request("continue", r#"{"threadId":1}"#);
    let out = d.until(&["\"event\":\"output\"", "finished"]);
    assert!(out.contains("stdout"));
    d.until(&["\"event\":\"terminated\""]);
    d.request("disconnect", "{}");
    d.child.wait(LIMIT);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stop_on_entry_and_step_over_a_call() {
    let dir = std::env::temp_dir().join(format!("killer_dap2_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prog = dir.join("p2.killer");
    std::fs::write(&prog, "fn g() {\n  return 5\n}\nv = g()\nw = v + 1\nprint(w)\n").unwrap();
    let path = prog.display().to_string().replace('\\', "/");
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}","stopOnEntry":true}}"#));
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[]}}"#),
    );
    d.request("configurationDone", "{}");
    d.until(&["\"reason\":\"entry\""]);
    assert!(d.request("stackTrace", "{}").contains("\"line\":4"));
    // `next` over `v = g()` must land on line 5, not inside g
    d.request("next", "{}");
    d.until(&["\"event\":\"stopped\""]);
    assert!(d.request("stackTrace", "{}").contains("\"line\":5"));
    d.request("continue", "{}");
    d.until(&["\"event\":\"terminated\""]);
    d.request("disconnect", "{}");
    d.child.wait(LIMIT);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Read-only captures live in frame slots after the parameters, and an anonymous `fn(v)` has no
/// declaration the adapter could read names from: the debug info names them.
#[test]
fn captured_variables_and_lambda_parameters_are_shown_by_name() {
    watchdog(120);
    let (prog, path) = temp_prog(
        "caps",
        "fn make(base, step) {\n  return fn(x) {\n    y = x + base\n    return y * step\n  }\n}\nf = make(10, 2)\nprintln(f(5))\nsq = map([3], fn(v) {\n  w = v * v\n  return w\n})\nprintln(sq)\n",
    );
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}"}}"#));
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[{{"line":3}},{{"line":10}}]}}"#),
    );
    d.request("configurationDone", "{}");

    d.until(&["\"event\":\"stopped\""]);
    assert!(d.request("stackTrace", "{}").contains("\"line\":3"));
    let locals = d.request("variables", r#"{"variablesReference":1}"#);
    for (name, value) in [("x", "5"), ("base", "10"), ("step", "2")] {
        assert!(
            locals.contains(&format!(r#""name":"{name}","value":"{value}""#)),
            "{name} = {value} in {locals}"
        );
    }
    assert!(!locals.contains("slot"), "{locals}");
    let globals = d.request("variables", r#"{"variablesReference":2}"#);
    assert!(
        !globals.contains(r#""name":"x""#) && !globals.contains(r#""name":"base""#),
        "{globals}"
    );

    d.request("continue", "{}");
    d.until(&["\"event\":\"stopped\""]);
    assert!(d.request("stackTrace", "{}").contains("\"line\":10"));
    let locals = d.request("variables", r#"{"variablesReference":1}"#);
    assert!(locals.contains(r#""name":"v","value":"3""#), "{locals}");
    assert!(!locals.contains("slot"), "{locals}");

    d.request("continue", "{}");
    d.until(&["\"event\":\"terminated\""]);
    d.request("disconnect", "{}");
    d.child.wait(LIMIT);
    let _ = std::fs::remove_dir_all(prog.parent().unwrap());
}

/// Hang guard: a regression must fail the run, not block it forever on a pipe read.
fn watchdog(secs: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        eprintln!("dap_session watchdog: test still blocked after {secs} s");
        std::process::exit(101);
    });
}

fn temp_prog(tag: &str, text: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("killer_dap_{}_{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let prog = dir.join("prog.killer");
    std::fs::write(&prog, text).unwrap();
    let path = prog.display().to_string().replace('\\', "/");
    (prog, path)
}

#[test]
fn a_debuggee_that_dies_before_connecting_still_ends_the_session() {
    watchdog(120);
    // syntax error: the child exits with code 1 without ever connecting to the adapter
    let (_p, path) = temp_prog("dies", "fn f( {\n");
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}"}}"#));
    d.request("configurationDone", "{}");
    let exited = d.until(&["\"event\":\"exited\""]);
    assert!(exited.contains("\"exitCode\":1"), "{exited}");
    d.until(&["\"event\":\"terminated\""]);
    // its error output is delivered before the exit
    let before_exit = d
        .log
        .iter()
        .position(|m| m.contains("\"event\":\"output\""))
        .expect("an output event");
    let exit_pos = d.log.iter().position(|m| m.contains("\"event\":\"exited\"")).unwrap();
    assert!(before_exit < exit_pos, "{:#?}", d.log);
}

#[test]
fn set_breakpoints_for_another_file_does_not_replace_the_programs_breakpoints() {
    watchdog(120);
    let (_p, path) = temp_prog(
        "bps",
        "x = 1\nfn f(a) {\n  b = a + 1\n  return b\n}\ny = f(x)\nprint(\"finished\")\n",
    );
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}"}}"#));
    let r = d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[{{"line":3}}]}}"#),
    );
    assert!(r.contains("\"verified\":true"), "{r}");
    // another file's breakpoints: reported unverified, and the program's own are kept
    let other = if cfg!(windows) {
        "C:/nowhere/other.killer"
    } else {
        "/nowhere/other.killer"
    };
    let r = d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{other}"}},"breakpoints":[{{"line":7}}]}}"#),
    );
    assert!(r.contains("\"verified\":false"), "{r}");
    d.request("configurationDone", "{}");
    let stopped = d.until(&["\"event\":\"stopped\""]);
    assert!(stopped.contains("\"reason\":\"breakpoint\""), "{stopped}");
    let st = d.request("stackTrace", r#"{"threadId":1}"#);
    assert!(st.contains("\"line\":3"), "{st}");
    d.request("continue", r#"{"threadId":1}"#);
    d.until(&["\"event\":\"terminated\""]);
}

#[test]
fn oversized_and_non_utf8_frames_do_not_close_the_adapter() {
    watchdog(120);
    let mut d = Dap::start();
    // a frame over the cap: refused, body discarded, next request answered
    let big = 33 * 1024 * 1024usize;
    let stdin = d.child.stdin();
    write!(stdin, "Content-Length: {}\r\n\r\n", big).unwrap();
    let chunk = vec![b' '; 1024 * 1024];
    for _ in 0..33 {
        stdin.write_all(&chunk).unwrap();
    }
    stdin.flush().unwrap();
    // a body with bytes that are not UTF-8
    let mut body = br#"{"seq":50,"type":"request","command":"threads","arguments":{"x":""#.to_vec();
    body.extend_from_slice(&[0xff, 0xfe]);
    body.extend_from_slice(br#""}}"#);
    let stdin = d.child.stdin();
    write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
    stdin.write_all(&body).unwrap();
    stdin.flush().unwrap();
    let r = d.until(&["\"request_seq\":50"]);
    assert!(r.contains("\"success\":true"), "{r}");
    let r = d.request("threads", "{}");
    assert!(r.contains("\"main\""), "{r}");
}

/// Line of the frame `stackTrace` reports.
fn top_line(d: &mut Dap) -> i64 {
    let st = d.request("stackTrace", "{}");
    let at = st.find("\"line\":").expect("a frame line") + 7;
    st[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap()
}

fn stop_and_line(d: &mut Dap) -> (String, i64) {
    let stopped = d.until(&["\"event\":\"stopped\""]);
    (stopped, top_line(d))
}

/// Breakpoints and stepping inside callbacks run by builtins (OPEN_ITEMS #60): a `return` line in
/// a `map` callback is hit once per call, `next` does not enter callbacks, `stepOut` leaves one.
#[test]
fn callbacks_breakpoints_next_and_step_out() {
    watchdog(120);
    let src = "out = map([3, 4], fn(v) {\n  w = v * v\n  return w\n})\nev = filter([1, 2], fn(x) {\n  keep = x > 1\n  return keep\n})\nprint(out, ev)\n";
    let (prog, path) = temp_prog("cb", src);
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}"}}"#));
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[{{"line":3}}]}}"#),
    );
    d.request("configurationDone", "{}");

    // the `return w` line, once per element
    for v in ["3", "4"] {
        let (stopped, line) = stop_and_line(&mut d);
        assert!(
            stopped.contains("\"reason\":\"breakpoint\"") && line == 3,
            "{stopped} at {line}"
        );
        let st = d.request("stackTrace", "{}");
        assert!(st.contains("\"name\":\"<lambda>\""), "{st}");
        let locals = d.request("variables", r#"{"variablesReference":1}"#);
        assert!(locals.contains(&format!(r#""name":"v","value":"{v}""#)), "{locals}");
        if v == "3" {
            d.request("continue", "{}");
        }
    }
    // stepOut from the callback: the statement after the `map` call, not the filter callback
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[]}}"#),
    );
    d.request("stepOut", "{}");
    let (_, line) = stop_and_line(&mut d);
    assert_eq!(line, 5, "stepOut leaves the callback");
    // next over the `filter` statement does not stop in its callback
    d.request("next", "{}");
    let (_, line) = stop_and_line(&mut d);
    assert_eq!(line, 9, "next steps over the callback");
    d.request("continue", "{}");
    d.until(&["\"event\":\"output\"", "[9, 16] [2]"]);
    d.until(&["\"event\":\"terminated\""]);
    d.request("disconnect", "{}");
    d.child.wait(LIMIT);
    let _ = std::fs::remove_dir_all(prog.parent().unwrap());
}

/// `next` inside a recursive function stays in the same call (the old range-based check could not
/// tell the frames of one function apart).
#[test]
fn next_in_a_recursive_function_stays_in_its_call() {
    watchdog(120);
    let src = "fn fact(n) {\n  if n <= 1 {\n    return 1\n  }\n  r = n * fact(n - 1)\n  return r\n}\nprint(fact(3))\n";
    let (prog, path) = temp_prog("rec", src);
    let mut d = Dap::start();
    d.request("initialize", "{}");
    d.request("launch", &format!(r#"{{"program":"{path}"}}"#));
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[{{"line":5}}]}}"#),
    );
    d.request("configurationDone", "{}");
    let (_, line) = stop_and_line(&mut d);
    assert_eq!(line, 5);
    d.request(
        "setBreakpoints",
        &format!(r#"{{"source":{{"path":"{path}"}},"breakpoints":[]}}"#),
    );
    d.request("next", "{}");
    let (_, line) = stop_and_line(&mut d);
    assert_eq!(line, 6, "next over the recursive call");
    let locals = d.request("variables", r#"{"variablesReference":1}"#);
    assert!(
        locals.contains(r#""name":"r","value":"6""#),
        "the outermost call: {locals}"
    );
    d.request("continue", "{}");
    d.until(&["\"event\":\"terminated\""]);
    d.request("disconnect", "{}");
    d.child.wait(LIMIT);
    let _ = std::fs::remove_dir_all(prog.parent().unwrap());
}
