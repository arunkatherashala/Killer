//! Differential tests for the object / method / dict fast paths of speed plan A1 (method-name
//! early-outs, `KStr`-keyed object fields, `this` in a frame slot, the method inline cache, cheaper
//! calls). Every program runs once normally and once with `KILLER_NO_IC=1` (every A1 fast path off)
//! and must print exactly the same, errors included; programs with a known answer also pin it.
//! Every program also runs with `KILLER_NO_FIELD_FLAGS=1` (#91, the per-instruction field answers).
//! The cases are the invalidation rules listed in docs/ARCHITECTURE.md ("Inline caches").

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, no_ic: bool) -> String {
    run_env(src, no_ic, false)
}

/// `no_flags`: also `KILLER_NO_FIELD_FLAGS=1` (#91: the per-instruction "field is not a method" answers).
fn run_env(src: &str, no_ic: bool, no_flags: bool) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_ofp_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    if no_ic {
        cmd.env("KILLER_NO_IC", "1");
    } else {
        cmd.env_remove("KILLER_NO_IC");
    }
    if no_flags {
        cmd.env("KILLER_NO_FIELD_FLAGS", "1");
    } else {
        cmd.env_remove("KILLER_NO_FIELD_FLAGS");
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

/// Run both ways, require identical output, return it.
fn same(src: &str) -> String {
    let fast = run_with(src, false);
    let plain = run_with(src, true);
    assert_eq!(fast, plain, "fast and KILLER_NO_IC output differ for:\n{}", src);
    let no_flags = run_env(src, false, true);
    assert_eq!(
        fast, no_flags,
        "fast and KILLER_NO_FIELD_FLAGS output differ for:\n{}",
        src
    );
    fast
}

#[test]
fn eq_and_ne_on_objects_with_and_without_dunders() {
    let src = r#"class P {
  fn init(x) {
    this.x = x
  }
}
class Q {
  fn init(x) {
    this.x = x
  }
  fn __eq__(o) {
    return o != null && this.x == o.x
  }
}
class R extends Q {
  fn init(x) {
    this.x = x
  }
}
a = new P(1)
println(a == null)
println(a != null)
println(a == a)
println(new P(1) == new P(1))
println(new Q(2) == new Q(2))
println(new Q(2) == new Q(3))
println(new Q(2) == null)
println(new R(4) == new Q(4))
println(new R(4) != new Q(5))
"#;
    assert_eq!(same(src), "false\ntrue\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\ntrue");
}

#[test]
fn dunder_hooks_still_found_through_inheritance() {
    let src = r#"class Base {
  fn init() {
    this.items = [1, 2, 3]
  }
  fn __getitem__(i) {
    return this.items[i] * 10
  }
  fn __len__() {
    return len(this.items)
  }
  fn toString() {
    return "Base(" + str(len(this.items)) + ")"
  }
}
class Kid extends Base {
  fn init() {
    super.init()
    this.extra = 1
  }
}
k = new Kid()
println(k[1])
println(len(k))
println(str(k))
println(k)
"#;
    assert_eq!(same(src), "20\n3\nBase(3)\nBase(3)");
}

#[test]
fn fields_added_late_many_fields_and_overwrites() {
    // more than 8 fields switches the field table to its hashed form
    let src = r#"class Bag {
  fn init() {
    this.a = 1
  }
  fn grow(n) {
    for i in range(n) {
      this[str(i)] = i * i
    }
  }
}
b = new Bag()
println(b.a)
b.b = 2
b.grow(12)
println(b["11"])
println(b["3"])
b.a = 7
b["a"] = b.a + 1
println(b.a)
println(b.b)
println(b.missing)
"#;
    assert_eq!(same(src), "1\n121\n9\n8\n2\nnull");
}

#[test]
fn method_wins_over_field_and_field_functions_are_callable() {
    let src = r#"class C {
  fn init() {
    this.cb = fn(x) { return x + 100 }
  }
  fn m() {
    return "method"
  }
}
c = new C()
println(c.m())
c.m = 5
println(c.m())
println(c.cb(1))
c.cb = fn(x) { return x * 2 }
println(c.cb(21))
"#;
    let out = same(src);
    assert!(out.starts_with("method\nmethod\n101\n42"), "{out}");
}

#[test]
fn polymorphic_call_site_and_super() {
    let src = r#"class A {
  fn init(v) {
    this.v = v
  }
  fn name() {
    return "A" + str(this.v)
  }
}
class B extends A {
  fn name() {
    return "B" + super.name()
  }
}
class D extends B {
  fn init(v) {
    super.init(v * 10)
  }
}
xs = [new A(1), new B(2), new D(3), new A(4), new D(5)]
out = ""
for round in range(3) {
  for x in xs {
    out = out + x.name() + " "
  }
}
println(out)
"#;
    assert_eq!(same(src), "A1 BA2 BA30 A4 BA50 A1 BA2 BA30 A4 BA50 A1 BA2 BA30 A4 BA50");
}

#[test]
fn errors_unwind_through_methods_and_constructors() {
    let src = r#"class Boom {
  fn init(n) {
    if n > 2 {
      throw "too big " + str(n)
    }
    this.n = n
  }
  fn get() {
    if this.n == 2 {
      throw "two"
    }
    return this.n
  }
}
for i in range(5) {
  try {
    b = new Boom(i)
    println(b.get())
  } catch e {
    println("caught " + str(e))
  }
}
class Deep {
  fn f(n) {
    if n == 0 {
      throw "bottom"
    }
    return this.f(n - 1)
  }
}
try {
  new Deep().f(50)
} catch e {
  println(e)
}
println(new Boom(1).get())
"#;
    assert_eq!(
        same(src),
        "0\n1\ncaught two\ncaught too big 3\ncaught too big 4\nbottom\n1"
    );
}

#[test]
fn recursion_over_object_trees() {
    let src = r#"class Node {
  fn init(v, l, r) {
    this.v = v
    this.l = l
    this.r = r
  }
  fn sum() {
    s = this.v
    if this.l != null {
      s = s + this.l.sum()
    }
    if this.r != null {
      s = s + this.r.sum()
    }
    return s
  }
}
fn build(d, v) {
  if d == 0 {
    return null
  }
  return new Node(v, build(d - 1, v * 2), build(d - 1, v * 2 + 1))
}
fn total(n) {
  if n == null {
    return 0
  }
  return n.v + total(n.l) + total(n.r)
}
t = build(10, 1)
println(total(t))
println(t.sum())
"#;
    assert_eq!(same(src), "523776\n523776");
}

#[test]
fn objects_cross_threads_in_parallel_map_and_spawn() {
    let src = r#"class Acc {
  fn init(k) {
    this.k = k
    this.total = 0
  }
  fn add(x) {
    this.total = this.total + x * this.k
    return this.total
  }
}
fn work(i) {
  a = new Acc(i)
  for j in range(100) {
    a.add(j)
  }
  return a.total
}
println(parallel_map(work, [1, 2, 3, 4, 5, 6, 7, 8]))
t = async_spawn(work, 3)
println(async_await(t))
shared = new Acc(2)
println(len(parallel_map(fn(x) { return shared.add(x) }, [1, 2, 3])))
println(shared.total)
"#;
    assert_eq!(
        same(src),
        "[4950, 9900, 14850, 19800, 24750, 29700, 34650, 39600]\n14850\n3\n0"
    );
}

#[test]
fn this_in_a_slot_with_params_defaults_and_extra_arguments() {
    let src = r#"class V {
  fn init(x, y = 5) {
    this.x = x
    this.y = y
  }
  fn add(o) {
    return new V(this.x + o.x, this.y + o.y)
  }
  fn scale(k = 2, extra = 0) {
    this.x = this.x * k + extra
    return this
  }
  fn same(o) {
    return this == o
  }
  fn show() {
    return "(" + str(this.x) + ", " + str(this.y) + ")"
  }
}
a = new V(1, 2)
b = new V(10)
println(a.add(b).show())
println(a.scale().show())
println(a.scale(3, 1).show())
println(a.scale(1, 0, 99).show())
println(a.same(a))
println(a.same(b))
c = a.scale(1)
println(c == a)
"#;
    assert_eq!(same(src), "(11, 7)\n(2, 2)\n(7, 2)\n(7, 2)\ntrue\nfalse\ntrue");
}

#[test]
fn this_in_methods_with_closures_nested_functions_and_generators() {
    // these bodies keep the named `this` (closures capture by name; a closure that names `this`
    // itself fails, before and after); they must still work next to methods that use the slot
    let src = r#"class K {
  fn init(n) {
    this.n = n
  }
  fn adder() {
    me = this
    return fn(x) { return x + me.n }
  }
  fn helper_user(x) {
    fn twice(v) {
      return v * 2
    }
    return twice(x) + this.n
  }
  fn items() {
    for i in range(this.n) {
      yield i * this.n
    }
  }
  fn plain() {
    return this.n * 100
  }
  fn mentions_text() {
    return "this" + str(this.n)
  }
}
k = new K(3)
f = k.adder()
println(f(10))
println(k.helper_user(4))
out = []
for v in k.items() {
  push(out, v)
}
println(out)
println(k.plain())
println(k.mentions_text())
"#;
    assert_eq!(same(src), "13\n11\n[0, 3, 6]\n300\nthis3");
}

#[test]
fn methods_called_from_rust_and_through_super_and_properties() {
    let src = r#"class Money {
  fn init(c) {
    this.c = c
  }
  fn __add__(o) {
    return new Money(this.c + o.c)
  }
  fn __lt__(o) {
    return this.c < o.c
  }
  fn toString() {
    return "$" + str(this.c)
  }
  get doubled() {
    return this.c * 2
  }
  set cents(v) {
    this.c = v
  }
}
class Tip extends Money {
  fn init(c) {
    super.init(c + 1)
  }
  fn toString() {
    return "tip " + super.toString()
  }
}
m = new Money(5) + new Money(7)
println(m)
println(str(new Tip(4)))
println(new Money(1) < new Money(2))
println(m.doubled)
m.cents = 40
println(m.c)
println(sorted([new Money(3), new Money(1), new Money(2)], fn(a) { return a.c })[0].c)
"#;
    let out = same(src);
    assert!(out.starts_with("$12\ntip $5\ntrue\n24\n40"), "{out}");
}

#[test]
fn instance_method_called_without_a_receiver_fails_as_before() {
    let src = r#"class W {
  fn init() {
    this.v = 1
  }
  fn get() {
    return this.v
  }
  fn put() {
    this.v = 2
  }
  fn noself() {
    return 42
  }
}
println(W.noself())
try {
  println(W.get())
} catch e {
  println("caught: " + str(e))
}
try {
  W.put()
} catch e {
  println("caught: " + str(e))
}
println(new W().get())
"#;
    let out = same(src);
    assert!(out.starts_with("42\ncaught: "), "{out}");
}

/// Property-style check: a seeded generator writes programs that mix objects, inheritance, field
/// writes, method calls at many call sites, dicts and closures; the fast paths must not change a
/// single line of output.
#[test]
fn randomized_object_programs_match_without_fast_paths() {
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    for round in 0..6 {
        let mut p = String::new();
        p.push_str("class A {\n  fn init(v) {\n    this.v = v\n    this.w = 0\n  }\n");
        p.push_str("  fn bump(k) {\n    this.w = this.w + k\n    return this.w\n  }\n");
        p.push_str("  fn val() {\n    return this.v * 10 + this.w\n  }\n}\n");
        p.push_str("class B extends A {\n  fn val() {\n    return super.val() + 1000\n  }\n");
        p.push_str("  fn bump(k) {\n    this.extra = k\n    return super.bump(k * 2)\n  }\n}\n");
        p.push_str("objs = []\nd = {}\nacc = 0\n");
        for i in 0..12 {
            let cls = if next(2) == 0 { "A" } else { "B" };
            p.push_str(&format!("push(objs, new {}({}))\n", cls, next(50)));
            p.push_str(&format!("d[\"k{}\"] = {}\n", i, next(9)));
        }
        p.push_str("for r in range(4) {\n  for o in objs {\n");
        for _ in 0..4 {
            match next(5) {
                0 => p.push_str(&format!("    acc = acc + o.bump({})\n", next(7))),
                1 => p.push_str("    acc = acc + o.val()\n"),
                2 => p.push_str(&format!("    o.v = o.v + {}\n", next(3))),
                3 => p.push_str(&format!("    acc = acc + d[\"k{}\"]\n", next(12))),
                _ => p.push_str(&format!("    d[\"k{}\"] = o.w % 17\n", next(12))),
            }
        }
        p.push_str("  }\n}\nprintln(acc)\nt = 0\nfor o in objs {\n  t = t + o.val()\n}\nprintln(t)\n");
        p.push_str("println(keys(d))\n");
        let out = same(&p);
        assert!(!out.contains("rror"), "round {round}: {out}\n{p}");
    }
}

#[test]
fn closures_through_the_function_jit() {
    // hot closures with number captures are compiled natively (captures as trailing arguments); every
    // other shape must keep interpreter semantics
    let src = r#"fn make_adder(k) {
  fn add(x) {
    return x + k
  }
  return add
}
fn make_poly(a, b, c) {
  return fn(x) { return a * x * x + b * x + c }
}
fn make_sum(xs) {
  return fn(n) {
    t = 0
    for i in range(n) {
      t = t + xs[i]
    }
    return t
  }
}
fn make_label(p) {
  return fn(x) { return p + str(x) }
}
fn counter() {
  n = 0
  fn inc() {
    n = n + 1
    return n
  }
  return inc
}
fn direct(k) {
  fn add(x) {
    return x + k
  }
  s = 0
  for i in range(300) {
    s = add(s)
  }
  return s
}
add5 = make_adder(5)
s = 0
for i in range(5000) {
  s = add5(s)
}
println(s)
p = make_poly(2, -3, 1)
t = 0
for i in range(3000) {
  t = t + p(i % 50)
}
println(t)
sum3 = make_sum([1, 2, 3, 4, 5])
u = 0
for i in range(2000) {
  u = u + sum3(i % 6)
}
println(u)
lab = make_label("n=")
println(lab(3))
c = counter()
for i in range(2000) {
  c()
}
println(c())
println(direct(7))
println(add5(0.5))
println(add5("x"))
fz = make_adder(1)
println(fz(1, 2))
println(add5())
"#;
    let out = same(src);
    assert!(out.starts_with("25000\n"), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[3], "n=3");
    assert_eq!(lines[4], "2001");
    assert_eq!(lines[5], "2100");
    assert_eq!(lines[6], "5.5");
}

#[test]
fn in_place_index_writes_str_and_delete_keep_their_semantics() {
    let src = r#"class S {
  fn init() {
    this.log = []
    this.v = 0
  }
  set v2(x) {
    push(this.log, x)
    this.v = x * 2
  }
  fn __setitem__(k, x) {
    push(this.log, str(k) + "=" + str(x))
  }
}
fn local_writes() {
  d = {}
  a = [1, 2, 3]
  o = new S()
  for i in range(20) {
    d["k" + str(i % 7)] = i
    d[i % 3] = i
    a[i % 3] = i
    a[5] = 99
    a[-1] = i
    o.v = i
    o.v2 = i
    o[i % 2] = i
  }
  return [d, a, o.v, len(o.log)]
}
println(local_writes())
gd = {}
ga = [0, 0]
go = new S()
for i in range(10) {
  gd["g" + str(i % 4)] = i
  gd[2.5] = i
  ga[i % 2] = i
  go.v2 = i
  go["w"] = i
}
println(gd)
println(ga)
println(go.v)
println(len(go.log))
println([str(0), str(-0), str(-12), str(1e18), str(2.5), str(-7.25), str(1e300), str(123456789012)])
d = {"a": 1, "b": 2, "c": 3}
println(delete(d, "b"))
println(delete(d, "zz"))
println(d)
println(delete([10, 20, 30], 1))
e = {}
for i in range(20) {
  e["x" + str(i)] = i
}
for i in range(0, 20, 3) {
  delete(e, "x" + str(i))
}
println(len(e))
println(e["x19"])
println(e["x0"])
"#;
    let out = same(src);
    assert!(out.contains("[0, 0, -12, 1000000000000000000, 2.5, -7.25"), "{out}");
    assert!(
        out.contains("[18, 19, 19], 38, 40]\n{g0: 8, 2.5: 9, g1: 9, g2: 6, g3: 7}\n[8, 9]\n18\n10\n"),
        "{out}"
    );
}

#[test]
fn calls_without_a_call_scope_keep_scoping_and_unwinding_exact() {
    // `sq`, `pick`, `Pt.len2` and `boom` touch no named variable, so their calls push no call scope;
    // their callers' named variables, block scopes, try/catch, globals and generators must not notice
    let src = r#"g = 100
fn sq(x) {
  return x * x
}
fn pick(a, b) {
  if a > b {
    return a
  }
  return b
}
fn boom(n) {
  if n > 2 {
    return n / 0 + undefined_thing
  }
  return n
}
fn uses_global(x) {
  return x + g
}
fn gen(n) {
  for i in range(n) {
    yield sq(i)
  }
}
class Pt {
  fn init(x, y) {
    this.x = x
    this.y = y
  }
  fn len2() {
    return this.x * this.x + this.y * this.y
  }
}
fn outer() {
  total = 0
  for i in range(5) {
    let t = sq(i)
    total = total + t + pick(i, 2)
  }
  try {
    boom(1)
    boom(5)
  } catch e {
    total = total + 1000
  }
  p = new Pt(3, 4)
  total = total + p.len2() + uses_global(1)
  return total
}
println(outer())
out = []
for v in gen(4) {
  push(out, v + sq(2))
}
println(out)
x = 7
println(sq(x) + x)
fn deep(n) {
  if n == 0 {
    return 0
  }
  return 1 + deep(n - 1)
}
println(deep(5000))
println(boom(9))
"#;
    let out = same(src);
    assert!(out.starts_with("1169\n[4, 5, 8, 13]\n56\n5000\n"), "{out}");
    assert!(out.contains("Division by zero"), "{out}");
}

#[test]
fn programs_that_use_args_still_bind_it() {
    let src = r#"fn count() {
  return len(args)
}
fn first(a) {
  return a * 2
}
println(count(1, 2, 3))
println(first(21))
"#;
    assert_eq!(same(src), "3\n42");
}

#[test]
fn sorted_with_number_keys_is_stable_and_reverses_like_before() {
    let src = r#"xs = [5, 3, 8, 3, 1, 8, 0, 5, 2]
println(sorted(xs, fn(v) { return v % 3 }))
println(sorted(xs, fn(v) { return v % 3 }, true))
println(sorted(["bb", "a", "ccc", "dd"], fn(s) { return len(s) }))
println(sorted([[2, "x"], [1, "y"], [2, "a"]], fn(p) { return p[0] }))
println(sorted(xs, fn(v) { return [v % 2, v] }))
"#;
    assert_eq!(
        same(src),
        "[3, 3, 0, 1, 5, 8, 8, 5, 2]\n[2, 5, 8, 8, 5, 1, 0, 3, 3]\n[a, bb, dd, ccc]\n[[1, y], [2, x], [2, a]]\n[0, 2, 8, 8, 1, 3, 3, 5, 5]"
    );
}
