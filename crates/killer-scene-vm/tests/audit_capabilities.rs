//! Executable evidence for docs/KILLER_AUDIT.md. Section "supported" tests prove what works;
//! section "missing" tests pin what does NOT exist today (they must fail on purpose, so that
//! adding a feature forces the audit to be updated).

use killer_vm::{run_killer_script, run_killer_stage};

/// Runs `body`, then reads `v` back through a stage node position.
fn value(body: &str) -> f32 {
    let src = format!("{body}\nstudio.group(\"probe\", at = [v, 0, 0])\n");
    let stage = run_killer_stage(&src).unwrap_or_else(|e| panic!("{body}: {e}"));
    stage.nodes.last().expect("probe node").position[0]
}
fn fails(src: &str) -> String {
    match run_killer_stage(src) {
        Ok(_) => panic!("expected an error for: {src}"),
        Err(e) => e.0,
    }
}

// ---------------------------------------------------------------- supported

#[test]
fn supported_arithmetic_and_math() {
    assert_eq!(value("let v = 2 + 3 * 4 - 1"), 13.0);
    assert_eq!(value("let v = 7 % 4"), 3.0);
    assert!((value("let v = sin(0) + cos(0) + sqrt(16) + abs(-2)") - 7.0).abs() < 1e-6);
}
#[test]
fn supported_lists_loops_conditions() {
    assert_eq!(value("let t = 0\nfor i in range(0, 5) { t = t + i }\nlet v = t"), 10.0);
    assert_eq!(value("let l = [4, 5, 6]\nlet v = l[2]"), 6.0);
    assert_eq!(value("let v = 1\nif 2 > 1 and 1 < 2 { v = 9 } else { v = 0 }"), 9.0);
}
#[test]
fn supported_named_arguments_and_nested_calls() {
    let s = run_killer_stage("let g = studio.group(\"A\", at = [1, 2, 3])\nstudio.group(\"B\", parent = g)").unwrap();
    assert_eq!(s.nodes.len(), 2);
    assert_eq!(s.nodes[1].parent, Some(s.nodes[0].id));
}
#[test]
fn supported_errors_name_the_line() {
    let e = fails("let a = 1\nlet b = nope + 1");
    assert!(e.starts_with("line 2:"), "{e}");
}
#[test]
fn supported_nesting_is_bounded() {
    let deep = format!("let v = {}1{}", "(".repeat(300), ")".repeat(300));
    assert!(fails(&deep).contains("levels deep"));
}
#[test]
fn supported_range_is_bounded() {
    assert!(fails("for i in range(0, 1000000000000) { let a = 1 }").contains("range is limited"));
}
#[test]
fn supported_stage_round_trips_to_text() {
    let a = run_killer_stage("let m = studio.material(\"M\", color = [1, 0, 0])\nstudio.object(\"O\", shape = \"cube\", size = 1, material = m)").unwrap();
    let b = run_killer_stage(&a.to_killer()).unwrap();
    assert_eq!(a, b);
}
#[test]
fn supported_scripts_are_deterministic() {
    let src = "let t = 0\nfor i in range(0, 50) { t = t + sin(i) }\nlet v = t";
    assert_eq!(value(src).to_bits(), value(src).to_bits());
}
#[test]
fn supported_full_script_needs_play_segments() {
    assert!(run_killer_script("let a = 1").is_err());
}

// ---------------------------------------------------------------- missing (pinned)

#[test]
fn missing_user_defined_functions() {
    assert!(!fails("fn f(x) { x }\nlet v = f(1)").is_empty());
}
#[test]
fn missing_while_loops() {
    assert!(!fails("let i = 0\nwhile i < 3 { i = i + 1 }").is_empty());
}
#[test]
fn missing_numeric_helpers_floor_min_max_pow() {
    for f in ["floor(1.5)", "min(1, 2)", "max(1, 2)", "pow(2, 3)"] {
        assert!(!fails(&format!("let v = {f}")).is_empty(), "{f}");
    }
}
#[test]
fn missing_list_length_and_append() {
    assert!(!fails("let l = [1]\nlet v = len(l)").is_empty());
    assert!(!fails("let l = [1]\nl.push(2)").is_empty());
}
#[test]
fn missing_structs_maps_and_try() {
    assert!(!fails("struct P { x }").is_empty());
    assert!(!fails("let m = {a: 1}").is_empty());
    assert!(!fails("try { let a = 1 } catch e { }").is_empty());
}
#[test]
fn missing_static_types() {
    // `let x: number = 1` is not accepted: there is no type checker, only run-time checks.
    assert!(!fails("let x: number = 1").is_empty());
    // A type error appears only when the line runs.
    assert!(fails("let a = \"s\" - 1").contains("bad operands"));
}
