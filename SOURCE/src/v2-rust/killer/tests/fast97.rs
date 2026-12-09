//! Differential tests for #97 (nested_data and closures, see bench/RESULTS.md "#97"). Every program runs
//! with everything on, with each off switch, with all of them at once and with `KILLER_NO_IC=1`, and must
//! print exactly the same, errors included; programs with a known answer also pin it.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const SWITCHES: [&str; 4] = [
    "KILLER_NO_DICT_BUILD",
    "KILLER_NO_GC_SHALLOW",
    "KILLER_NO_SLOT_CALLS",
    "KILLER_NO_IC",
];

fn run(src: &str, on: &[&str]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_f97_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for s in SWITCHES {
        cmd.env_remove(s);
    }
    for s in on {
        cmd.env(s, "1");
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

/// Same output with everything on, with each switch alone and with all switches; returns it.
fn same(src: &str) -> String {
    let fast = run(src, &[]);
    for s in SWITCHES {
        assert_eq!(fast, run(src, &[s]), "output differs with {s}=1 for:\n{src}");
    }
    assert_eq!(
        fast,
        run(src, &SWITCHES[..3]),
        "output differs with all switches for:\n{src}"
    );
    fast
}

#[test]
fn nested_records_like_the_benchmark() {
    let src = r#"rows = []
for i in range(3000) {
  push(rows, {"id": i, "name": "user" + str(i), "score": i % 97, "tags": [i % 3, i % 5]})
}
total = 0
cnt = 0
for r in rows {
  total = total + r["score"] + r["tags"][1]
  if r["name"] == "user500" {
    cnt = cnt + 1
  }
}
println(total, cnt)
groups = {}
for r in rows {
  k = "s" + str(r["score"])
  if k in groups {
    push(groups[k], r["id"])
  } else {
    groups[k] = [r["id"]]
  }
}
println(len(keys(groups)), len(groups["s5"]), groups["s96"][0], keys(groups)[3])
"#;
    assert_eq!(same(src), "149685 1\n97 31 96 s3");
}

#[test]
fn dict_literals_keys_order_repeats_and_sizes() {
    let src = r#"a = {"x": 1, "y": 2, "x": 3}
println(a, len(a), keys(a))
b = {}
println(b, len(b))
c = {1: "one", 2.5: "two and a half", "1": "str one"}
println(c, keys(c))
d = {"k1": 1, "k2": 2, "k3": 3, "k4": 4, "k5": 5, "k6": 6, "k7": 7, "k8": 8}
e = {"k1": 1, "k2": 2, "k3": 3, "k4": 4, "k5": 5, "k6": 6, "k7": 7, "k8": 8, "k9": 9}
println(d["k8"], e["k9"], len(d), len(e), d["k9"], e["k10"])
f = {"ab": 1, "ac": 2, "a": 3, "": 4, "abc": 5, "äb": 6, "aé": 7}
println(f["ab"], f["ac"], f["a"], f[""], f["abc"], f["äb"], f["aé"], f["ad"], f["b"])
g = {true: 1, null: 2}
println(g)
h = {"n": [1, 2], "m": {"z": [3]}}
println(h["m"]["z"][0], h["n"][-1], h["n"][5], h["nope"])
println(json_stringify({"b": 1, "a": [1, {"c": 2}]}))
"#;
    let out = same(src);
    assert!(out.contains("8 9 8 9 null null"), "{out}");
    assert!(out.contains("1 2 3 4 5 6 7 null null"), "{out}");
    assert!(out.contains("3 2 null null"), "{out}");
}

#[test]
fn contains_on_every_kind_and_missing_keys() {
    let src = r#"d = {"a": 1, "bb": null, "": 0}
println("a" in d, "bb" in d, "" in d, "c" in d, "A" in d, contains(d, "a"), contains(d, "zz"))
n = {1: "x"}
println(1 in n, "1" in n, 2 in n)
l = [1, "a", [2]]
println(1 in l, "a" in l, "b" in l)
println("ell" in "hello", "z" in "hello")
s = set([1, 2])
println(1 in s, 3 in s)
big = {}
for i in range(50) {
  big["k" + str(i)] = i
}
println("k49" in big, "k50" in big, big["k7"], big["k70"])
try {
  println(1 in 5)
} catch e {
  println("caught", e)
}
"#;
    let out = same(src);
    assert!(out.starts_with("true true true false false true false"), "{out}");
}

#[test]
fn mutation_through_aliases_and_nested_reads() {
    let src = r#"d = {"x": [1, 2, 3], "y": 1}
e = d
e["y"] = 5
push(e["x"], 4)
l = d["x"]
l[0] = 9
println(d, e["x"][0], d["x"][3], len(l))
rows = [d, d, {"x": [7]}]
rows[2]["x"][0] = 8
for r in rows {
  r["y"] = r["y"] ?? 0
}
println(rows)
m = {}
m["a"] = m
println(m["a"]["a"] == m, "a" in m["a"])
lst = [[1], [2]]
lst[1][0] = lst[0]
println(lst[1][0][0], lst[-1][-1][-1])
"#;
    same(src);
}

#[test]
fn index_reads_and_their_errors() {
    let src = r#"a = [10, 20, 30]
println(a[0], a[2], a[-1], a[-3], a[3], a[-4], a[1.7], a[-1.5])
d = {"k": 1, "2": "two"}
println(d["k"], d[2], d["nope"])
s = "hello"
println(s[1], s[-1])
try {
  println(a["k"])
} catch e {
  println("caught", e)
}
try {
  x = 5
  println(x[0])
} catch e {
  println("caught", e)
}
println(a[0] + a[1], d["k"] + 1)
"#;
    same(src);
}

#[test]
fn errors_inside_comprehensions_and_lookups() {
    let src = r#"rows = [{"v": 1}, {"v": 2}, {"w": 3}]
println([r["v"] for r in rows])
println([r["v"] * 2 for r in rows if "v" in r])
try {
  println([r["v"] + 1 for r in rows])
} catch e {
  println("caught", e)
}
fn pick(r) {
  if "v" in r {
    return r["v"]
  }
  throw "no v in " + str(len(r))
}
out = []
for r in rows {
  try {
    push(out, pick(r))
  } catch e {
    push(out, e)
  }
}
println(out)
println(rows[2]["v"]["deeper"])
"#;
    same(src);
}

#[test]
fn closures_like_the_benchmark() {
    let src = r#"fn make_adder(k) {
  fn add(x) {
    return x + k
  }
  return add
}
add5 = make_adder(5)
s = 0
for i in range(20000) {
  s = add5(s)
}
println(s)
fn compose(f, g) {
  return fn(x) { return f(g(x)) }
}
h = compose(add5, make_adder(3))
t = 0
for i in range(30000) {
  t = t + h(i) % 7
}
println(t)
w = compose(fn(x) { return "<" + x + ">" }, fn(x) { return str(x) })
println(w(5), w("a"), h(1.5))
"#;
    assert_eq!(same(src), "100000\n90000\n<5> <a> 9.5");
}

#[test]
fn closures_capturing_loop_variables_and_nesting() {
    let src = r#"fs = []
for i in range(5) {
  push(fs, fn(x) { return x * 10 + i })
}
println([f(1) for f in fs])
fn outer(a) {
  fn mid(b) {
    fn inner(c) {
      return a * 100 + b * 10 + c
    }
    return inner
  }
  return mid
}
println(outer(1)(2)(3), outer(4)(5)(6))
fn twice(f) {
  return fn(x) { return f(f(x)) }
}
inc = fn(x) { return x + 1 }
println(twice(inc)(5), twice(twice(inc))(0), twice(twice(twice(inc)))(0))
fn counter() {
  n = 0
  fn step() {
    n = n + 1
    return n
  }
  return step
}
c = counter()
c()
c()
println(c(), counter()())
words = ["a", "bb", "ccc"]
lens = map(words, fn(w) { return len(w) })
println(lens, filter([1, 2, 3, 4], fn(x) { return x % 2 == 0 }), sorted(words, fn(w) { return -len(w) }))
"#;
    same(src);
}

#[test]
fn closure_recursion_arity_and_errors() {
    let src = r#"fn fact_maker() {
  fn fact(n) {
    if n <= 1 {
      return 1
    }
    return n * fact(n - 1)
  }
  return fact
}
f = fact_maker()
println(f(10), f(1))
k = 7
g = fn(a, b) { return a + b + k }
println(g(1, 2))
try {
  println(g(1))
} catch e {
  println("caught", e)
}
try {
  println(g(1, 2, 3))
} catch e {
  println("caught", e)
}
v = fn() { return args }
println(v(1, 2))
bad = fn(x) { return x["k"] + 1 }
try {
  println(bad({"k": "s"}))
} catch e {
  println("caught", e)
}
thrower = fn(x) {
  if x > 2 {
    throw "big " + str(x)
  }
  return x
}
r = []
for i in range(5) {
  try {
    push(r, thrower(i))
  } catch e {
    push(r, e)
  }
}
println(r)
deep = fn(n) { return n }
fn rec(n, f) {
  if n == 0 {
    return f(0)
  }
  return rec(n - 1, f) + 1
}
println(rec(200, deep))
lam = fn(n) { return n }
x = 0
for i in range(100) {
  x = x + lam(i)
}
println(x)
"#;
    same(src);
}

#[test]
fn closure_stack_overflow_reports_the_same() {
    let src = r#"fn mk() {
  fn loop_forever(n) {
    return go(n + 1)
  }
  return loop_forever
}
go = mk()
println(go(0))
"#;
    let out = same(src);
    assert!(out.contains("ERROR"), "{out}");
}

#[test]
fn cyclic_garbage_is_still_collected() {
    // shallow record dicts (skipped by the collector) mixed with cycles that must still be freed
    let src = r#"keep = []
for i in range(200000) {
  a = [i]
  push(a, a)
  d = {"n": i, "tags": [i % 3]}
  e = {"self": null, "rec": d}
  e["self"] = e
  if i % 1000 == 0 {
    push(keep, d)
  }
}
s = gc_stats()
println(s["tracked_arrays"] < 150000, len(keep), keep[5]["tags"][0])
c = {"inner": {"leaf": [1]}}
c["inner"]["back"] = c
println(c["inner"]["back"]["inner"]["leaf"][0])
"#;
    assert_eq!(same(src), "true 200 2\n1");
}

#[test]
fn calls_of_functions_held_in_slots() {
    // number arguments (the function JIT), lists, strings, wrong arity, a JIT that declines,
    // functions replaced inside the loop, a constant argument and the function as its own argument
    let src = r#"fn make_adder(k) {
  fn add(x) {
    return x + k
  }
  return add
}
fn two(a, b) {
  return a * 10 + b
}
sq = fn(x) { return x * x }
tag = fn(x) { return "t" + str(x) }
fs = [make_adder(1), make_adder(2), sq]
t = 0
for i in range(3000) {
  f = fs[i % 3]
  t = t + f(i) + sq(3) + two(i, 7) % 5
  g = two
  t = t + g(1, i)
}
println(t, tag(4), tag("x"))
s = 0
for i in range(2000) {
  s = sq(s % 1000 + 0.5)
}
println(s)
lst = fn(a) { return len(a) }
println(lst([1, 2, 3]), sq(2.5), sq(-3))
try {
  println(sq("a"))
} catch e {
  println("caught", e)
}
println(two(1), two(1, 2, 3))
self_call = fn(x) { return x }
println(self_call(self_call))
h = 5
try {
  println(h(1))
} catch e {
  println("caught", e)
}
fn fact(n) {
  if n <= 1 {
    return 1
  }
  return n * fact(n - 1)
}
ff = fact
println(ff(10), ff(1))
"#;
    same(src);
}

#[test]
fn throw_from_functions_and_slot_calls() {
    let src = r#"fn risky(i) {
  if i % 10 == 0 {
    throw "bad" + str(i)
  }
  return i
}
ok = 0
bad = 0
for i in range(3000) {
  try {
    ok = ok + risky(i)
  } catch e {
    bad = bad + 1
  }
}
println(ok, bad)
fn deep(n) {
  if n == 0 {
    throw "bottom"
  }
  return deep(n - 1) + 1
}
try {
  println(deep(50))
} catch e {
  println("caught", e)
}
fn rethrow(i) {
  try {
    return risky(i)
  } catch e {
    throw "again " + e
  }
}
try {
  rethrow(20)
} catch e {
  println(e)
}
log = []
for i in range(3) {
  try {
    push(log, risky(i * 5))
  } catch e {
    push(log, e)
  } finally {
    push(log, "f")
  }
}
println(log)
fn thrower_obj(x) {
  throw {"code": x}
}
try {
  thrower_obj(7)
} catch e {
  println(e)
}
class K {
  fn check(v) {
    if v > 1 {
      throw "too big"
    }
    return v
  }
}
k = new K()
try {
  println(k.check(1), k.check(2))
} catch e {
  println("caught", e)
}
try {
  println([risky(i) for i in range(5)])
} catch e {
  println("comp", e)
}
println(risky(10))
"#;
    let out = same(src);
    assert!(out.starts_with("4050000 300"), "{out}");
    assert!(out.contains("bad10"), "{out}");
}
