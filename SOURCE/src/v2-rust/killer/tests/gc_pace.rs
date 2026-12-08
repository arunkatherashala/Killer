//! The cycle collector's pace (#91: the next collection waits for twice as many new containers as
//! are live; `KILLER_NO_GC_PACE=1` restores once as many). Collection timing is not observable from
//! a program, so every program must print the same with and without the switch (and with
//! `KILLER_NO_IC=1`), and cyclic garbage must still be collected while a program runs.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_with(src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_gcp_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path).arg("--run");
    for k in ["KILLER_NO_GC_PACE", "KILLER_NO_IC"] {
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
    text.replace("\r\n", "\n").trim().to_string()
}

fn same(src: &str) -> String {
    let fast = run_with(src, &[]);
    for env in [&[("KILLER_NO_GC_PACE", "1")][..], &[("KILLER_NO_IC", "1")][..]] {
        assert_eq!(fast, run_with(src, env), "output differs with {env:?} for:\n{src}");
    }
    fast
}

#[test]
fn cyclic_garbage_is_still_collected_while_running() {
    // 300k self-referencing lists, none kept: the registry must stay far below that
    let src = r#"for i in range(300000) {
  a = [i]
  push(a, a)
}
s = gc_stats()
println(s["tracked_arrays"] < 150000)
"#;
    assert_eq!(same(src), "true");
}

#[test]
fn cycles_among_live_data_and_objects() {
    let src = r#"class Node {
  fn init(v) {
    this.v = v
    this.peer = null
  }
}
keep = []
t = 0
for i in range(120000) {
  a = new Node(i)
  b = new Node(i + 1)
  a.peer = b
  b.peer = a
  if i % 1000 == 0 {
    push(keep, a)
  }
  d = {"self": null, "n": i}
  d["self"] = d
  t = t + d["self"]["n"] % 3
}
s = 0
for k in keep {
  s = s + k.peer.v - k.v
}
println(len(keep), s, t)
"#;
    assert_eq!(same(src), "120 120 120000");
}
