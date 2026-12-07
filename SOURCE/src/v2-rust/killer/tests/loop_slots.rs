//! Differential tests for the speed plan A3 paths: top-level `for` variables in frame slots
//! (`ForNextSlot`, switch `KILLER_NO_LOOP_SLOTS=1`), the `slot op constant` shortcut (switch
//! `KILLER_NO_A3=1`) and the cheaper number / text paths. Every program runs with the paths on, with each switch, and with
//! `KILLER_NO_IC=1`, and must print exactly the same, errors included; programs with a known
//! answer also pin it. The cases follow the rules in docs/ARCHITECTURE.md ("Inline caches and fast
//! paths": loop variables in slots).

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_lsl_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in ["KILLER_NO_LOOP_SLOTS", "KILLER_NO_A3", "KILLER_NO_IC", "KILLER_MEMO"] {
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

/// Run every way, require identical output, return it.
fn same(src: &str) -> String {
    let fast = run_with(src, &[]);
    for env in [
        &[("KILLER_NO_LOOP_SLOTS", "1")][..],
        &[("KILLER_NO_A3", "1")][..],
        &[("KILLER_NO_IC", "1")][..],
        &[("KILLER_NO_LOOP_SLOTS", "1"), ("KILLER_NO_A3", "1")][..],
    ] {
        let other = run_with(src, env);
        assert_eq!(fast, other, "output differs with {:?} for:\n{}", env, src);
    }
    fast
}

#[test]
fn loop_variable_over_every_kind_of_iterable() {
    let src = r#"t = 0
for i in range(5) {
  t = t + i
}
println(t)
println(i)
for x in [10, 20, 30] {
  t = t + x
}
println(t)
println(x)
d = {"a": 1, "b": 2}
ks = []
for k in d {
  push(ks, k)
}
println(sorted(ks))
for ch in "hey" {
  println(ch)
}
println(ch)
for i in range(2, 4) {
  println(i)
}
for i in range(0, 10, 4) {
  println(i)
}
for e in [] {
  println("never")
}
println(i)
"#;
    assert_eq!(same(src), "10\n4\n70\n30\n[a, b]\nh\ne\ny\ny\n2\n3\n0\n4\n8\n8");
}

#[test]
fn functions_that_read_the_loop_variable_by_name_still_see_it() {
    // `peek` mentions `i`, so `i` stays a named variable that the call can read
    let src = r#"fn peek() {
  return i * 10
}
s = 0
for i in range(4) {
  s = s + peek()
}
println(s)
println(peek())
class C {
  fn get() {
    return j
  }
}
c = new C()
for j in [7, 8] {
  println(c.get())
}
"#;
    assert_eq!(same(src), "60\n30\n7\n8");
}

#[test]
fn closures_created_in_the_loop_capture_each_value() {
    let src = r#"fs = []
for i in range(3) {
  push(fs, fn() { return i * 2 })
}
for f in fs {
  println(f())
}
adders = []
for k in [1, 2] {
  fn add(x) {
    return x + k
  }
  push(adders, add)
}
println(adders[0](10))
println(adders[1](10))
"#;
    same(src);
}

#[test]
fn loop_variable_inside_blocks_keeps_its_scope() {
    // a new name bound inside a scoped block is gone after the block, as before
    let src = r#"if true {
  for i in range(3) {
  }
  println(i)
}
try {
  println(i)
} catch e {
  println("caught")
}
n = 0
while n < 2 {
  for q in [n, n + 1] {
  }
  println(q)
  n = n + 1
}
for a in range(2) {
  for b in range(3) {
  }
  println(a + b)
}
"#;
    same(src);
}

#[test]
fn earlier_reads_of_the_name_keep_it_named() {
    // the read before the loop in the second round must find the named binding of the first
    let src = r#"n = 0
while n < 2 {
  if n == 1 {
    println(i)
  }
  for i in range(3) {
  }
  n = n + 1
}
"#;
    assert!(same(src).contains("Undefined variable `i`"));
    let src = r#"i = 100
for i in range(2) {
}
println(i)
w = 5
for w in [1, 2, 3] {
}
println(w)
"#;
    same(src);
}

#[test]
fn break_continue_nested_and_reused_names() {
    let src = r#"out = []
for i in range(10) {
  if i % 2 == 0 {
    continue
  }
  if i > 7 {
    break
  }
  for j in range(i) {
    if j == 2 {
      break
    }
    push(out, i * 10 + j)
  }
}
println(out)
println(i)
for i in [5] {
  for i in [6, 7] {
  }
  println(i)
}
println(i)
"#;
    same(src);
}

#[test]
fn exceptions_unwinding_through_a_slot_loop() {
    let src = r#"fn risky(v) {
  if v % 3 == 0 {
    throw "bad" + str(v)
  }
  return v
}
ok = 0
bad = []
for i in range(10) {
  try {
    ok = ok + risky(i)
  } catch e {
    push(bad, e)
  }
}
println(ok)
println(bad)
println(i)
try {
  for k in range(5) {
    if k == 3 {
      throw "stop at " + str(k)
    }
  }
} catch e {
  println(e)
}
"#;
    same(src);
}

#[test]
fn generators_objects_and_comprehensions_in_slot_loops() {
    let src = r#"fn gen(n) {
  for i in range(n) {
    yield i * i
  }
}
s = 0
for v in gen(5) {
  s = s + v
}
println(s)
println(v)
class Bag {
  fn init() {
    this.items = [3, 4]
  }
  fn __iter__() {
    return this.items
  }
}
for it in new Bag() {
  println(it)
}
rows = []
for i in range(3) {
  push(rows, [i + x for x in range(3)])
}
println(rows)
m = {}
for i in range(4) {
  m["k" + str(i)] = i * i
}
println(m["k3"])
"#;
    same(src);
}

#[test]
fn tasks_and_parallel_map_inside_slot_loops() {
    let src = r#"fn sq(x) {
  return x * x
}
tot = 0
for i in range(3) {
  r = parallel_map(sq, [i, i + 1, i + 2])
  tot = tot + sum(r)
}
println(tot)
fs = []
for i in range(3) {
  push(fs, async_spawn(fn() { return i + 100 }))
}
for f in fs {
  println(async_await(f))
}
"#;
    same(src);
}

#[test]
fn dynamic_name_access_turns_slots_off() {
    // eval and friends see variables by name: such programs keep named loop variables
    let src = r#"for i in range(3) {
}
println(eval("1 + 1"))
println(i)
"#;
    same(src);
}

#[test]
fn debugger_builds_never_use_loop_slots() {
    let src = "for i in range(3) {\n  println(i)\n}\n";
    let p = killer_native::compiler::compile_killer_debug(src).unwrap();
    assert!(!p
        .instructions
        .iter()
        .any(|i| matches!(i, killer_native::bytecode::Instruction::ForNextSlot { .. })));
    let p = killer_native::compiler::compile_killer_subset(src).unwrap();
    if std::env::var_os("KILLER_NO_LOOP_SLOTS").is_none() {
        assert!(p
            .instructions
            .iter()
            .any(|i| matches!(i, killer_native::bytecode::Instruction::ForNextSlot { .. })));
    }
}

#[test]
fn comprehension_variables_in_slots_keep_every_visible_behaviour() {
    let src = r#"a = [i * 2 for i in range(6)]
b = [x + 1 for x in a if x % 3 == 0]
c = [str(x) for x in b]
d = [[i, i * i] for i in range(4)]
println(a)
println(b)
println(c)
println(d)
x = 100
e = [x * 10 for x in [1, 2]]
println(x)
println(e)
pairs = [[k, v] for k, v in [[1, 2], [3, 4]]]
println(pairs)
nested = [[y + z for z in range(2)] for y in range(3)]
println(nested)
fs = [fn() { return q } for q in range(3)]
println(fs[2]())
words = [w for w in split("a b c", " ")]
println(words)
chars = [ch for ch in "hey"]
println(chars)
m = {"k1": 1, "k2": 2}
ks = sorted([k for k in m])
println(ks)
"#;
    same(src);
}

#[test]
fn a_comprehension_variable_read_later_by_name_stays_named() {
    // the comprehension used to leave `t` behind as a named variable: a later read must still see it
    let src = r#"r = [t * 3 for t in range(4)]
println(r)
fn show() {
  return t
}
println(show())
"#;
    same(src);
}

#[test]
fn small_methods_in_every_fallback_case() {
    // small methods in loops of slot variables: missing fields, text, non-number arithmetic, errors,
    // big numbers, too few / too many constructor arguments
    let src = r#"class Counter {
  fn init(step) {
    this.n = 0
    this.step = step
  }
  fn inc() {
    this.n = this.n + this.step
  }
  fn get() {
    return this.n
  }
  fn twice() {
    return this.n * 2 - 1
  }
  fn bump(k) {
    this.extra = this.extra + k
  }
}
c = new Counter(3)
for i in range(5) {
  c.inc()
}
println(c.get())
println(c.twice())
try {
  c.bump(1)
} catch e {
  println("bump failed: " + str(e))
}
c.extra = 10
c.bump(5)
println(c.extra)
t = new Counter("ab")
try {
  t.inc()
} catch e {
  println("inc failed")
}
t.n = "x"
t.inc()
println(t.get())
big = new Counter(4503599627370496)
big.inc()
big.inc()
big.inc()
println(big.get())
few = new Counter()
println(few.step)
many = new Counter(1, 2, 3)
many.inc()
println(many.get())
"#;
    same(src);
}

#[test]
fn methods_with_inheritance_setters_and_polymorphic_sites() {
    let src = r#"class A {
  fn init(v) {
    this.v = v
  }
  fn val() {
    return this.v
  }
}
class B extends A {
  fn val() {
    return this.v * 10
  }
}
class C extends A {
  fn init(v) {
    super.init(v + 1)
  }
}
class S {
  fn init() {
    this.raw = 1
  }
  set raw(x) {
    this.seen = x
  }
  fn put(x) {
    this.raw = x
  }
}
xs = [new A(1), new B(2), new C(3), new A(4)]
tot = 0
for x in xs {
  tot = tot + x.val()
}
println(tot)
s = new S()
s.put(7)
println(s.seen)
class D {
  fn init() {
    this.f = fn(q) { return q + 1 }
  }
  fn g() {
    return this.f
  }
}
d = new D()
println(d.g()(41))
"#;
    same(src);
}

#[test]
fn methods_called_from_closures_generators_tasks_and_handlers() {
    let src = r#"class P {
  fn init(x) {
    this.x = x
  }
  fn sq() {
    return this.x * this.x
  }
}
ps = [new P(1), new P(2), new P(3)]
fn total(list) {
  s = 0
  for p in list {
    s = s + p.sq()
  }
  return s
}
println(total(ps))
k = 0
f = fn() {
  k = k + ps[1].sq()
  return k
}
println(f())
println(f())
fn gen(list) {
  for p in list {
    yield p.sq()
  }
}
for v in gen(ps) {
  println(v)
}
fn work(n) {
  return new P(n).sq()
}
println(parallel_map(work, [4, 5, 6]))
fut = async_spawn(fn() { return new P(9).sq() })
println(async_await(fut))
try {
  q = new P(null)
  println(q.sq())
} catch e {
  println("caught: " + str(e))
}
"#;
    same(src);
}

#[test]
fn slot_constant_arithmetic_text_and_dict_literals() {
    // `slot op k` shortcuts, integer modulo, text concatenation, K-strings and dict literals
    let src = r#"vals = [0, 1, -1, 7, -7, 10, 2.5, -2.5, 4294967296, 9007199254740991, 1e300]
for v in vals {
  println([v % 3, v % -3, v * 2, v + 1, v - 1, v % 2.5])
}
x = 12345
for i in range(5) {
  x = (x * 1664525 + 1013904223) % 4294967296
  println(x)
}
s = "a"
for i in range(30) {
  s = s + str(i % 10)
}
println(s)
println(len(s))
name = "wörld"
for i in range(3) {
  println(K"héllo {name} #{i}")
  println(K"{i}-suffix-that-is-long-enough-to-spill-past-sixty-four-bytes-of-inline-text")
}
d = {"a": 1, "b": 2, "a": 3}
println(d)
println(len(keys(d)))
e = {1: "x", 2.5: "y"}
println(e)
y = "t"
println(y * 3)
println(3 * [1, 2])
try {
  println(5 % 0)
} catch err {
  println("mod zero")
}
z = null
try {
  println(z * 2)
} catch err {
  println("null times")
}
"#;
    same(src);
}

#[test]
fn slot_constant_shortcut_inside_jit_compiled_and_memoized_functions() {
    // numeric functions with `n - 1`, `x * 3 + 1`, `v % 7` are compiled natively and/or cached;
    // the shortcut must leave both the native code and the cache keys unchanged
    let src = r#"fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
fn step(x) {
  return x * 3 + 1
}
fn mix(v) {
  t = v % 7
  return t * t - 2
}
s = 0
for i in range(2000) {
  s = s + step(i) + mix(i)
}
println(s)
println(fib(24))
println(memo_stats("fib")["memoized"])
"#;
    let out = same(src);
    let off = run_with(src, &[("KILLER_MEMO", "0")]);
    assert_eq!(
        out.lines().take(2).collect::<Vec<_>>(),
        off.lines().take(2).collect::<Vec<_>>()
    );
}
