//! One-line function bodies, every compound assignment operator, unterminated string errors,
//! `chan_poll` and out-of-range indexing (OPEN_ITEMS #29).
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_re_{}_{}.killer",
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
fn one_line_function_bodies() {
    let src = "fn sq(x) { return x * x }\nfn f() { println(1) }\nfn g(x) { if x > 1 { return 1 }; return 2 }\nfn e() { }\nprintln(sq(4))\nf()\nprintln(g(3))\nprintln(g(0))\nprintln(e())\n";
    assert_eq!(run(src), "16\n1\n1\n2\nnull");
}

#[test]
fn one_line_methods_and_lambdas() {
    let src = "class A {\n  fn init(n) { this.n = n }\n  fn sq(x) { return x * x }\n  fn hi() { println(\"hi\") }\n  static fn mk() { return new A(9) }\n}\nclass B { fn get() { return 5 } }\na = new A(4)\nprintln(a.sq(3))\na.hi()\nprintln(A.mk().n)\nprintln(new B().get())\nh = fn(v) { return v * v }\nprintln(h(5))\nprintln(map([1, 2], fn(v) { return v * 10 }))\nasync fn five() { return 5 }\nprintln(await five())\n";
    assert_eq!(run(src), "9\nhi\n9\n5\n25\n[10, 20]\n5");
}

#[test]
fn shift_bitwise_and_power_compound_assignment_on_variables() {
    let src = "x = 1\nx <<= 3\nprintln(x)\nx >>= 1\nprintln(x)\ny = 6\ny &= 3\nprintln(y)\ny |= 8\nprintln(y)\ny ^= 1\nprintln(y)\nz = 3\nz **= 2\nprintln(z)\nz += 1\nz %= 4\nprintln(z)\n";
    assert_eq!(run(src), "8\n4\n2\n10\n11\n9\n2");
}

#[test]
fn compound_assignment_on_index_targets_fields_and_in_functions() {
    let src = "a = [1, 2]\na[1] <<= 2\na[0] |= 4\nprintln(a)\nclass P {\n  fn init() { this.f = 3 }\n  fn bump() {\n    this.f **= 2\n    this.f >>= 1\n  }\n}\np = new P()\np.bump()\nprintln(p.f)\nd = {\"k\": 5}\nd[\"k\"] ^= 1\nprintln(d[\"k\"])\nfn f(n) {\n  m = n\n  m <<= 2\n  m &= 12\n  return m\n}\nprintln(f(7))\nif true { w = 2; w **= 3; println(w) }\nprintln(1 <= 1)\n";
    assert_eq!(run(src), "[5, 8]\n4\n4\n12\n8\ntrue");
}

#[test]
fn compound_assignment_evaluates_a_call_in_the_index_once() {
    let src =
        "calls = [0]\nfn k() {\n  calls[0] += 1\n  return 0\n}\na = [3]\na[k()] <<= 1\nprintln(a)\nprintln(calls[0])\n";
    assert_eq!(run(src), "[6]\n1");
}

#[test]
fn unterminated_string_names_the_line_it_started_on() {
    let out = run("x = 1\ns = \"abc\ndef\"\nprintln(s)\n");
    assert!(
        out.contains("Line 2") && out.contains("unterminated string literal"),
        "{out}"
    );
    assert!(
        out.contains("\"\"\"") && out.contains("or \\n for a line break"),
        "{out}"
    );
    let out = run("fn f() {\n  return 1\n}\nprintln(\"abc)\n");
    assert!(
        out.contains("Line 4") && out.contains("unterminated string literal"),
        "{out}"
    );
}

#[test]
fn closed_strings_and_triple_quotes_are_not_reported() {
    let src = "# it's a comment\ns = \"\"\"a\nb\"\"\"\nprintln(len(s))\nprintln(\"x\\\"y\")\nprintln('ok')\n";
    assert_eq!(run(src), "3\nx\"y\nok");
    // an unrelated error keeps its own message
    let out = run("x = foo(\n");
    assert!(!out.contains("unterminated string"), "{out}");
}

#[test]
fn chan_poll_tells_an_empty_channel_from_a_received_null() {
    let src = "ch = chan_new()\nprintln(chan_poll(ch))\nchan_send(ch, null)\nchan_send(ch, 7)\nprintln(chan_poll(ch))\nr = chan_poll(ch)\nok = r[0]\nv = r[1]\nprintln(ok)\nprintln(v)\nprintln(chan_poll(ch))\nchan_send(ch, null)\nprintln(chan_try_recv(ch))\nprintln(chan_try_recv(ch))\nchan_send(ch, 1)\nchan_close(ch)\nprintln(chan_poll(ch))\nprintln(chan_poll(ch))\n";
    assert_eq!(
        run(src),
        "[false, null]\n[true, null]\ntrue\n7\n[false, null]\nnull\nnull\n[true, 1]\n[false, null]"
    );
}

#[test]
fn chan_poll_drains_values_sent_from_a_task() {
    let src = "ch = chan_new()\nfn producer(c) {\n  chan_send(c, 1)\n  chan_send(c, null)\n  return 0\n}\nh = async_spawn(producer, ch)\nasync_await(h)\ngot = []\nwhile true {\n  r = chan_poll(ch)\n  if !r[0] {\n    break\n  }\n  push(got, r[1])\n}\nprintln(got)\n";
    assert_eq!(run(src), "[1, null]");
}

#[test]
fn out_of_range_index_reads_null_and_the_safe_alternatives() {
    // documented behaviour (kept on purpose): reading past the end gives null, not an error
    let src = "xs = [1, 2, 3]\nprintln(xs[5])\nprintln(xs[-4])\nprintln(5 < len(xs))\nprintln(xs[5] ?? \"none\")\nprintln(xs[1] ?? \"none\")\ni = 5\nprintln(xs[i] if -len(xs) <= i < len(xs) else \"none\")\nd = {\"a\": 1}\nprintln(d[\"b\"])\nprintln(get(d, \"b\", 0))\nprintln(\"b\" in d)\n";
    assert_eq!(run(src), "null\nnull\nfalse\nnone\n2\nnone\nnull\n0\nfalse");
}
