//! `overlay_*` builtins: drawing on the in-memory canvas (headless) and, on Windows, a real layered window that
//! is moved far off-screen so a test run never flashes anything on the desktop.
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str, headless: bool) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "killer_ov_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file: PathBuf = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_killer"));
    c.arg("run").arg(&file);
    if headless {
        c.env("KILLER_GUI_HEADLESS", "1");
    } else {
        c.env_remove("KILLER_GUI_HEADLESS");
    }
    let out = c.output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

#[test]
fn drawing_reads_back_on_the_headless_canvas() {
    let src = r#"overlay_open(0, 0, 40, 20)
println(overlay_size())
overlay_rect(5, 5, 10, 10, 0xFF336699)
println(overlay_pixel(6, 6) == 0xFF336699, overlay_pixel(0, 0), overlay_pixel(99, 99))
overlay_clear()
println(overlay_pixel(6, 6))
overlay_rect(0, 0, 40, 20, 0x80FF0000, 6)
a = overlay_pixel(20, 10)
println(floor(a / 16777216))
println(overlay_present())
println(overlay_close(), overlay_close())
"#;
    let (ok, out, err) = run(src, true);
    assert!(ok, "{err}");
    assert_eq!(out, "[40, 20]\ntrue 0 0\n0\n128\ntrue\ntrue false\n");
}

#[test]
fn snapshot_and_restore_bring_back_a_static_layer() {
    let src = r#"overlay_open(0, 0, 20, 10)
try { overlay_restore() } catch e { println(e) }
overlay_rect(0, 0, 20, 10, 0xFF112233)
overlay_snapshot()
overlay_clear()
overlay_rect(2, 2, 4, 4, 0xFFFFFFFF)
overlay_restore()
println(overlay_pixel(3, 3) == 0xFF112233, overlay_pixel(15, 5) == 0xFF112233)
overlay_clear()
overlay_snapshot()
overlay_rect(0, 0, 20, 10, 0xFF00FF00)
overlay_restore()
println(overlay_pixel(3, 3))
"#;
    let (ok, out, err) = run(src, true);
    assert!(ok, "{err}");
    assert!(out.contains("call overlay_snapshot() first"), "{out}");
    assert!(out.contains("true true\n0\n"), "{out}");
}

#[test]
fn calls_before_open_and_bad_arguments_fail_clearly() {
    let src = r#"try { overlay_clear() } catch e { println(e) }
try { overlay_open(0, 0, 0, 10) } catch e { println(e) }
try { overlay_open("a", 0, 10, 10) } catch e { println(e) }
overlay_open(0, 0, 10, 10)
try { overlay_text(0, 0, 10, 10, 5, 12, 0xFFFFFFFF) } catch e { println(e) }
try { overlay_rect(0, 0, 10, 10) } catch e { println(e) }
"#;
    let (ok, out, err) = run(src, true);
    assert!(ok, "{err}");
    assert!(out.contains("call overlay_open(x, y, w, h) first"), "{out}");
    assert!(out.contains("width and height must be 1..8192"), "{out}");
    assert!(out.contains("x must be a number"), "{out}");
    assert!(out.contains("text must be a string"), "{out}");
    assert!(out.contains("color must be a number"), "{out}");
}

#[cfg(windows)]
#[test]
fn a_real_layered_window_presents_and_closes() {
    // 16x16 at (-32000, -32000): a real window that nobody can see.
    let src = r#"overlay_open(-32000, -32000, 16, 16)
overlay_rect(0, 0, 16, 16, 0xFF00FF00)
overlay_text(0, 0, 16, 16, "A", 10, 0xFFFFFFFF)
println(overlay_present())
overlay_move(-32000, -31000)
println(overlay_present())
println(overlay_close())
"#;
    let (ok, out, err) = run(src, false);
    if !ok && err.contains("CreateWindowExW failed") {
        return; // no desktop in this session
    }
    assert!(ok, "{err}");
    assert_eq!(out, "true\ntrue\ntrue\n");
}
