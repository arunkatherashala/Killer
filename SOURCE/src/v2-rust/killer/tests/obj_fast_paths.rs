//! Differential tests for the object / method / dict fast paths of speed plan A1 (method-name
//! early-outs, `KStr`-keyed object fields, `this` in a frame slot, the method inline cache, cheaper
//! calls). Every program runs once normally and once with `KILLER_NO_IC=1` (every A1 fast path off)
//! and must print exactly the same, errors included; programs with a known answer also pin it.
//! The cases are the invalidation rules listed in docs/ARCHITECTURE.md ("Inline caches").

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, no_ic: bool) -> String {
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
    assert_eq!(
        same(src),
        "A1 BA2 BA30 A4 BA50 A1 BA2 BA30 A4 BA50 A1 BA2 BA30 A4 BA50"
    );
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
