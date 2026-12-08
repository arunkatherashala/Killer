//! The exit fast path of a command-line run (#91, `run_killer_source_exiting`): after a successful
//! run the values still held by the VM are not freed one by one. Nothing observable may change:
//! every program here runs with the fast path, with `KILLER_FULL_TEARDOWN=1` (everything freed as
//! before) and with `KILLER_NO_IC=1`, through both `killer_super --run` and `killer run`, and must
//! print the same and leave the same files behind. Resources (files, transactions, sockets) live in
//! registries keyed by number handles, not in values, so the programs below hold handles in big
//! containers on purpose.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "killer_exit_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Sorted (name, contents) of every file in `dir`, with the process id and time stamps that
/// transaction temp names carry replaced.
fn listing(dir: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().to_string();
            let name = match name.find(".tmp.") {
                Some(i) => format!("{}.tmp.<pid>.<ts>", &name[..i]),
                None => name,
            };
            let text = std::fs::read_to_string(e.path()).unwrap_or_else(|_| "<binary>".to_string());
            (name, text)
        })
        .filter(|(n, _)| n != "prog.killer")
        .collect();
    v.sort();
    v
}

/// Run `src` in a fresh directory: (stdout + stderr, exit code, files left behind).
fn run(bin: &str, src: &str, env: &[(&str, &str)]) -> (String, i32, Vec<(String, String)>) {
    let dir = fresh_dir();
    let prog = dir.join("prog.killer");
    std::fs::write(&prog, src).unwrap();
    let mut cmd = Command::new(bin);
    if bin.ends_with("killer_super") || bin.ends_with("killer_super.exe") {
        cmd.arg(&prog).arg("--run");
    } else {
        cmd.arg("run").arg(&prog);
    }
    cmd.current_dir(&dir);
    for k in ["KILLER_FULL_TEARDOWN", "KILLER_NO_IC", "KILLER_MEMO"] {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .replace(&prog.display().to_string(), "<file>");
    let files = listing(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    (text.trim().to_string(), out.status.code().unwrap_or(-1), files)
}

/// Every binary, every setting: identical output, exit code and files. Returns the output.
fn same(src: &str) -> (String, i32, Vec<(String, String)>) {
    let bins = [env!("CARGO_BIN_EXE_killer_super"), env!("CARGO_BIN_EXE_killer")];
    let first = run(bins[0], src, &[]);
    for bin in bins {
        for env in [
            &[][..],
            &[("KILLER_FULL_TEARDOWN", "1")][..],
            &[("KILLER_NO_IC", "1")][..],
            &[("KILLER_FULL_TEARDOWN", "1"), ("KILLER_NO_IC", "1")][..],
        ] {
            let other = run(bin, src, env);
            // `killer run` prefixes errors differently from `killer_super`; compare within a binary
            if bin == bins[0] {
                assert_eq!(first, other, "differs with {env:?} for:\n{src}");
            } else {
                let base = run(bin, src, &[]);
                assert_eq!(base, other, "killer run differs with {env:?} for:\n{src}");
                assert_eq!(base.2, first.2, "files differ between binaries for:\n{src}");
            }
        }
    }
    first
}

#[test]
fn many_nested_records_print_the_same() {
    let src = r#"rows = []
for i in range(20000) {
  push(rows, {"id": i, "name": "user" + str(i), "tags": [i % 3, [i % 5]]})
}
println(len(rows))
println(rows[19999]["name"])
"#;
    let (out, code, _) = same(src);
    assert_eq!(out, "20000\nuser19999");
    assert_eq!(code, 0);
}

#[test]
fn objects_cycles_closures_and_generators_alive_at_exit() {
    let src = r#"class Node {
  fn init(v) {
    this.v = v
    this.next = null
  }
}
a = new Node(1)
b = new Node(2)
a.next = b
b.next = a
nodes = []
for i in range(5000) {
  n = new Node(i)
  n.next = n
  push(nodes, n)
}
fn make(k) {
  fn add(x) {
    return x + k
  }
  return add
}
fs = [make(1), make(2)]
fn gen() {
  yield 1
  yield 2
}
g = gen()
println(a.next.next.v, len(nodes), fs[1](40))
"#;
    let (out, code, _) = same(src);
    assert_eq!(out, "1 5000 42");
    assert_eq!(code, 0);
}

#[test]
fn files_written_before_the_end_are_complete() {
    let src = r#"handles = []
for i in range(50) {
  file_write("out" + str(i % 3) + ".txt", "line " + str(i))
  push(handles, {"name": "out" + str(i % 3) + ".txt", "i": i})
}
file_append("log.txt", "a\n")
file_append("log.txt", "b\n")
println(len(handles))
"#;
    let (out, _, files) = same(src);
    assert_eq!(out, "50");
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["log.txt", "out0.txt", "out1.txt", "out2.txt"]);
    assert_eq!(files[0].1, "a\nb\n");
}

#[test]
fn an_open_socket_is_left_exactly_as_before() {
    // sockets live in a registry keyed by number handles, not in the values
    let src = r#"l = tcp_listen("127.0.0.1:0")
keep = [{"sock": l}]
println(sock_addr(l) != "")
"#;
    let (out, code, _) = same(src);
    assert_eq!(out, "true");
    assert_eq!(code, 0);
}

#[test]
fn errors_and_exit_are_unchanged() {
    let (out, code, _) = same("xs = [[1], [2]]\nprintln(len(xs))\nprintln(undefined_name)\n");
    assert!(out.starts_with("2\n"), "{out}");
    assert_ne!(code, 0);
    let (out, code, _) = same("xs = [{\"a\": 1}]\nprintln(1)\nexit(3)\nprintln(2)\n");
    assert_eq!(out, "1");
    assert_eq!(code, 3);
    let (out, code, _) = same("try {\n  throw \"boom\"\n} catch e {\n  println(e)\n}\nd = {\"k\": [1, 2]}\n");
    assert_eq!(out, "boom");
    assert_eq!(code, 0);
}

#[test]
fn spawned_tasks_finish_the_same() {
    let src = r#"fn work(n) {
  t = 0
  for i in range(n) {
    t = t + i
  }
  return t
}
fs = []
for k in range(4) {
  push(fs, async_spawn(work, 1000))
}
total = 0
for f in fs {
  total = total + async_await(f)
}
println(total)
"#;
    let (out, code, _) = same(src);
    assert_eq!(out, "1998000");
    assert_eq!(code, 0);
}
