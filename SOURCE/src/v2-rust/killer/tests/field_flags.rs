//! The per-instruction "this field name is not a method" answers of the field-read shortcuts (#91,
//! `VirtualMachine::field_not_method`, switch `KILLER_NO_FIELD_FLAGS=1`) and the in-place field
//! overwrite. Every program runs with the answers kept, without them, with `KILLER_NO_IC=1` and with
//! both switches, and must print the same, errors included; known answers are pinned too.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_ffl_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in ["KILLER_NO_FIELD_FLAGS", "KILLER_NO_IC"] {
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
        &[("KILLER_NO_FIELD_FLAGS", "1")][..],
        &[("KILLER_NO_IC", "1")][..],
        &[("KILLER_NO_FIELD_FLAGS", "1"), ("KILLER_NO_IC", "1")][..],
    ] {
        assert_eq!(fast, run_with(src, env), "output differs with {env:?} for:\n{src}");
    }
    fast
}

#[test]
fn polymorphic_site_where_one_class_has_a_method_of_the_field_name() {
    // `size` is a method of A and a field of B: the read at one site must call A's method and read
    // B's field, every time, in both orders
    let src = r#"class A {
  fn init() {
    this.k = 1
  }
  fn size() {
    return 10
  }
}
class B {
  fn init() {
    this.size = 20
    this.k = 2
  }
}
xs = [new A(), new B(), new B(), new A()]
t = 0
for i in range(40) {
  o = xs[i % 4]
  t = t + o.size + o.k
}
println(t)
b = new B()
println(b.size, b.k)
"#;
    assert_eq!(same(src), "660\n20 2");
}

#[test]
fn fields_added_later_missing_fields_and_overwrites() {
    let src = r#"class P {
  fn init(x) {
    this.x = x
  }
  fn grow() {
    this.y = this.x * 2
    this.x = this.x + 1
  }
}
p = new P(3)
println(p.y)
for i in range(5) {
  p.grow()
}
println(p.x, p.y)
q = new P(1)
println(q.y, q.z)
q.z = "late"
println(q.z)
q.x = [1, 2]
q.x = {"a": 1}
println(q.x)
"#;
    let out = same(src);
    assert!(out.starts_with("null\n8 14\nnull null\nlate\n"), "{out}");
}

#[test]
fn getters_setters_inheritance_and_super() {
    let src = r#"class Base {
  fn init(v) {
    this.v = v
  }
  fn get() {
    return this.v
  }
  get twice() {
    return this.v * 2
  }
  set cents(c) {
    this.v = c / 100
  }
}
class Kid extends Base {
  fn init(v) {
    super.init(v + 1)
    this.extra = 5
  }
  fn get() {
    return super.get() + this.extra
  }
}
k = new Kid(1)
t = 0
for i in range(10) {
  t = t + k.get() + k.twice + k.v
}
println(t)
k.cents = 700
println(k.v, k.twice, k.get())
"#;
    assert_eq!(same(src), "130\n7 14 12");
}

#[test]
fn field_holding_a_function_and_errors() {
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
fn sq(x) {
  return x * x
}
h = new H(sq)
t = 0
for i in range(20) {
  t = t + h.run(i)
}
println(t, h.n)
println(h.missing_method())
"#;
    let out = same(src);
    assert!(out.starts_with("2470 20\n"), "{out}");
}
