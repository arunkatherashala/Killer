//! Differential tests for #94b: the light method call (`KILLER_NO_LEAF_CALLS=1` turns it off).
//! Every program runs with everything on, with the switch, and with `KILLER_NO_IC=1`, and must
//! print exactly the same, errors included; programs with a known answer also pin it. The cases
//! are the object paths a hidden-class layout would have touched (it was measured and not built,
//! see bench/RESULTS.md "#94b"): polymorphic sites, field orders, accessors, `super`, errors,
//! `obj["x"]`, printing / JSON / `keys` order, threads, the function JIT and memoization.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const SWITCHES: [&str; 2] = ["KILLER_NO_LEAF_CALLS", "KILLER_NO_IC"];

fn run(src: &str, on: &[&str]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_sl94_{}_{}.killer",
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

/// Run with everything on and with each switch; require identical output and return it.
fn same(src: &str) -> String {
    let fast = run(src, &[]);
    for s in SWITCHES {
        assert_eq!(fast, run(src, &[s]), "output differs with {s}=1 for:\n{src}");
    }
    fast
}

#[test]
fn polymorphic_sites_with_two_three_and_many_classes() {
    let mut src = String::new();
    for i in 0..12 {
        src.push_str(&format!(
            "class K{i} {{\n  fn init() {{\n    this.v = {i}\n  }}\n  fn get() {{\n    return this.v\n  }}\n  fn add(x) {{\n    return this.v + x\n  }}\n}}\n"
        ));
    }
    src.push_str(
        r#"two = [new K0(), new K1()]
three = [new K0(), new K1(), new K2()]
many = [new K0(), new K1(), new K2(), new K3(), new K4(), new K5(), new K6(), new K7(), new K8(), new K9(), new K10(), new K11()]
t = 0
for r in range(20) {
  for x in two {
    t = t + x.get()
  }
  for x in three {
    t = t + x.add(r)
  }
  for x in many {
    t = t + x.get() + x.add(1)
  }
}
println(t)
"#,
    );
    // two: 20 * 1; three: 20 * 3 + 3 * 190; many: 20 * (2 * 66 + 12)
    assert_eq!(same(&src), (20 + 60 + 570 + 20 * 144).to_string());
}

#[test]
fn fields_in_different_orders_after_construction_and_in_methods() {
    let src = r#"class P {
  fn init(flip) {
    if flip {
      this.b = 2
      this.a = 1
    } else {
      this.a = 10
      this.b = 20
    }
  }
  fn grow() {
    this.c = this.a + this.b
  }
  fn sum() {
    return this.a + this.b + this.c
  }
}
ps = [new P(true), new P(false), new P(true)]
for p in ps {
  p.grow()
}
ps[1].late = 5
t = 0
for i in range(3) {
  for p in ps {
    t = t + p.sum()
  }
}
println(t)
println(ps[1].late)
println(ps[0])
println(json_stringify(ps[1]))
println(ps[2]["c"] + ps[1]["late"])
println(ps[0].nope)
"#;
    let out = same(src);
    assert!(out.starts_with("216\n5\n"), "{out}");
    assert!(out.ends_with("8\nnull"), "{out}");
}

#[test]
fn inheritance_super_getters_and_setters() {
    let src = r#"class Base {
  fn init(n) {
    this.n = n
  }
  get twice() {
    return this.n * 2
  }
  set value(v) {
    this.n = v + 1
  }
  fn bump() {
    this.n = this.n + 1
  }
  fn show() {
    return "b" + str(this.n)
  }
}
class Sub extends Base {
  fn init(n) {
    super.init(n * 10)
  }
  fn show() {
    return "s" + super.show()
  }
}
xs = [new Base(1), new Sub(2), new Base(3)]
out = ""
for r in range(2) {
  for x in xs {
    x.bump()
    x.value = x.twice
    out = out + x.show() + " "
  }
}
println(out)
"#;
    assert_eq!(same(src), "b5 sb43 b9 b13 sb89 b21");
}

#[test]
fn errors_inside_light_calls_and_missing_members() {
    let src = r#"class E {
  fn init() {
    this.n = 1
  }
  fn bad() {
    this.n = this.n + [1]
  }
  fn get() {
    return this.n
  }
  fn deep(k) {
    if k == 0 {
      return this.n
    }
    return this.deep(k - 1) + 1
  }
}
e = new E()
for i in range(3) {
  try {
    e.bad()
  } catch err {
    println("caught " + str(i))
  }
  println(e.get())
}
println(e.deep(500))
try {
  e.nomethod(1)
} catch err {
  println("no method: " + str(err))
}
println(e.missing)
fn spin(o, k) {
  return o.deep(k)
}
try {
  println(spin(e, 200000))
} catch err {
  println("deep: " + str(err))
}
println(e.get())
e.bad()
"#;
    let out = same(src);
    assert!(
        out.starts_with("caught 0\n1\ncaught 1\n1\ncaught 2\n1\n501\nno method: "),
        "{out}"
    );
    assert!(out.contains("\nnull\ndeep: stack overflow"), "{out}");
    assert!(
        out.contains("\n1\nERROR: Runtime error: Cannot add these types"),
        "{out}"
    );
}

#[test]
fn arity_mismatch_and_methods_as_values() {
    let src = r#"class M {
  fn init() {
    this.k = 3
    this.f = fn(x) { return x * 2 }
  }
  fn one(a) {
    return this.k + a
  }
  fn two(a, b) {
    return this.k + a + b
  }
}
m = new M()
t = 0
for i in range(10) {
  t = t + m.one(i) + m.two(i, 1) + m.f(i)
}
println(t)
println(m.one())
println(m.two(1, 2, 3))
g = m.f
println(g(21))
h = [m, m]
println(h[0].one(1) + h[1].two(1, 1))
d = {"o": m}
println(d["o"].one(4))
"#;
    let out = same(src);
    assert!(out.starts_with("250\n"), "{out}");
}

#[test]
fn objects_across_threads_jit_and_memo() {
    let src = r#"class Acc {
  fn init(k) {
    this.k = k
    this.total = 0
  }
  fn add(x) {
    this.total = this.total + x * this.k
    return this.total
  }
  fn sq(x) {
    return square(x) + this.k
  }
}
fn square(x) {
  return x * x
}
fn fib(n) {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
fn work(i) {
  a = new Acc(i)
  for j in range(50) {
    a.add(j)
  }
  return a.total + a.sq(2)
}
println(parallel_map(work, [1, 2, 3]))
t = async_spawn(work, 4)
println(async_await(t))
a = new Acc(1)
s = 0
for i in range(200) {
  s = s + a.sq(i)
}
println(s)
println(fib(20) + a.sq(3))
"#;
    let out = same(src);
    assert_eq!(out, "[1230, 2456, 3682]\n4908\n2646900\n6775");
}
