//! `parquet_*` builtins and Nova's Parquet export: round trips through real files, and the error messages.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_pq_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_in(dir: &Path, src: &str) -> (bool, String, String) {
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

#[test]
fn columns_and_rows_round_trip_with_nulls() {
    let dir = fresh_dir();
    let src = r#"cols = {"id": [1, 2, 3], "score": [1.5, null, 3.25], "name": ["a", null, "c"], "ok": [true, false, null]}
println(parquet_write("t.parquet", cols))
println(parquet_schema("t.parquet"))
back = parquet_read_columns("t.parquet")
println(back["id"], back["score"], back["name"], back["ok"])
rows = parquet_read("t.parquet")
println(len(rows), rows[1]["name"] == null, rows[2]["name"])
println(parquet_write("rows.parquet", rows))
println(parquet_read_columns("rows.parquet")["score"])
"#;
    let (ok, out, err) = run_in(&dir, src);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}");
    assert_eq!(
        out,
        "3\n[{name: id, type: int64}, {name: score, type: double}, {name: name, type: string}, {name: ok, type: boolean}]\n\
         [1, 2, 3] [1.5, null, 3.25] [a, null, c] [true, false, null]\n3 true c\n3\n[1.5, null, 3.25]\n"
    );
}

#[test]
fn nova_exports_real_parquet() {
    let dir = fresh_dir();
    std::fs::write(dir.join("in.csv"), "id,name,score\n1,ann,1.5\n2,bob,2.5\n").unwrap();
    let src = r#""in.csv".to("in.kore")
"in.kore".to("out.parquet")
println(parquet_schema("out.parquet"))
println(parquet_read_columns("out.parquet")["score"])
"out.parquet".to("again.kore")
"again.kore".to("again.csv")
println(file_read("again.csv"))
"#;
    let (ok, out, err) = run_in(&dir, src);
    let magic = std::fs::read(dir.join("out.parquet")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}\n{out}");
    assert_eq!(&magic[..4], b"PAR1");
    assert!(out.contains("{name: score, type: double}"), "{out}");
    assert!(out.contains("[1.5, 2.5]"), "{out}");
    assert!(out.contains("id,name,score\n1,ann,1.5\n2,bob,2.5"), "{out}");
}

#[test]
fn errors_name_the_problem() {
    let dir = fresh_dir();
    std::fs::write(dir.join("junk.parquet"), "this is not a parquet file").unwrap();
    for (src, want) in [
        ("parquet_read(\"junk.parquet\")", "not a Parquet file"),
        ("parquet_read(\"missing.parquet\")", "cannot read"),
        (
            "parquet_write(\"x.parquet\", {\"a\": [1, \"two\"]})",
            "column `a` mixes types (row 2)",
        ),
        (
            "parquet_write(\"x.parquet\", {\"a\": [1, 2], \"b\": [1]})",
            "column `b` has 1 values, expected 2",
        ),
        (
            "parquet_write(\"x.parquet\", 5)",
            "dict of columns or an array of row dicts",
        ),
        ("parquet_write(\"x.parquet\")", "expects 2 argument"),
    ] {
        let (ok, _, err) = run_in(&dir, src);
        assert!(!ok, "{src}");
        assert!(err.contains(want), "{src}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
