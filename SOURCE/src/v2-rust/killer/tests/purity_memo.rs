//! Purity / memoization correctness tests, written BEFORE automatic memoization (plan B1) exists.
//!
//! Every non-ignored test here asserts behaviour that is correct today and must stay correct after
//! the compiler starts caching results of functions it believes are pure. Each test calls a function
//! that is NOT pure (it reads or writes state, does I/O, reads the clock, draws random numbers,
//! throws, or mutates its arguments) more than once with the same arguments and checks that every
//! call really ran. Most tests also repeat the call in a hot loop so the JIT tier is exercised too.
//! A memoizer that wrongly treats any of these functions as pure makes one of these tests fail.
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_pm_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer_super"))
        .arg(&path)
        .arg("--run")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .trim()
    .to_string()
}

/// A fresh, empty directory under the system temp dir, unique per test call.
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "killer_pm_{}_{}_{}",
        tag,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Path as a Killer string literal body (forward slashes, so no escapes are needed on Windows).
fn kpath(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

// ---------------------------------------------------------------- pure functions (may be memoized)

#[test]
fn pure_recursion_gives_the_same_result_every_time() {
    let src = r#"
fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
println(fib(20))
println(fib(20))
s = 0
for i in range(300) {
  s = s + fib(10)
}
println(s)
println(fib(20))
"#;
    assert_eq!(run(src), "6765\n6765\n16500\n6765");
}

#[test]
fn pure_function_with_different_arguments_gives_different_results() {
    // a cache keyed on the wrong thing (e.g. only the function) would return a stale value
    let src = r#"
fn sq(x) {
  return x * x
}
t = 0
for i in range(500) {
  t = t + sq(i % 10)
}
println(sq(3))
println(sq(4))
println(sq(3.5))
println(t)
"#;
    assert_eq!(run(src), "9\n16\n12.25\n14250");
}

// ---------------------------------------------------------------- global state

#[test]
fn function_writing_a_global_runs_on_every_call() {
    let src = r#"
n = 0
fn bump() {
  global n
  n = n + 1
  return n
}
println(bump())
println(bump())
println(bump())
for i in range(200) {
  bump()
}
println(n)
"#;
    assert_eq!(run(src), "1\n2\n3\n203");
}

#[test]
fn function_reading_a_global_sees_its_new_value() {
    // same argument, but the global it reads changed between calls
    let src = r#"
g = 5
fn f(x) {
  return x + g
}
println(f(1))
g = 10
println(f(1))
t = 0
for i in range(300) {
  g = i
  t = t + f(1)
}
println(t)
"#;
    assert_eq!(run(src), "6\n11\n45150");
}

#[test]
fn calling_an_impure_function_transitively_is_impure() {
    let src = r#"
k = 0
fn noisy() {
  global k
  k = k + 1
  return k
}
fn middle(x) {
  return x + noisy()
}
fn outer(x) {
  return middle(x) * 10
}
println(outer(1))
println(outer(1))
t = 0
for i in range(100) {
  t = t + outer(1)
}
println(k)
println(t)
"#;
    // calls 3..102 return (1 + k) * 10 -> sum over k=3..102 of 10 + 10k
    assert_eq!(run(src), "20\n30\n102\n53500");
}

#[test]
fn transitive_print_runs_on_every_call() {
    let src = r#"
fn say(x) {
  println("say " + str(x))
  return x
}
fn wrap(x) {
  return say(x) + 1
}
s = 0
for i in range(25) {
  s = s + wrap(7)
}
println(s)
"#;
    let out = run(src);
    assert_eq!(out.lines().filter(|l| *l == "say 7").count(), 25, "{}", out);
    assert!(out.ends_with("200"), "{}", out);
}

// ---------------------------------------------------------------- closures and mutable arguments

#[test]
fn closure_over_a_mutated_list_differs_between_calls() {
    let src = r#"
fn make_counter() {
  box = [0]
  fn next() {
    box[0] = box[0] + 1
    return box[0]
  }
  return next
}
c = make_counter()
println(c())
println(c())
println(c())
for i in range(100) {
  c()
}
println(c())
d = make_counter()
println(d())
"#;
    assert_eq!(run(src), "1\n2\n3\n104\n1");
}

#[test]
fn closure_over_a_captured_counter_differs_between_calls() {
    let src = r#"
fn make() {
  count = 0
  fn inc() {
    count = count + 1
    return count
  }
  return inc
}
c = make()
println(c())
println(c())
for i in range(100) {
  c()
}
println(c())
"#;
    assert_eq!(run(src), "1\n2\n103");
}

#[test]
fn closure_reading_a_captured_list_sees_mutation_from_outside() {
    let src = r#"
items = [1, 2, 3]
fn make_sum(xs) {
  return fn() {
    t = 0
    for x in xs {
      t = t + x
    }
    return t
  }
}
s = make_sum(items)
println(s())
push(items, 10)
println(s())
items[0] = 100
println(s())
"#;
    assert_eq!(run(src), "6\n16\n115");
}

#[test]
fn function_mutating_its_list_argument_mutates_on_every_call() {
    let src = r#"
fn add_one(xs) {
  push(xs, 1)
  return len(xs)
}
a = []
println(add_one(a))
println(add_one(a))
println(add_one(a))
for i in range(50) {
  add_one(a)
}
println(len(a))
"#;
    assert_eq!(run(src), "1\n2\n3\n53");
}

#[test]
fn function_mutating_its_dict_argument_mutates_on_every_call() {
    let src = r#"
fn tick(d) {
  d["n"] = d["n"] + 1
  return d["n"]
}
d = {"n": 0}
println(tick(d))
println(tick(d))
for i in range(40) {
  tick(d)
}
println(d["n"])
"#;
    assert_eq!(run(src), "1\n2\n42");
}

#[test]
fn mutated_dict_argument_between_calls_changes_the_result() {
    // same object identity both times, but its contents changed
    let src = r#"
fn total(d) {
  return d["a"] + d["b"]
}
d = {"a": 1, "b": 2}
println(total(d))
d["a"] = 10
println(total(d))
t = 0
for i in range(200) {
  d["b"] = i
  t = t + total(d)
}
println(t)
"#;
    assert_eq!(run(src), "3\n12\n21900");
}

#[test]
fn equal_contents_in_different_objects_give_equal_results_and_mutation_is_seen() {
    let src = r#"
fn first_plus_len(xs) {
  return xs[0] + len(xs)
}
a = [5, 6]
b = [5, 6]
println(first_plus_len(a))
println(first_plus_len(b))
a[0] = 50
println(first_plus_len(a))
println(first_plus_len(b))
push(b, 7)
println(first_plus_len(b))
"#;
    assert_eq!(run(src), "7\n7\n52\n7\n8");
}

#[test]
fn method_mutating_this_runs_on_every_call() {
    let src = r#"
class Acc {
  fn init() {
    this.n = 0
  }
  fn add(x) {
    this.n = this.n + x
    return this.n
  }
}
a = new Acc()
println(a.add(2))
println(a.add(2))
for i in range(100) {
  a.add(2)
}
println(a.n)
"#;
    assert_eq!(run(src), "2\n4\n204");
}

#[test]
fn function_reading_an_object_field_sees_mutation() {
    let src = r#"
class Box {
  fn init(v) {
    this.v = v
  }
}
fn read(b) {
  return b.v * 2
}
b = new Box(3)
println(read(b))
b.v = 4
println(read(b))
"#;
    assert_eq!(run(src), "6\n8");
}

// ---------------------------------------------------------------- output, randomness, clock

#[test]
fn function_that_prints_prints_on_every_call() {
    let src = r#"
fn hello(x) {
  println("hello " + str(x))
  return x
}
hello(1)
hello(1)
hello(1)
for i in range(60) {
  hello(1)
}
println("done")
"#;
    let out = run(src);
    assert_eq!(out.lines().filter(|l| *l == "hello 1").count(), 63, "{}", out);
    assert!(out.ends_with("done"), "{}", out);
}

#[test]
fn random_is_not_frozen_across_calls() {
    // 200 draws from random() all being equal has probability ~0; a memoized random would give 1 value
    let src = r#"
fn draw() {
  return random()
}
seen = {}
for i in range(200) {
  seen[str(draw())] = 1
}
println(len(keys(seen)) > 100)
a = random()
same = 0
for i in range(50) {
  if random() == a {
    same = same + 1
  }
}
println(same < 50)
"#;
    assert_eq!(run(src), "true\ntrue");
}

#[test]
fn clock_builtins_are_not_frozen() {
    let src = r#"
fn now() {
  return time_ms()
}
t1 = now()
sleep_ms(30)
t2 = now()
println(t2 > t1)
println(t2 - t1 >= 20)
u1 = time_ms()
sleep_ms(30)
u2 = time_ms()
println(u2 > u1)
"#;
    assert_eq!(run(src), "true\ntrue\ntrue");
}

// ---------------------------------------------------------------- files

#[test]
fn file_read_sees_content_changed_between_calls() {
    let dir = temp_dir("read");
    let p = dir.join("data.txt");
    std::fs::write(&p, "one").unwrap();
    let src = format!(
        r#"
P = "{}"
fn rd(path) {{
  return readFile(path)
}}
println(rd(P))
println(rd(P))
writeFile(P, "two")
println(rd(P))
for i in range(30) {{
  writeFile(P, "v" + str(i))
  if rd(P) != "v" + str(i) {{
    println("stale " + str(i))
  }}
}}
println(rd(P))
"#,
        kpath(&p)
    );
    let out = run(&src);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out, "one\none\ntwo\nv29");
}

#[test]
fn file_append_happens_on_every_call() {
    let dir = temp_dir("append");
    let p = dir.join("log.txt");
    let src = format!(
        r#"
P = "{}"
fn log_line(x) {{
  appendFile(P, "line " + str(x) + "\n")
  return 0
}}
log_line(1)
log_line(1)
for i in range(20) {{
  log_line(1)
}}
println("ok")
"#,
        kpath(&p)
    );
    let out = run(&src);
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out, "ok");
    assert_eq!(text.lines().filter(|l| *l == "line 1").count(), 22, "{}", text);
}

// ---------------------------------------------------------------- exceptions

#[test]
fn function_that_throws_throws_on_every_call() {
    let src = r#"
fn boom(x) {
  throw "bad " + str(x)
}
caught = 0
last = ""
for i in range(40) {
  try {
    boom(1)
  } catch e {
    caught = caught + 1
    last = e
  }
}
println(caught)
println(last)
"#;
    assert_eq!(run(src), "40\nbad 1");
}

#[test]
fn function_that_throws_depending_on_state_is_reevaluated() {
    let src = r#"
limit = 3
fn check(x) {
  if x > limit {
    throw "too big"
  }
  return x
}
r = ""
try {
  r = check(5)
} catch e {
  r = e
}
println(r)
limit = 10
println(check(5))
limit = 1
try {
  r = check(5)
} catch e {
  r = e
}
println(r)
"#;
    // same argument each time; whether it throws depends on the global it reads
    assert_eq!(run(src), "too big\n5\ntoo big");
}

// ---------------------------------------------------------------- enabled by B1

#[test]
#[ignore = "enabled by B1: automatic memoization does not exist yet"]
fn memo_cache_is_bounded() {
    // enabled by B1: a pure function called with very many distinct arguments must not grow the
    // memo cache without limit. Expected: calling `fn sq(x) { return x * x }` with 2,000,000
    // distinct x values finishes, prints the right sum, and the process memory stays bounded
    // (the cache evicts; e.g. a jit_stats()/memo_stats() counter reports size <= the configured cap).
}

#[test]
#[ignore = "enabled by B1: @nomemo does not exist yet"]
fn nomemo_opt_out() {
    // enabled by B1: `@nomemo fn f(x) { ... }` must never be memoized even if it is pure. Expected:
    // a pure-but-slow function marked @nomemo, called twice with the same argument, executes its
    // body both times (observable through a memo/call counter in the stats builtin), while the same
    // function without @nomemo is served from the cache on the second call. Results are identical.
}
