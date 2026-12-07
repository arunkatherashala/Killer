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
    let out = run_path(&path, env);
    let _ = std::fs::remove_file(&path);
    out
}

fn run_path(path: &std::path::Path, env: &[(&str, &str)]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(path).arg("--run");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    clean(&out)
}

/// Output with memoization on, after checking it equals the output with `KILLER_MEMO=0`.
fn both(src: &str) -> String {
    let path = write_src(src); // one file, so error messages name the same path
    let on = run_path(&path, &[]);
    let off = run_path(&path, &[("KILLER_MEMO", "0")]);
    let _ = std::fs::remove_file(&path);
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
    assert_eq!(both(src), "64\n72\n64\n64");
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
    assert_eq!(both(src), "28672\nABAAABAABAAB\nABAAABAABAAB\nA");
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
  return atan2(x, -1)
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
"#;
    let out = both(src);
    assert!(out.starts_with("10\n2\nthree\n34\n"), "{out}");
    assert!(out.ends_with("34\n2"), "{out}");
    // only the successful call was cached
    let stats = run_env(&format!("{src}\nprintln(memo_stats(\"boom\")[\"entries\"])\n"), &[]);
    assert!(stats.ends_with("\n1"), "{stats}");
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

#[test]
fn memo_inside_parallel_map_workers_and_tasks() {
    let src = format!(
        "{FIB}\n{}",
        r#"
fn job(n) {
  return fib(n) + fib(n - 1)
}
println(parallel_map(job, [30, 40, 50, 60, 70, 20, 10, 5]))
println(parallel_map(fib, [10, 20, 30, 40]))
h = async_spawn(fib, 75)
h2 = async_spawn(job, 33)
println(async_await(h))
println(async_await(h2))
println(fib(75))
"#
    );
    let out = run_env(&src, &[]);
    assert_eq!(
        out,
        "[1346269, 165580141, 20365011074, 2504730781961, 308061521170129, 10946, 89, 8]\n\
         [55, 6765, 832040, 102334155]\n2111485077978050\n5702887\n2111485077978050"
    );
}

#[test]
fn same_results_without_inline_caches() {
    let src = format!(
        "{FIB}\n{}",
        r#"
fn grid(r, c) {
  if r == 0 {
    return 1
  }
  if c == 0 {
    return 1
  }
  return grid(r - 1, c) + grid(r, c - 1)
}
println(fib(50))
println(grid(14, 14))
"#
    );
    let a = run_env(&src, &[("KILLER_NO_IC", "1")]);
    let b = run_env(&src, &[]);
    assert_eq!(a, "12586269025\n40116600");
    assert_eq!(a, b);
}

#[test]
fn explain_purity_names_the_reason() {
    let src = r#"
g = 1
fn reads(x) {
  return x + g
}
fn prints(x) {
  println(x)
  return x
}
fn calls(x) {
  return prints(x) + 1
}
@memo
fn sq(x) {
  return x * x
}
@nomemo
fn sq2(x) {
  return x * x
}
fn helper(x) {
  return x + 1
}
"#;
    let rep = explain(src);
    assert!(verdict(&rep, "reads").contains("impure: reads variable `g`"), "{rep}");
    assert!(verdict(&rep, "prints").contains("impure"), "{rep}");
    assert!(
        verdict(&rep, "calls").contains("impure: calls impure function `prints`"),
        "{rep}"
    );
    assert!(verdict(&rep, "sq").contains("@memo: pure, memoized"), "{rep}");
    assert!(
        verdict(&rep, "sq2").contains("@nomemo: pure, not memoized: @nomemo"),
        "{rep}"
    );
    assert!(verdict(&rep, "helper").contains("pure, not memoized"), "{rep}");
}

#[test]
fn memo_and_nomemo_are_annotations_not_decorators() {
    // a user function called `memo` is never applied as a decorator by `@memo`
    let src = r#"
fn memo(f) {
  println("decorator ran")
  return f
}
@memo
fn sq(x) {
  return x * x
}
println(sq(7))
println(memo(sq)(3))
"#;
    assert_eq!(both(src), "49\ndecorator ran\n9");
}

/// A small deterministic generator (no crates): xorshift.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[(self.next() % xs.len() as u64) as usize]
    }
}

/// A random tree-recursive program: pure and impure bodies, strings, floats, throws.
fn random_program(seed: u64) -> String {
    let mut r = Rng(seed * 2654435761 + 1);
    let base = r.pick(&[
        "n",
        "n * 2 + 1",
        "str(n)",
        "n / 4",
        "-n",
        "n % 3 == 0",
        "k",
        "\"s\" + str(n)",
    ]);
    let side = r.pick(&[
        "",
        "  hits = hits + 1\n",
        "  println(\"visit\")\n",
        "  global hits\n  hits = hits + 1\n",
    ]);
    let comb = r.pick(&["a + b", "a * 2 + b", "str(a) + str(b)", "max(a, b)", "a == b"]);
    let thr = r.pick(&["", "  if n == 4 {\n    throw \"four\"\n  }\n"]);
    let mut s = String::from("hits = 0\n");
    s.push_str(&format!(
        "fn t(n, k) {{\n{side}{thr}  if n < 2 {{\n    return {base}\n  }}\n  a = t(n - 1, k)\n  b = t(n - 2, k + 1)\n  return {comb}\n}}\n"
    ));
    for _ in 0..4 {
        let n = r.next() % 12;
        let k = r.next() % 3;
        s.push_str(&format!(
            "try {{\n  println(t({n}, {k}))\n}} catch e {{\n  println(\"caught \" + str(e))\n}}\n"
        ));
    }
    s.push_str("println(hits)\n");
    s
}

#[test]
fn random_programs_print_the_same_with_and_without_memo() {
    for seed in 1..=40u64 {
        let src = random_program(seed);
        both(&src);
    }
}

#[test]
fn a_builtin_not_on_the_allowlist_makes_the_function_impure() {
    // env_get is deterministic within one run, but it is not on PURE_BUILTINS: never cached
    let src = r#"
fn f(n) {
  if n < 1 {
    return env_get("KILLER_MC_PROBE")
  }
  return f(n - 1) + f(n - 1)
}
println(f(3))
println(f(3))
s = memo_stats("f")
println(s["memoized"])
println(s["hits"])
println(memo_stats()["functions"])
"#;
    let out = run_env(src, &[("KILLER_MC_PROBE", "x")]);
    assert_eq!(out, "xxxxxxxx\nxxxxxxxx\nfalse\n0\n0");
    assert!(verdict(&explain(src), "f").contains("impure: calls builtin `env_get`"));
}

#[test]
fn pure_functions_that_are_not_tree_recursive_are_not_auto_memoized() {
    let src = r#"
fn down(n) {
  if n < 1 {
    return 0
  }
  return 1 + down(n - 1)
}
fn sq(x) {
  return x * x
}
t = 0
for i in range(50) {
  t = t + down(20) + sq(7)
}
println(t)
println(memo_stats("down")["memoized"])
println(memo_stats("sq")["memoized"])
println(memo_stats()["functions"])
println(memo_stats()["entries"])
"#;
    assert_eq!(both(src), "3450\nfalse\nfalse\n0\n0");
    let rep = explain(src);
    assert!(
        verdict(&rep, "down").contains("pure, not memoized: not tree-recursive"),
        "{rep}"
    );
    assert!(
        verdict(&rep, "sq").contains("pure, not memoized: not tree-recursive"),
        "{rep}"
    );
}

// --- Lead review checks (2026-12-07), kept as regression tests -------------------------------------------------
// Each is a tree recursion (the auto-memo shape) that must NOT be cached, or must stay correct when it is.

#[test]
fn tree_recursion_reading_a_reassigned_global_scalar_sees_the_new_value() {
    let src = r#"
k = 1
fn f(n) {
  if n < 2 {
    return n * k
  }
  return f(n - 1) + f(n - 2)
}
println(f(15))
k = 2
println(f(15))
"#;
    assert_eq!(both(src), "610\n1220");
    assert!(verdict(&explain(src), "f").contains("impure"));
}

#[test]
fn tree_recursion_reading_a_mutated_global_list_sees_the_new_length() {
    let src = r#"
data = [1, 2, 3]
fn f(n) {
  if n < 1 {
    return len(data)
  }
  return f(n - 1) + f(n - 1)
}
println(f(5))
data.push(4)
println(f(5))
"#;
    assert_eq!(both(src), "96\n128");
    assert!(verdict(&explain(src), "f").contains("impure"));
}

#[test]
fn tree_recursion_calling_a_printing_function_prints_every_time() {
    let src = r#"
fn noisy(x) {
  println("side")
  return x
}
fn f(n) {
  if n < 1 {
    return noisy(1)
  }
  return f(n - 1) + f(n - 1)
}
println(f(2))
println(f(2))
"#;
    assert_eq!(both(src), "side\nside\nside\nside\n4\nside\nside\nside\nside\n4");
    assert!(verdict(&explain(src), "f").contains("impure"));
}

#[test]
fn mutating_a_list_returned_by_a_tree_recursion_does_not_change_later_results() {
    let src = r#"
fn f(n) {
  if n < 2 {
    return [n]
  }
  let a = f(n - 1)
  let b = f(n - 2)
  return [a[0] + b[0]]
}
let r = f(10)
println(r[0])
r[0] = 999
println(f(10)[0])
"#;
    assert_eq!(both(src), "55\n55");
}

#[test]
fn tree_recursion_with_string_arguments_keys_on_the_string() {
    let src = r#"
fn f(n, s) {
  if n < 1 {
    return len(s)
  }
  return f(n - 1, s + "a") + f(n - 1, s)
}
println(f(4, ""))
println(f(4, "xy"))
"#;
    assert_eq!(both(src), "32\n64");
}

#[test]
fn memo_function_with_a_loop_is_computed_natively_on_a_miss_and_still_cached() {
    // an `@memo` body the function JIT can compile: a miss runs it natively, the result is cached
    let src = r#"
@memo
fn steps(n) {
  x = n
  c = 0
  while x != 1 {
    if x % 2 == 0 {
      x = x / 2
    } else {
      x = 3 * x + 1
    }
    c = c + 1
  }
  return c
}
total = 0
for i in range(3000) {
  total = total + steps(i % 300 + 1)
}
println(total)
println(steps(27))
"#;
    assert_eq!(both(src), format!("{}\n111", collatz_total()));
    let stats = run_env(
        &format!("{src}\ns = memo_stats(\"steps\")\nprintln(s[\"entries\"])\nprintln(s[\"hits\"] > 2000)\n"),
        &[],
    );
    assert!(stats.ends_with("300\ntrue"), "{stats}");
}

/// Sum of the Collatz step counts of 1..=300, ten times (the loop above).
fn collatz_total() -> String {
    let steps = |mut x: u64| {
        let mut c = 0;
        while x != 1 {
            x = if x.is_multiple_of(2) { x / 2 } else { 3 * x + 1 };
            c += 1;
        }
        c
    };
    ((1..=300u64).map(steps).sum::<u64>() * 10).to_string()
}
