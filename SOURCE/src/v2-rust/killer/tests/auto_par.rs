//! Automatic parallel map (speed plan Phase 2-3): `map(list, f)` and `[f(x) for x in list]` over a
//! long list of scalars, with `f` proven pure by purity.rs, may run on `parallel_map` workers. That
//! must never change what a program prints. Every program here runs with auto-parallel on (default)
//! and with `KILLER_NO_AUTO_PAR=1`, and both outputs must be identical. `KILLER_AUTO_PAR_TRACE=1`
//! makes the VM report on stderr when it actually handed work to workers, so the tests also check
//! which programs did and which must stay sequential. Patterned on tests/memo_correctness.rs.
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn write_src(src: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "killer_ap_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    path
}

/// (stdout + stderr without trace lines, did any auto-parallel run happen)
fn run_path(path: &std::path::Path, env: &[(&str, &str)]) -> (String, bool) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(path)
        .arg("--run")
        .env("KILLER_AUTO_PAR_TRACE", "1")
        .env("KILLER_THREADS", "4");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n");
    let traced = err.lines().any(|l| l.starts_with("[auto-par]"));
    let err: Vec<&str> = err.lines().filter(|l| !l.starts_with("[auto-par]")).collect();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        err.join("\n")
    );
    (text.trim().to_string(), traced)
}

/// Output with auto-parallel on, after checking it equals the output with `KILLER_NO_AUTO_PAR=1`
/// (which must never trace). Returns (output, auto-parallel ran).
fn both(src: &str) -> (String, bool) {
    let path = write_src(src); // one file, so error messages name the same path
    let (on, traced) = run_path(&path, &[]);
    let (off, traced_off) = run_path(&path, &[("KILLER_NO_AUTO_PAR", "1")]);
    let _ = std::fs::remove_file(&path);
    assert_eq!(on, off, "auto-parallel on/off differ for:\n{src}");
    assert!(!traced_off, "KILLER_NO_AUTO_PAR=1 still ran in parallel:\n{src}");
    (on, traced)
}

/// A pure function heavy enough (a few ms per element) that the cost threshold is passed.
const WORK: &str = r#"
fn work(x) {
  s = x
  for i in range(60000) {
    s = (s * 31 + i + x) % 1000003
  }
  return s
}
xs = []
for i in range(48) {
  push(xs, i * 7 + 1)
}
"#;

#[test]
fn map_keeps_input_order() {
    let src = format!("{WORK}\nr = map(xs, work)\nprintln(len(r))\nprintln(r)\nseq = []\nfor x in xs {{\n  push(seq, work(x))\n}}\nprintln(r == seq)\n");
    let (out, traced) = both(&src);
    assert!(out.starts_with("48\n["), "{out}");
    assert!(out.ends_with("true"), "{out}");
    assert!(traced, "a long map over a pure heavy function should run in parallel");
}

#[test]
fn comprehension_keeps_input_order() {
    let src = format!("{WORK}\nr = [work(x) for x in xs]\nprintln(r)\nr2 = [work(i) for i in range(40)]\nprintln(r2[39] == work(39))\nprintln(len(r2))\n");
    let (out, traced) = both(&src);
    assert!(out.ends_with("true\n40"), "{out}");
    assert!(
        traced,
        "a long comprehension over a pure heavy function should run in parallel"
    );
}

#[test]
fn first_error_is_the_same_element_and_message() {
    let src = r#"
fn work(x) {
  s = x
  for i in range(60000) {
    s = (s * 31 + i + x) % 1000003
  }
  if x == 29 or x == 41 {
    throw "bad element " + str(x)
  }
  return s
}
xs = []
for i in range(48) {
  push(xs, i)
}
try {
  r = map(xs, work)
  println("no error")
} catch e {
  println("caught: " + str(e))
}
try {
  r = [work(x) for x in xs]
  println("no error")
} catch e {
  println("caught: " + str(e))
}
"#;
    let (out, traced) = both(src);
    assert!(traced, "the failing elements should have been met on workers first");
    assert_eq!(out, "caught: bad element 29\ncaught: bad element 29");
}

#[test]
fn uncaught_error_text_is_the_same() {
    let src = r#"
fn work(x) {
  s = x
  for i in range(60000) {
    s = (s * 31 + i + x) % 1000003
  }
  if x >= 40 {
    return s / (x - 40)
  }
  return s
}
xs = []
for i in range(48) {
  push(xs, i)
}
println(map(xs, work))
"#;
    let (out, traced) = both(src);
    assert!(out.contains("Division by zero"), "{out}");
    assert!(traced, "the failing element should have been met on a worker first");
}

#[test]
fn function_reading_a_reassigned_global_stays_sequential() {
    let src = format!("K = 1\nfn g(x) {{\n  return work(x) + K\n}}\n{WORK}\nK = 5\nprintln(map(xs, g)[0] - work(1))\nr = [g(x) for x in xs]
println(r[1] - work(8))\n");
    let (out, traced) = both(&src);
    assert_eq!(out, "5\n5");
    assert!(!traced, "a function reading a global must not run on workers");
}

#[test]
fn closure_capturing_a_list_stays_sequential() {
    let src = format!("{WORK}\nseen = []\nf = fn(x) {{\n  push(seen, x)\n  return work(x)\n}}\nr = map(xs, f)\nprintln(len(seen))\nprintln(seen[47])\n");
    let (out, traced) = both(&src);
    assert_eq!(out, "48\n330");
    assert!(!traced);
}

#[test]
fn printing_function_stays_sequential() {
    let src = format!(
        "{WORK}\nfn noisy(x) {{\n  println(x)\n  return work(x)\n}}\nr = map(xs, noisy)\nr2 = [noisy(x) for x in xs]\n"
    );
    let (out, traced) = both(&src);
    let expected: Vec<String> = (0..48).map(|i| (i * 7 + 1).to_string()).collect();
    assert_eq!(out, format!("{}\n{}", expected.join("\n"), expected.join("\n")));
    assert!(!traced);
}

#[test]
fn counter_function_stays_sequential() {
    let src = format!("{WORK}\ncount = 0\nfn counted(x) {{\n  global count\n  count = count + 1\n  return work(x)\n}}\nr = map(xs, counted)\nr2 = [counted(x) for x in xs]\nprintln(count)\n");
    let (out, traced) = both(&src);
    assert_eq!(out, "96");
    assert!(!traced);
}

#[test]
fn elements_that_are_lists_stay_sequential() {
    let src = format!("{WORK}\nfn first(p) {{\n  push(p, 0)\n  return work(p[0])\n}}\nps = []\nfor x in xs {{\n  push(ps, [x])\n}}\nr = map(ps, first)\nprintln(len(ps[0]))\n");
    let (out, traced) = both(&src);
    assert_eq!(out, "2");
    assert!(
        !traced,
        "list elements could be changed in place, they are never sent to workers"
    );
}

#[test]
fn empty_and_tiny_lists() {
    let src = format!("{WORK}\nprintln(map([], work))\nprintln(map([3], work) == [work(3)])\nprintln([work(x) for x in []])\nprintln([work(x) for x in [1, 2]] == [work(1), work(2)])\nfn sq(x) {{\n  return x * x\n}}\nprintln(sum(map(range(1000), sq)))\nprintln(sum([sq(i) for i in range(1000)]))\n");
    let (out, traced) = both(&src);
    assert_eq!(out, "[]\ntrue\n[]\ntrue\n332833500\n332833500");
    assert!(!traced, "lists this small or this cheap are not worth workers");
}

#[test]
fn strings_and_mixed_scalars_keep_their_values() {
    let src = r#"
fn tag(x) {
  s = 0
  for i in range(60000) {
    s = (s + i) % 97
  }
  return str(x) + ":" + str(s)
}
xs = []
for i in range(48) {
  if i % 3 == 0 {
    push(xs, "w" + str(i))
  } else if i % 3 == 1 {
    push(xs, i / 4)
  } else {
    push(xs, i % 2 == 0)
  }
}
r = map(xs, tag)
println(r[0])
println(r[1])
println(r[2])
println(r[47])
"#;
    let (out, _) = both(src);
    assert!(out.starts_with("w0:"), "{out}");
}
