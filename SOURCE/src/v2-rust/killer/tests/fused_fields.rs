//! Differential tests for #94c: `this.f = this.f <op> <rhs>` as one instruction
//! (`Instruction::SlotFieldUpdate`, `KILLER_NO_FUSED_FIELDS=1` turns it off). Every program runs
//! with everything on, with the switch, with `KILLER_NO_IC=1` and with `KILLER_NO_LEAF_CALLS=1`,
//! and must print exactly the same, errors included; programs with a known answer also pin it.
//! The cases are the edges of the shortcut: missing fields, a receiver that is no object (a dict,
//! a list, `null`, a method run without a receiver), numbers next to text, big integers and
//! floats, fields that are also method names, setters and getters, operator overloads, a
//! right-hand side that is a field of the same or another object, jumps around the statement,
//! errors inside `try`, threads and the function JIT.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const SWITCHES: [&str; 3] = ["KILLER_NO_FUSED_FIELDS", "KILLER_NO_IC", "KILLER_NO_LEAF_CALLS"];

fn run(src: &str, on: &[&str]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_ff94c_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for s in SWITCHES {
        cmd.env_remove(s);
    }
    cmd.env_remove("KILLER_NO_FUSION");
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
fn the_shortcut_is_placed_for_the_benchmark_shapes() {
    if std::env::var_os("KILLER_NO_FUSED_FIELDS").is_some() || std::env::var_os("KILLER_NO_FUSION").is_some() {
        return;
    }
    let src = r#"class C {
  fn init(step) {
    this.n = 0
    this.step = step
  }
  fn a() {
    this.n = this.n + this.step
  }
  fn b() {
    this.n += 1
  }
  fn c(k) {
    this.n = this.n * k
  }
  fn d() {
    this.n = this.n - 2.5
  }
}
"#;
    let program = killer_native::compiler::compile_killer_default(src).unwrap();
    let n = program
        .instructions
        .iter()
        .filter(|i| matches!(i, killer_native::bytecode::Instruction::SlotFieldUpdate(_)))
        .count();
    assert_eq!(n, 4, "{:#?}", program.instructions);
    let rets = program
        .instructions
        .iter()
        .filter(|i| matches!(i, killer_native::bytecode::Instruction::NullRet))
        .count();
    assert!(rets >= 4, "{:#?}", program.instructions);
    let reads = killer_native::compiler::compile_killer_default(
        "class R {
  fn get() {
    return this.v
  }
}
",
    )
    .unwrap()
    .instructions
    .iter()
    .filter(|i| matches!(i, killer_native::bytecode::Instruction::SlotFieldRet { .. }))
    .count();
    assert_eq!(reads, 1);
}

#[test]
fn counters_with_const_slot_and_field_right_hand_sides() {
    let src = r#"class Counter {
  fn init(step) {
    this.n = 0
    this.step = step
  }
  fn inc() {
    this.n = this.n + this.step
  }
  fn add(x) {
    this.n = this.n + x
  }
  fn one() {
    this.n += 1
  }
  fn down() {
    this.n = this.n - 3
  }
  fn twice() {
    this.n = this.n * 2
  }
  fn self_add() {
    this.n = this.n + this.n
  }
  fn get() {
    return this.n
  }
}
c = new Counter(2)
for i in range(1000) {
  c.inc()
  c.add(i)
  c.one()
  c.down()
}
println(c.get())
c.twice()
c.self_add()
println(c.get())
objs = []
for i in range(100) {
  push(objs, new Counter(i))
}
t = 0
for o in objs {
  o.inc()
  t = t + o.get()
}
println(t)
"#;
    // 1000 * (2 + 1 - 3) + sum(0..1000) = 499500; then * 2 * 2
    assert_eq!(same(src), "499500\n1998000\n4950");
}

#[test]
fn floats_infinities_nan_and_big_integers() {
    let src = r#"class F {
  fn init() {
    this.x = 0
    this.big = 1
    this.inf = 1e308
    this.nan = 0
  }
  fn tenth() {
    this.x = this.x + 0.1
  }
  fn grow() {
    this.big = this.big * 1000
  }
  fn blow() {
    this.inf = this.inf * 10
  }
  fn shrink() {
    this.inf = this.inf - this.inf
  }
}
f = new F()
for i in range(10) {
  f.tenth()
}
println(f.x)
println(f.x == 1)
for i in range(8) {
  f.grow()
}
println(f.big)
for i in range(4) {
  f.grow()
}
println(f.big)
println(type(f.big))
f.blow()
println(f.inf)
f.shrink()
println(f.inf)
g = new F()
g.big = 9007199254740991
g.grow()
println(g.big)
"#;
    let out = same(src);
    assert_eq!(out, "0.9999999999999999\nfalse\n1000000000000000000000000\n1000000000000000000000000000000000000\nbigint\ninf\nNaN\n9007199254740991000");
}

#[test]
fn text_and_mixed_values_take_the_generic_add() {
    let src = r#"class T {
  fn init() {
    this.s = "a"
    this.t = "b"
    this.n = 1
    this.l = [1]
    this.z = null
    this.b = true
  }
  fn cat() {
    this.s = this.s + this.t
  }
  fn lit() {
    this.s = this.s + 1
  }
  fn num_text() {
    this.n = this.n + this.t
  }
  fn lst() {
    this.l = this.l + this.l
  }
  fn boo() {
    this.b = this.b + 1
  }
  fn nul() {
    this.z = this.z + 1
  }
}
t = new T()
t.cat()
t.cat()
t.lit()
println(t.s)
t.num_text()
println(t.n)
t.lst()
println(t.l)
try {
  t.boo()
  println(t.b)
} catch e {
  println("bool: " + str(e))
}
try {
  t.nul()
  println(t.z)
} catch e {
  println("null: " + str(e))
}
"#;
    let out = same(src);
    assert_eq!(
        out,
        "abb1\n1b\n[1, 1]\nbool: Cannot add these types\nnull: Cannot add these types"
    );
}

#[test]
fn missing_fields_and_receivers_that_are_not_objects() {
    let src = r#"class M {
  fn init() {
    this.n = 1
  }
  fn miss() {
    this.gone = this.gone + 1
  }
  fn rhs_miss() {
    this.n = this.n + this.gone
  }
  fn inc() {
    this.n = this.n + 1
  }
}
fn bump(d) {
  d.x = d.x + 1
  return d
}
m = new M()
try {
  m.miss()
  println(m.gone)
} catch e {
  println("miss: " + str(e))
}
try {
  m.rhs_miss()
  println(m.n)
} catch e {
  println("rhs: " + str(e))
}
println(bump({"x": 4}))
for i in range(3) {
  try {
    println(bump(new M()))
  } catch e {
    println("no x: " + str(e))
  }
}
o = new M()
o.x = 1.5
println(bump(bump(o)).x)
try {
  println(bump([1, 2]))
} catch e {
  println("list: " + str(e))
}
try {
  println(bump(null))
} catch e {
  println("null: " + str(e))
}
try {
  println(bump(5))
} catch e {
  println("num: " + str(e))
}
try {
  M.inc()
} catch e {
  println("no receiver: " + str(e))
}
m.miss()
"#;
    let out = same(src);
    assert!(
        out.starts_with("miss: Cannot add these types\nrhs: Cannot add these types\n{x: 5}\nno x: "),
        "{out}"
    );
    assert!(out.contains("\n3.5\nlist: "), "{out}");
    assert!(out.contains("ERROR: Runtime error: Cannot add these types"), "{out}");
}

#[test]
fn fields_named_like_methods_setters_getters_and_overloads() {
    let src = r#"class V {
  fn init(x) {
    this.x = x
  }
  fn __add__(o) {
    return new V(this.x + o.x)
  }
}
class H {
  fn init() {
    this.n = 1
    this.v = new V(1)
    this.w = new V(5)
    this.size = 3
  }
  fn size() {
    return 100
  }
  get twice() {
    return this.n * 2
  }
  set m(val) {
    this.n = val * 10
  }
  fn grow() {
    this.size = this.size + 1
  }
  fn vec() {
    this.v = this.v + this.w
  }
  fn set_m() {
    this.m = 1
    this.m = this.m + 1
  }
  fn tw() {
    this.n = this.n + this.twice
  }
}
h = new H()
try {
  h.grow()
  println(h.size)
} catch e {
  println("size: " + str(e))
}
h.vec()
h.vec()
println(h.v.x)
h.tw()
println(h.n)
try {
  h.set_m()
  println(h.n)
} catch e {
  println("m: " + str(e))
}
"#;
    let out = same(src);
    // `size` is also a method name: the read calls it (the shortcut is not taken)
    assert_eq!(out, "100\n11\n3\nm: Cannot add these types");
}

#[test]
fn jumps_loops_try_and_recursion_around_the_statement() {
    let src = r#"class R {
  fn init() {
    this.n = 0
    this.k = 0
  }
  fn step(i) {
    if i % 2 == 0 {
      this.n = this.n + i
    } else {
      this.n = this.n - 1
    }
    while this.k < i {
      this.k = this.k + 1
    }
    return this.n
  }
  fn rec(d) {
    if d == 0 {
      return this.n
    }
    this.n = this.n + d
    return this.rec(d - 1)
  }
  fn risky(x) {
    try {
      this.n = this.n + x
    } catch e {
      this.n = this.n + 1000
    }
    return this.n
  }
}
r = new R()
t = 0
for i in range(50) {
  t = t + r.step(i)
}
println(t)
println(r.k)
println(r.rec(100))
println(r.risky(1))
println(r.risky("x"))
println(r.risky(2))
"#;
    let out = same(src);
    assert_eq!(out, "9775\n49\n5625\n5626\n5626x\n5626x2");
}

#[test]
fn plain_functions_threads_and_the_function_jit() {
    let src = r#"class P {
  fn init(i) {
    this.x = i
    this.y = 0
  }
  fn move(dx) {
    this.x = this.x + dx
    this.y = this.y - dx
    return this.x + this.y
  }
}
fn push_point(p, k) {
  p.x = p.x * k
  return p.x
}
fn hot(n) {
  s = 0
  for i in range(n) {
    s = s + i * 2
  }
  return s
}
fn work(i) {
  p = new P(i)
  t = 0
  for j in range(100) {
    t = t + p.move(j)
  }
  return t + p.x
}
println(parallel_map(work, [1, 2, 3]))
t = async_spawn(work, 4)
println(async_await(t))
q = new P(2)
for i in range(20) {
  push_point(q, 2)
}
println(q.x)
for i in range(300) {
  hot(100)
}
println(hot(1000))
"#;
    let out = same(src);
    // move() keeps x + y at i, so t = 100 i, plus the final x = i + 4950
    assert_eq!(out, "[5051, 5152, 5253]\n5354\n2097152\n999000");
}

#[test]
fn implicit_null_returns_used_dropped_and_nested() {
    let src = r#"class N {
  fn init() {
    this.n = 0
  }
  fn inc() {
    this.n = this.n + 1
  }
  fn nothing() {
  }
  fn twice() {
    this.inc()
    this.inc()
  }
  fn deep(k) {
    if k > 0 {
      this.deep(k - 1)
    }
    this.n = this.n + 1
  }
}
fn plain() {
  x = 1
}
n = new N()
for i in range(100) {
  n.inc()
}
println(n.inc())
v = n.nothing()
println(v)
println([n.inc(), n.nothing(), n.n])
n.twice()
n.deep(50)
println(n.n)
println(plain())
r = n.inc() == null
println(r)
s = str(n.nothing()) + "!"
println(s)
d = {"k": n.inc()}
println(d)
println(n.n)
"#;
    assert_eq!(
        same(src),
        "null\nnull\n[null, null, 102]\n155\nnull\ntrue\nnull!\n{k: null}\n157"
    );
}

#[test]
fn field_returns_used_dropped_missing_and_from_scoped_calls() {
    let src = r#"class G {
  fn init(v) {
    this.v = v
    this.name = "g"
  }
  fn get() {
    return this.v
  }
  fn nm() {
    return this.name
  }
  fn gone() {
    return this.missing
  }
  fn get_scoped() {
    try {
      return this.v
    } catch e {
      return -1
    }
  }
  fn fnfield() {
    return this.f
  }
  fn v2() {
    return this.get
  }
}
g = new G(7)
t = 0
for i in range(100) {
  t = t + g.get()
  g.get()
}
println(t)
println(g.nm() + "!")
println(g.gone())
println(g.get_scoped())
g.f = fn(x) { return x + 1 }
h = g.fnfield()
println(h(1))
println(type(g.v2()))
gs = [new G(1), new G("s"), new G([1, 2]), new G(null)]
for x in gs {
  println(x.get())
}
println([g.get(), g.nm()])
fn wrap(o) {
  return o.get()
}
println(wrap(g) + wrap(gs[0]))
"#;
    let out = same(src);
    assert!(out.starts_with("700\ng!\nnull\n7\n2\n"), "{out}");
    assert!(out.ends_with("1\ns\n[1, 2]\nnull\n[7, g]\n8"), "{out}");
}
