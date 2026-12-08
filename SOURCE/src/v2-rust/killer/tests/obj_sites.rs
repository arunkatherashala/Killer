//! Differential tests for the #94 object path: a new object's field vector sized like the last
//! object made by the same `new` (`KILLER_NO_FIELD_SIZING=1` turns it off). Every program runs
//! with everything on, with the switch, and with `KILLER_NO_IC=1`, and must print exactly the
//! same, errors included; programs with a known answer also pin it. The cases cover the object
//! paths around it: polymorphic sites, fields added later, accessors, `super`, missing fields,
//! objects in lists and dicts, functions in fields and objects crossing threads.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const SWITCHES: [&str; 2] = ["KILLER_NO_FIELD_SIZING", "KILLER_NO_IC"];

fn run(src: &str, switch: Option<&str>) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_os94_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for s in SWITCHES {
        cmd.env_remove(s);
    }
    if let Some(s) = switch {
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

/// Run with everything on and with each switch; require identical output and return it.
fn same(src: &str) -> String {
    let fast = run(src, None);
    for s in SWITCHES {
        assert_eq!(fast, run(src, Some(s)), "output differs with {s}=1 for:\n{src}");
    }
    fast
}

#[test]
fn polymorphic_site_switches_between_classes() {
    let src = r#"class A {
  fn init() {
    this.v = 1
  }
  fn who() {
    return "A" + str(this.v)
  }
}
class B extends A {
  fn who() {
    return "B" + super.who()
  }
}
class C {
  fn who() {
    return "C"
  }
}
xs = [new A(), new B(), new C(), new A(), new C(), new B()]
out = ""
for r in range(3) {
  for x in xs {
    out = out + x.who()
  }
}
println(out)
"#;
    assert_eq!(same(src), "A1BA1CA1CBA1".repeat(3));
}

#[test]
fn fields_added_after_construction_and_uneven_objects_from_one_new() {
    let src = r#"class P {
  fn init(n) {
    this.a = n
    if n % 2 == 0 {
      this.b = n * 2
      this.c = n * 3
    }
  }
  fn sum() {
    t = this.a
    if this.a % 2 == 0 {
      t = t + this.b + this.c
    }
    return t
  }
}
ps = []
for i in range(10) {
  p = new P(i)
  if i % 3 == 0 {
    p.extra = i
    p.more = "m"
    p.again = [i]
  }
  push(ps, p)
}
t = 0
for p in ps {
  t = t + p.sum()
}
println(t)
println(ps[9].extra + ps[6].again[0])
println(ps[1].missing)
"#;
    let out = same(src);
    assert!(out.starts_with("145\n15"), "{out}");
}

#[test]
fn getters_setters_and_super() {
    let src = r#"class Money {
  fn init(c) {
    this.c = c
  }
  get doubled() {
    return this.c * 2
  }
  set cents(v) {
    this.c = v + 1
  }
  fn show() {
    return "$" + str(this.c)
  }
}
class Tip extends Money {
  fn init(c) {
    super.init(c + 1)
  }
  fn show() {
    return "tip " + super.show()
  }
}
ms = [new Money(1), new Tip(2), new Money(3)]
for m in ms {
  m.cents = m.doubled
  println(m.show())
}
"#;
    assert_eq!(same(src), "$3\ntip $7\n$7");
}

#[test]
fn missing_methods_and_fields_fail_the_same_way() {
    let src = r#"class K {
  fn init() {
    this.x = 1
  }
  fn get() {
    return this.x
  }
}
ks = [new K(), new K()]
for k in ks {
  println(k.get())
}
println(ks[0].nothing)
try {
  ks[1].nomethod(1)
} catch e {
  println("caught: " + str(e))
}
d = {"k": ks[0]}
println(d["k"].get())
d["k"].x = 7
println(d["k"].get() + ks[0].get())
"#;
    let out = same(src);
    assert!(out.starts_with("1\n1\nnull\ncaught: "), "{out}");
    assert!(out.ends_with("1\n14"), "{out}");
}

#[test]
fn methods_and_functions_stored_as_values() {
    let src = r#"class H {
  fn init(f) {
    this.f = f
    this.n = 0
  }
  fn run(x) {
    this.n = this.n + 1
    return this.f(x)
  }
}
fn twice(x) {
  return x * 2
}
hs = [new H(twice), new H(fn(x) { return x + 100 })]
t = 0
for i in range(5) {
  for h in hs {
    t = t + h.run(i)
  }
}
println(t)
println(hs[0].n + hs[1].n)
g = hs[1].f
println(g(1))
"#;
    assert_eq!(same(src), "530\n10\n101");
}

#[test]
fn objects_across_parallel_map_and_async_spawn() {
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
  for j in range(50) {
    a.add(j)
  }
  return a.total
}
println(parallel_map(work, [1, 2, 3, 4]))
t = async_spawn(work, 5)
println(async_await(t))
shared = new Acc(2)
println(len(parallel_map(fn(x) { return shared.add(x) }, [1, 2, 3])))
println(shared.total)
"#;
    assert_eq!(same(src), "[1225, 2450, 3675, 4900]\n6125\n3\n0");
}

#[test]
fn many_objects_from_one_site_in_a_loop() {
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
}
objs = []
for i in range(2000) {
  push(objs, new Counter(i))
}
t = 0
for o in objs {
  o.inc()
  o.inc()
  t = t + o.get()
}
println(t)
c = new Counter(3)
for i in range(1000) {
  c.inc()
}
println(c.get())
"#;
    assert_eq!(same(src), "3998000\n3000");
}
