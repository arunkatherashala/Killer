//! `KILLER_NO_JIT=1` turns the loop JIT (`jit_x86`) and the function JIT (`jit_fn`) off on every
//! path that enters them: direct calls, closures, the memo-miss path, `call_value_fast` (task
//! entries, `parallel_map`, `map` / `filter` / `reduce` / `sort` callbacks). Every program must
//! print the same with and without it (errors included), and `jit_stats()` must show that no
//! native code ran with it.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_nojit_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in ["KILLER_NO_JIT", "KILLER_MEMO", "KILLER_NO_IC"] {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    text.replace("\r\n", "\n").replace(&name, "<file>").trim().to_string()
}

/// Same output with the JIT on, with `KILLER_NO_JIT=1`, and with it plus `KILLER_MEMO=0`.
fn same(src: &str) -> String {
    let on = run(src, &[]);
    assert_eq!(
        on,
        run(src, &[("KILLER_NO_JIT", "1")]),
        "KILLER_NO_JIT=1 changes:\n{src}"
    );
    assert_eq!(
        on,
        run(src, &[("KILLER_NO_JIT", "1"), ("KILLER_MEMO", "0")]),
        "KILLER_NO_JIT=1 KILLER_MEMO=0 changes:\n{src}"
    );
    on
}

const NUMERIC: &str = r#"fn f(n) {
  s = 0
  for i in range(n) {
    s = s + i * 2 % 7
  }
  return s
}
fn g(a, b) {
  return a * b + 1
}
t = 0
for k in range(300) {
  t = t + f(50) + g(k, 3)
}
i = 0
w = 0
while i < 5000 {
  w = w + i % 3
  i = i + 1
}
println(t)
println(w)
st = jit_stats()
println(st["native_calls"] > 0 or st["compiled_loops"] > 0)
"#;

#[test]
fn numeric_functions_and_loops_give_the_same_output() {
    let out = same(&NUMERIC.replace("println(st[\"native_calls\"] > 0 or st[\"compiled_loops\"] > 0)\n", ""));
    let f50: i64 = (0..50).map(|i| i * 2 % 7).sum();
    let g: i64 = (0..300).map(|k| k * 3 + 1).sum();
    let w: i64 = (0..5000).map(|i| i % 3).sum();
    assert_eq!(out, format!("{}\n{}", 300 * f50 + g, w));
}

#[test]
fn no_native_code_runs_with_the_switch() {
    let on = run(NUMERIC, &[]);
    let off = run(NUMERIC, &[("KILLER_NO_JIT", "1")]);
    // the JIT emits x86-64 code only; on other CPUs (the aarch64 macOS runners) nothing runs natively
    if cfg!(target_arch = "x86_64") {
        assert!(on.ends_with("true"), "the JIT should run native code here:\n{on}");
    } else {
        assert!(
            on.ends_with("false"),
            "native code ran on a CPU the JIT does not target:\n{on}"
        );
    }
    assert!(off.ends_with("false"), "native code ran with KILLER_NO_JIT=1:\n{off}");
    let counts = NUMERIC.replace(
        "println(st[\"native_calls\"] > 0 or st[\"compiled_loops\"] > 0)\n",
        "println(st[\"native_calls\"] + st[\"compiled_loops\"])\n",
    );
    assert!(run(&counts, &[("KILLER_NO_JIT", "1")]).ends_with("\n0"));
}

#[test]
fn closures_callbacks_and_sort_keys() {
    same(
        r#"k = 3
fn mk(m) {
  return fn(x) {
    return x * m + 1
  }
}
h = mk(5)
xs = range(200)
println(sum(map(xs, h)))
println(len(filter(xs, fn(x) { return x % 3 == 0 })))
println(reduce(xs, fn(a, b) { return a + b * 2 }, 0))
fn key(x) {
  return (x * 37) % 101
}
println(sorted(range(50), key)[0:5])
"#,
    );
}

#[test]
fn memoized_functions_hits_and_misses() {
    same(
        r#"fn parts(n, k) {
  if n == 0 {
    return 1
  }
  if n < 0 or k == 0 {
    return 0
  }
  return parts(n - k, k) + parts(n, k - 1)
}
@memo
fn heavy(n) {
  s = 0
  for i in range(n) {
    s = s + i % 5
  }
  return s
}
t = 0
for i in range(200) {
  t = t + parts(30 + i % 7, 9) % 1000 + heavy(100 + i % 4)
}
println(t)
"#,
    );
}

#[test]
fn parallel_map_and_tasks() {
    same(
        r#"fn work(i) {
  x = i + 1
  acc = 0
  for t in range(500) {
    x = (x * 75 + 74) % 65537
    acc = acc + x % 11
  }
  return acc
}
println(sum(parallel_map(work, range(64))))
println(sum(map(range(64), work)))
f = spawn work(7)
println(await f)
"#,
    );
}

#[test]
fn errors_are_the_same() {
    let out = same(
        r#"fn f(n) {
  s = 0
  for i in range(n) {
    s = s + 10 / (i - 40)
  }
  return s
}
println(f(30) > 0 or f(30) <= 0)
println(parallel_map(fn(i) { return [1, 2][i] }, range(4)))
"#,
    );
    assert!(out.contains("true"), "{out}");
}
