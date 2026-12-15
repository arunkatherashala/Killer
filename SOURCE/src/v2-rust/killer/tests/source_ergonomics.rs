//! Source-text ergonomics found while writing a real project: a UTF-8 byte-order mark, one-line blocks after a
//! `;`, and compile-time "did you mean" for unknown functions.
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_src_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_file(dir: &std::path::Path, name: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(dir.join(name))
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

fn run(src: &str) -> (bool, String, String) {
    let dir = fresh_dir();
    std::fs::write(dir.join("t.killer"), src).unwrap();
    let result = run_file(&dir, "t.killer");
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[test]
fn a_byte_order_mark_is_not_source_text() {
    let dir = fresh_dir();
    std::fs::write(dir.join("lib.killer"), "\u{feff}fn twice(x) {\n  return x * 2\n}\n").unwrap();
    std::fs::write(
        dir.join("main.killer"),
        "\u{feff}import \"lib.killer\"\nprintln(twice(21))\n",
    )
    .unwrap();
    let (ok, out, err) = run_file(&dir, "main.killer");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}");
    assert_eq!(out, "42\n");
}

#[test]
fn one_line_blocks_after_a_semicolon() {
    let src = r#"i = 0
while true { i = i + 1; if i > 3 { break } }
println(i)
n = 0
for k in [1, 2, 3, 4, 5, 6] { n = n + 1; if k == 2 { continue }; if k > 4 { break } }
println(n)
fn f(x) { if x > 1 { return "big" }; return "small" }
println(f(5), f(0))
s = "a;b"
if s == "a;b" { t = "kept"; println(t) }
"#;
    let (ok, out, err) = run(src);
    assert!(ok, "{err}");
    assert_eq!(out, "4\n5\nbig small\nkept\n");
}

#[test]
fn unknown_functions_suggest_a_close_name() {
    let (ok, _, err) = run("fn helper_one() { return 1 }\nprintln(helper_on())\n");
    assert!(!ok);
    assert!(
        err.contains("unknown function `helper_on` -- did you mean `helper_one`?"),
        "{err}"
    );

    let (ok, _, err) = run("println(now_ms())\n");
    assert!(!ok);
    assert!(err.contains("did you mean `time_ms`?"), "{err}");

    let (ok, _, err) = run("println(zzzzqqqq())\n");
    assert!(!ok);
    assert!(
        err.contains("unknown function `zzzzqqqq`") && !err.contains("did you mean"),
        "{err}"
    );
}
