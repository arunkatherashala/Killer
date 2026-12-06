use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_for_{}_{}.killer",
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
    String::from_utf8_lossy(&out.stdout).trim().replace("\r\n", "\n")
}

#[test]
fn continue_and_break_work_in_for_loops() {
    let src = "fn f() {\n  out = \"\"\n  for i in range(8) {\n    if i == 2 {\n      continue\n    }\n    if i == 6 {\n      break\n    }\n    out = out + str(i) + \",\"\n  }\n  return out\n}\nprintln(f())\n";
    assert_eq!(run(src), "0,1,3,4,5,");
}

#[test]
fn continue_works_at_top_level_over_arrays() {
    let src = "total = 0\nfor x in [10, 20, 30, 40] {\n  if x == 20 {\n    continue\n  }\n  total = total + x\n}\nprintln(total)\n";
    assert_eq!(run(src), "80");
}

#[test]
fn nested_loops_and_empty_iterables() {
    let src = "fn f() {\n  n = 0\n  for i in range(4) {\n    for j in range(i) {\n      n = n + 1\n    }\n  }\n  for k in [] {\n    n = n + 100\n  }\n  for k in range(0) {\n    n = n + 100\n  }\n  return n\n}\nprintln(f())\n";
    assert_eq!(run(src), "6");
}

#[test]
fn loop_variable_stays_visible_and_arrays_of_strings_work() {
    let src = "words = [\"a\", \"b\", \"c\"]\nout = \"\"\nfor w in words {\n  out = out + w + \"-\"\n}\nprintln(out)\nprintln(w)\n";
    assert_eq!(run(src), "a-b-c-\nc");
}

#[test]
fn push_while_iterating_sees_live_length() {
    // the iterator checks the current length on every step, like the previous implementation
    let src = "a = [1, 2]\nn = 0\nfor x in a {\n  n = n + 1\n  if n < 5 {\n    push(a, x)\n  }\n}\nprintln(n)\nprintln(len(a))\n";
    assert_eq!(run(src), "6\n6");
}

#[test]
fn for_over_array_args_in_hot_native_function_matches_interpreter() {
    // called enough times to be compiled natively; the result must equal the interpreted one
    let src = "fn total(a) {\n  s = 0\n  for x in a {\n    if x % 2 == 0 {\n      continue\n    }\n    s = s + x\n  }\n  return s\n}\nfn main() {\n  data = [1, 2, 3, 4, 5, 6, 7]\n  r = 0\n  for i in range(100) {\n    r = r + total(data)\n  }\n  return r\n}\nprintln(main())\n";
    assert_eq!(run(src), "1600");
}

#[test]
fn loop_body_reading_the_loop_variable_first() {
    // `ForNext` hands the element straight to a body that starts with `Load(var)` (and to a
    // comprehension's `LoadSlot(result); Load(var)`): every shape must give the old results
    let src = r#"s = "héllo wörld"
out = [s[i] for i in range(len(s))]
println(out)
println(i)
print_len = [len(w) for w in ["ab", "cde", ""]]
println(print_len)
println(w)
fs = []
for k in range(3) {
  push(fs, fn() { return k })
}
println([f() for f in fs])
tot = 0
for x in [1, 2, 3] {
  x = x * 10
  tot = tot + x
}
println(tot)
println(x)
d = {"a": 1, "b": 2}
println([k + "!" for k in d])
println([c for c in "xyz" if c != "y"])
fn gen() {
  yield 4
  yield 5
}
println([g * 2 for g in gen()])
m = [[a, b] for a in range(2) for b in range(a, 3) if a + b > 0]
println(m)
println(a)
println(b)
try {
  bad = [10 / q for q in [1, 0, 3]]
} catch (e) {
  println("caught")
}
"#;
    assert_eq!(
        run(src),
        "[h, é, l, l, o,  , w, ö, r, l, d]
10
[2, 3, 0]

[0, 1, 2]
60
30
[a!, b!]
[x, z]
[8, 10]
[[0, 1], [0, 2], [1, 1], [1, 2]]
1
2
caught"
    );
}
