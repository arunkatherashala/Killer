//! Integers beyond 2^53 survive the data layers as exact big integers instead of being rounded to a double or turned
//! into text.
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> (bool, String, String) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "killer_int_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.killer"), src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(dir.join("t.killer"))
        .current_dir(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

#[test]
fn parquet_round_trips_64_bit_integers_exactly() {
    let src = r#"big = 9007199254740993n
top = 9223372036854775807n
low = -9223372036854775808n
parquet_write("t.parquet", {"id": [1, big, top, low, null], "small": [1, 2, 3, 4, 5]})
c = parquet_read_columns("t.parquet")
assert_eq(c["id"][0], 1)
assert_eq(type(c["id"][0]), "number")
assert_eq(c["id"][1], big)
assert_eq(type(c["id"][1]), "bigint")
assert_eq(c["id"][2], top)
assert_eq(c["id"][3], low)
assert_eq(c["id"][4], null)
assert_eq(str(c["id"][1]), "9007199254740993")
assert_eq(str(c["id"][3]), "-9223372036854775808")
assert_eq(type(c["small"][3]), "number")
println(parquet_schema("t.parquet")[0]["type"])
rows = parquet_read("t.parquet")
assert_eq(rows[1]["id"] + 1n, 9007199254740994n)
println("ok")
"#;
    let (ok, out, err) = run(src);
    assert!(ok, "{err}\n{out}");
    assert_eq!(out, "int64\nok\n");
}

#[test]
fn an_integer_beyond_64_bits_is_refused_not_rounded() {
    let (ok, out, err) = run("parquet_write(\"t.parquet\", {\"id\": [1, 170141183460469231731687303715884105727n]})\n");
    assert!(!ok, "{out}");
    assert!(err.contains("beyond 64 bits (row 2)"), "{err}");
}

#[test]
fn small_integers_and_fractions_are_plain_numbers_as_before() {
    let src = r#"parquet_write("s.parquet", {"x": [1, 2.5, 3]})
c = parquet_read_columns("s.parquet")
assert_eq(c["x"], [1, 2.5, 3])
parquet_write("w.parquet", {"x": [1, 9007199254740992, 3]})
assert_eq(type(parquet_read_columns("w.parquet")["x"][1]), "number")
println("ok")
"#;
    let (ok, out, err) = run(src);
    assert!(ok, "{err}\n{out}");
    assert_eq!(out, "ok\n");
}
