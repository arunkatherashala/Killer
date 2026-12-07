//! Automatic memoization (speed plan B1) must never change what a program prints. Every program here
//! runs twice, with the cache (default) and with `KILLER_MEMO=0`, and both outputs must be identical
//! (and, where stated, equal to the known answer). See docs/PURITY_RULES.md.
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn write_src(src: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "killer_mc_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    path
}

fn clean(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .trim()
    .to_string()
}

fn run_env(src: &str, env: &[(&str, &str)]) -> String {
    let path = write_src(src);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    clean(&out)
}

/// Output with memoization on, after checking it equals the output with `KILLER_MEMO=0`.
fn both(src: &str) -> String {
    let on = run_env(src, &[]);
    let off = run_env(src, &[("KILLER_MEMO", "0")]);
    assert_eq!(on, off, "memo on/off differ for:\n{src}");
    on
}

fn explain(src: &str) -> String {
    let path = write_src(src);
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("--explain-purity")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    clean(&out)
}

fn verdict<'a>(report: &'a str, name: &str) -> &'a str {
    report
        .lines()
        .find(|l| l.starts_with(&format!("{name}/")))
        .unwrap_or_else(|| panic!("no verdict for {name} in:\n{report}"))
}

const FIB: &str = r#"
fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
"#;

#[test]
fn tree_recursion_is_memoized_and_correct() {
    let src = format!("{FIB}\nprintln(fib(70))\nprintln(fib(10))\nprintln(memo_stats(\"fib\")[\"memoized\"])\n");
    let out = run_env(&src, &[]);
    assert_eq!(out, "190392490709135\n55\ntrue");
    assert!(verdict(&explain(FIB), "fib").contains("pure, memoized"));
}

#[test]
fn rebound_global_function_is_not_cached_stale() {
    // `g` is rebound after `f` was defined: the call inside `f` must see the new `g`
    // (or keep calling the old code) exactly as it does without the cache
    let src = r#"
fn g(x) {
  return x + 1
}
fn f(n) {
  if n < 1 {
    return g(0)
  }
  return f(n - 1) + f(n - 1)
}
println(f(4))
g = fn(x) { return x + 100 }
println(f(4))
println(g(0))
"#;
    let out = both(src);
    assert!(out.ends_with("100"), "{out}");
}

#[test]
fn function_value_in_a_global_is_impure() {
    let src = r#"
h = fn(x) { return x * 2 }
fn f(n) {
  if n < 1 {
    return h(1)
  }
  return f(n - 1) + f(n - 1)
}
println(f(3))
h = fn(x) { return x * 3 }
println(f(3))
"#;
    assert_eq!(both(src), "16\n24");
    assert!(verdict(&explain(src), "f").contains("impure"));
}

#[test]
fn random_in_a_tree_recursion_is_never_frozen() {
    let src = r#"
fn r(n) {
  if n < 1 {
    return random()
  }
  return r(n - 1) + r(n - 1)
}
seen = {}
for i in range(50) {
  seen[str(r(3))] = 1
}
println(len(keys(seen)) > 40)
a = r(1)
println(a != r(1))
"#;
    assert_eq!(run_env(src, &[]), "true\ntrue");
    assert!(verdict(&explain(src), "r").contains("impure: calls builtin `random`"));
}

#[test]
fn default_arguments_are_part_of_the_key() {
    let src = r#"
fn p(n, k = 2) {
  if n < 1 {
    return k
  }
  return p(n - 1, k) + p(n - 1)
}
println(p(5))
println(p(5, 10))
println(p(5, nil))
println(p(5, 2))
"#;
    assert_eq!(both(src), "64\n80\n64\n64");
}

#[test]
fn variadic_function_gives_the_same_results() {
    let src = r#"
fn total(...xs) {
  t = 0
  for x in xs {
    t = t + x
  }
  return t
}
fn walk(n) {
  if n < 1 {
    return total(1, 2, 3)
  }
  return walk(n - 1) + walk(n - 1)
}
println(walk(6))
println(total(4, 5))
println(total())
"#;
    assert_eq!(both(src), "384\n9\n0");
}

#[test]
fn mutually_recursive_pure_functions() {
    let src = r#"
@memo
fn even(n) {
  if n == 0 {
    return true
  }
  return odd(n - 1)
}
@memo
fn odd(n) {
  if n == 0 {
    return false
  }
  return even(n - 1)
}
fn a(n) {
  if n < 2 {
    return 1
  }
  return a(n - 1) + b(n - 2)
}
fn b(n) {
  if n < 2 {
    return 2
  }
  return a(n - 1) + b(n - 1)
}
println(even(300), odd(300), even(301))
println(a(18))
"#;
    let out = both(src);
    assert!(out.starts_with("true false false"), "{out}");
    let rep = explain(src);
    assert!(verdict(&rep, "even").contains("pure, memoized"), "{rep}");
    assert!(verdict(&rep, "odd").contains("pure, memoized"), "{rep}");
    assert!(verdict(&rep, "a").starts_with("a/1: pure"), "{rep}");
}

#[test]
fn string_arguments_are_keys() {
    let src = r#"
fn st(s, n) {
  if n == 0 {
    return upper(s)
  }
  return st(s + "a", n - 1) + st(s, n - 1)
}
println(len(st("x", 12)))
println(st("ab", 2))
println(st("AB", 2))
println(st("", 1))
"#;
    assert_eq!(both(src), "18432\nABAAABAABAAB\nABAAABAABAAB\nA");
}

#[test]
fn negative_zero_nan_and_numbers_vs_booleans_are_distinct_keys() {
    let src = r#"
@memo
fn kind(x) {
  return type(x) + ":" + str(x)
}
@memo
fn inv(x) {
  return 1 / x
}
nz = 0.0 * -1
println(inv(0.0) > 0)
println(inv(nz) > 0)
println(inv(0.0) > 0)
n = sqrt(-1)
println(kind(n))
println(kind(n))
println(kind(1))
println(kind(true))
println(kind(1.0))
println(kind(false))
println(kind(0))
println(kind(nil))
println(kind())
println(kind("1"))
"#;
    let out = both(src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(&lines[..3], &["true", "false", "true"], "{out}");
    assert_ne!(lines[6], lines[7], "1 and true must not share a key: {out}");
    assert_ne!(lines[8], lines[9], "{out}");
}

#[test]
fn huge_integers_and_bigints() {
    let src = r#"
fn twice(x, n) {
  if n == 0 {
    return x
  }
  return twice(x * 2, n - 1) + twice(x, n - 1) - twice(x, n - 1)
}
println(twice(9007199254740993n, 8))
println(twice(big(3), 9))
println(twice(9007199254740992, 3))
println(twice(9007199254740993n, 8) == twice(9007199254740992n + 1n, 8))
"#;
    let out = both(src);
    assert!(out.ends_with("true"), "{out}");
}

#[test]
fn nested_memoized_functions() {
    let src = format!(
        "{FIB}\n{}",
        r#"
fn paths(r, c) {
  if r == 0 {
    return fib(c)
  }
  if c == 0 {
    return fib(r)
  }
  return paths(r - 1, c) + paths(r, c - 1)
}
fn outer(n) {
  if n < 1 {
    return paths(5, 5)
  }
  return outer(n - 1) + outer(n - 1)
}
println(outer(4))
println(paths(7, 7))
"#
    );
    let out = both(&src);
    assert!(!out.is_empty() && !out.contains("rror"), "{out}");
}

#[test]
fn errors_inside_memoized_functions_are_never_cached() {
    let src = r#"
@memo
fn boom(x) {
  if x > 2 {
    throw "big " + str(x)
  }
  return x
}
fn f(n) {
  if n == 3 {
    throw "three"
  }
  if n < 2 {
    return 1
  }
  return f(n - 1) + f(n - 2)
}
fn g(n) {
  if n < 2 {
    return 1
  }
  return g(n - 1) + g(n - 2)
}
caught = 0
for i in range(10) {
  try {
    boom(5)
  } catch e {
    caught = caught + 1
  }
}
println(caught)
println(boom(2))
for i in range(5) {
  try {
    println(f(6))
  } catch e {
    println(e)
  }
  println(g(6) + g(7))
}
println(f(2))
println(memo_stats("boom")["entries"])
"#;
    let out = both(src);
    assert!(out.starts_with("10\n2\nthree\n34\n"), "{out}");
    assert!(out.ends_with("2\n1"), "{out}");
}

#[test]
fn caller_mutating_a_returned_list_does_not_corrupt_the_cache() {
    let src = r#"
fn mk(n) {
  if n < 1 {
    return [1]
  }
  return mk(n - 1) + mk(n - 1)
}
a = mk(2)
push(a, 99)
println(mk(2))
println(len(mk(3)))
"#;
    assert_eq!(both(src), "[1, 1, 1, 1]\n8");
}
