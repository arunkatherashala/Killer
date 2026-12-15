//! `nova_*(...)` call forms do the work (they used to answer "use Killer (full)" and do nothing).
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run_in_fresh_dir(csv: &str, src: &str) -> (bool, String, String) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "killer_nova_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("in.csv"), csv).unwrap();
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
fn call_forms_convert_and_read_data() {
    let src = r#"println(nova_write("in.csv", "t.kore"))
println(nova_read_col("t.kore", "score"))
println(nova_to_csv("t.kore", "back.csv"))
println(file_read("back.csv"))
println(nova_to_parquet("t.kore", "t.parquet"))
println(parquet_read_columns("t.parquet")["name"])
println(nova_head("t.kore", "h.kore", 2))
println(nova_read_col("h.kore", "id"))
"#;
    let (ok, out, err) = run_in_fresh_dir("id,name,score\n1,ann,1.5\n2,bob,2.5\n3,cy,3.5\n", src);
    assert!(ok, "{err}\n{out}");
    assert_eq!(
        out,
        "true\n[1.5, 2.5, 3.5]\ntrue\nid,name,score\n1,ann,1.5\n2,bob,2.5\n3,cy,3.5\n\ntrue\n[ann, bob, cy]\nnova_head: 2 rows -> h.kore\ntrue\n[1, 2]\n"
    );
}

#[test]
fn nova_builtins_respect_the_file_capabilities() {
    use killer_native::security::{CapabilityScopeGuard, CapabilitySet};
    use killer_native::value::Value;
    let _caps = CapabilityScopeGuard::install(CapabilitySet::restricted());
    let args = [Value::Str("a.csv".into()), Value::Str("b.kore".into())];
    for name in ["nova_write", "nova_info", "nova_to_parquet", "nova_head"] {
        let denied = killer_native::nova::dispatch(name, &args).map(|r| r.is_err());
        assert_eq!(denied, Some(true), "{name}");
    }
    assert!(killer_native::nova::dispatch("nova_nope", &args).is_none());
}

#[test]
fn a_bad_call_is_an_error_not_a_stub_string() {
    let (ok, out, err) = run_in_fresh_dir("a\n1\n", "nova_write(\"missing.csv\", \"x.kore\")\n");
    assert!(!ok, "{out}");
    assert!(
        !err.contains("use Killer (full)") && !out.contains("use Killer (full)"),
        "{err}"
    );
}
