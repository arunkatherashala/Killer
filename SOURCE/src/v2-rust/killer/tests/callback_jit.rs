//! `map`, `filter`, `reduce` and `sorted(xs, key)` run a plain function value through the function JIT
//! first, as a direct call does (Phase 2-3). Every program compares the builtin's result with the same
//! calls made directly in a loop, so a native result that differed from the interpreted one would show.
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_cbj_{}_{}.killer",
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

#[test]
fn numeric_callbacks_give_the_direct_call_results() {
    let src = r#"
fn work(x) {
  s = x
  for i in range(500) {
    s = (s * 31 + i + x) % 1000003
  }
  return s
}
fn odd(x) {
  return work(x) % 2
}
fn add(a, b) {
  return (a + work(b)) % 999983
}
xs = []
for i in range(300) {
  push(xs, i * 3 + 1)
}
m = []
f = []
acc = 0
for x in xs {
  push(m, work(x))
  if odd(x) {
    push(f, x)
  }
  acc = add(acc, x)
}
println(map(xs, work) == m)
println(filter(xs, odd) == f)
println(reduce(xs, add, 0) == acc)
s = sorted(xs, work)
ok = len(s) == len(xs)
for i in range(1, len(s)) {
  if work(s[i - 1]) > work(s[i]) {
    ok = false
  }
}
println(ok)
println(map([1.5, -2, 0], work) == [work(1.5), work(-2), work(0)])
"#;
    assert_eq!(run(src), "true\ntrue\ntrue\ntrue\ntrue");
}

#[test]
fn callbacks_with_other_values_and_outer_names_still_work() {
    let src = r#"
fn label(x) {
  return "n" + str(x)
}
println(map([1, 2, 3], label))
fn bump(p) {
  p[0] = p[0] + 1
  return p[0]
}
ps = [[1], [5], [9]]
println(map(ps, bump))
println(ps)
total = 100
fn shadow(x) {
  total = x * 2
  return total
}
println(map([1, 2, 3], shadow))
println(total)
k = 7
add_k = fn(x) {
  return x + k
}
println(map([1, 2], add_k))
println(map([3, 1, 2], fn(x) { return x * x }))
"#;
    let direct = r#"
fn label(x) {
  return "n" + str(x)
}
println([label(1), label(2), label(3)])
fn bump(p) {
  p[0] = p[0] + 1
  return p[0]
}
ps = [[1], [5], [9]]
println([bump(ps[0]), bump(ps[1]), bump(ps[2])])
println(ps)
total = 100
fn shadow(x) {
  total = x * 2
  return total
}
println([shadow(1), shadow(2), shadow(3)])
println(total)
k = 7
add_k = fn(x) {
  return x + k
}
println([add_k(1), add_k(2)])
println([9, 1, 4])
"#;
    assert_eq!(run(src), run(direct));
}
