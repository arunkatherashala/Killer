//! The function JIT's "recently run units" table (#91, `FnJit::hot`, switch `KILLER_NO_JIT_HOT=1`):
//! a hot call site finds its compiled unit without the hash probes. Every program runs with the
//! table, without it, with `KILLER_NO_IC=1` and with `KILLER_MEMO=0`, and must print the same;
//! programs with a known answer pin it too. Covered: closures and plain functions alternating at one
//! site, more units than table slots, array arguments written by native code, a named local that
//! starts to shadow an outer variable after the unit is in the table, deep recursion that bails
//! out of native code, memoized functions, and errors.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_jhot_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in ["KILLER_NO_JIT_HOT", "KILLER_NO_IC", "KILLER_MEMO"] {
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

fn same(src: &str) -> String {
    let fast = run_with(src, &[]);
    for env in [
        &[("KILLER_NO_JIT_HOT", "1")][..],
        &[("KILLER_NO_IC", "1")][..],
        &[("KILLER_MEMO", "0")][..],
        &[("KILLER_NO_JIT_HOT", "1"), ("KILLER_NO_IC", "1")][..],
    ] {
        assert_eq!(fast, run_with(src, env), "output differs with {env:?} for:\n{src}");
    }
    fast
}

#[test]
fn closures_and_functions_alternating_at_one_site() {
    let src = r#"fn make_adder(k) {
  fn add(x) {
    return x + k
  }
  return add
}
fn double(x) {
  return x * 2
}
fn sq(x) {
  return x * x
}
fs = [make_adder(5), double, make_adder(-3), sq]
t = 0
for i in range(4000) {
  f = fs[i % 4]
  t = t + f(i)
}
println(t)
fn compose(f, g) {
  return fn(x) { return f(g(x)) }
}
h = compose(make_adder(1), double)
u = 0
for i in range(3000) {
  u = u + h(i) % 7
}
println(u)
"#;
    let out = same(src);
    let mut t: i64 = 0;
    for i in 0..4000i64 {
        t += match i % 4 {
            0 => i + 5,
            1 => i * 2,
            2 => i - 3,
            _ => i * i,
        };
    }
    let u: i64 = (0..3000i64).map(|i| (2 * i + 1) % 7).sum();
    assert_eq!(out, format!("{t}\n{u}"));
}

#[test]
fn more_units_than_table_slots_and_array_writes() {
    let src = r#"fn a(x) {
  return x + 1
}
fn b(x) {
  return x + 2
}
fn c(x) {
  return x + 3
}
fn fill(xs, v) {
  i = 0
  while i < len(xs) {
    xs[i] = v + i
    i = i + 1
  }
  return 0
}
t = 0
for i in range(3000) {
  t = t + a(i) + b(i) + c(i)
}
println(t)
ys = [0, 0, 0]
for k in range(200) {
  fill(ys, k)
}
println(ys)
"#;
    let out = same(src);
    let t: i64 = (0..3000i64).map(|i| 3 * i + 6).sum();
    assert_eq!(out, format!("{t}\n[199, 200, 201]"));
}

#[test]
fn a_named_local_that_starts_to_shadow_an_outer_variable() {
    // `acc` is a named local of `f` (the loop makes it a plain Store): once a global `acc` exists,
    // the interpreter must run the call, even though the unit was used natively before
    let src = r#"fn f(n) {
  acc = 0
  j = 0
  while j < n {
    acc = acc + j
    j = j + 1
  }
  return acc
}
t = 0
for i in range(300) {
  t = t + f(10)
}
println(t)
acc = 1000
for i in range(300) {
  t = t + f(10)
}
println(t, acc)
"#;
    same(src);
}

#[test]
fn deep_recursion_bails_out_and_memo_functions() {
    let src = r#"fn depth(n) {
  if n == 0 {
    return 0
  }
  return 1 + depth(n - 1)
}
t = 0
for i in range(50) {
  t = t + depth(3000)
}
println(t)
fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
s = 0
for i in range(25) {
  s = s + fib(i)
}
println(s)
"#;
    let out = same(src);
    assert_eq!(out, "150000\n121392");
}

#[test]
fn errors_from_called_functions() {
    let src = r#"fn inv(x) {
  return 10 / x
}
t = 0
for i in range(1, 200) {
  t = t + inv(i)
}
println(t > 0)
g = fn(x) { return x + 1 }
println(g(1))
println(g("a"))
"#;
    same(src);
}
