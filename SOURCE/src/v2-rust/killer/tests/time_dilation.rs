//! examples/time_dilation.killer: the clock-rate numbers it prints are checked two ways, both in Killer.
//!
//! 1. Against the textbook GPS figures: about -7.2 us/day from speed, +45.7 us/day from gravity, +38.5 us/day net.
//! 2. Against a second, independent Killer calculation that uses the first-order (weak-field) formulas
//!    -v^2/(2c^2) and GM/c^2 * (1/R - 1/r) instead of the exact square roots the example uses. For Earth orbits the
//!    two agree to well under 0.05 us/day, so a mistake in either formula shows up here.
mod common;
use std::process::{Command, Stdio};
use std::time::Duration;

fn run_example() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/time_dilation.killer");
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start killer");
    let out = common::proc::wait_output(child, Duration::from_secs(60));
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn gps_and_iss_clock_rates_match_an_independent_calculation() {
    let out = run_example();
    for line in [
        "GPS satellite: speed 3873 m/s, altitude 20200 km",
        "  from speed:   -7.21 us/day",
        "  from gravity: 45.72 us/day",
        "  net:          38.51 us/day",
        "ISS: speed 7668 m/s, altitude 408 km",
        "  from speed:   -28.26 us/day",
        "  from gravity: 3.62 us/day",
        "  net:          -24.64 us/day",
    ] {
        assert!(out.contains(line), "missing {:?} in:\n{}", line, out);
    }
}

#[test]
fn mars_and_black_hole_clocks_match_an_independent_calculation() {
    let out = run_example();
    assert!(
        out.contains("Clock on the surface of Mars vs a clock on the surface of Earth (gravity only):\n  48 us/day"),
        "{}",
        out
    );
    assert!(out.contains("horizon radius 29.54 km"), "{}", out);
    assert!(
        out.contains("hovering at 2 x horizon: 1 hour there = 1.414 hours far away"),
        "{}",
        out
    );
    assert!(
        out.contains("hovering at 1.0001 x horizon: 1 hour there = 100.005 hours far away"),
        "{}",
        out
    );
}

#[test]
fn your_own_speed_and_altitude_from_the_command_line() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/time_dilation.killer");
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg(&path)
        .args(["3873.4", "20200"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start killer");
    let out = common::proc::wait_output(child, Duration::from_secs(60));
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert!(
        text.contains("Your clock: speed 3873 m/s, altitude 20200 km\n  from speed:   -7.21 us/day"),
        "{}",
        text
    );
    assert!(text.contains("  net:          38.51 us/day"), "{}", text);
}

#[test]
fn near_light_speed_the_traveller_ages_less() {
    let out = run_example();
    assert!(
        out.contains("v = 0.9 c: traveller ages 159.21 days (gamma 2.294)"),
        "{}",
        out
    );
    assert!(
        out.contains("v = 0.999 c: traveller ages 16.33 days (gamma 22.366)"),
        "{}",
        out
    );
}

/// Run a Killer program given as text and return its stdout.
fn run_source(src: &str) -> String {
    let path = std::env::temp_dir().join(format!("killer_td_{}.killer", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start killer");
    let out = common::proc::wait_output(child, Duration::from_secs(60));
    let _ = std::fs::remove_file(&path);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

/// The three numbers after "from speed:", "from gravity:" and "net:" in the example's block for `name`.
fn block_numbers(out: &str, name: &str) -> Vec<f64> {
    let start = out.find(name).unwrap_or_else(|| panic!("no {:?} in:\n{}", name, out));
    out[start..]
        .lines()
        .skip(1)
        .take(3)
        .map(|line| {
            let v = line.split(':').nth(1).unwrap().trim().trim_end_matches(" us/day");
            v.parse::<f64>().unwrap()
        })
        .collect()
}

/// The same orbits computed in Killer with the first-order formulas instead of the exact square roots.
const WEAK_FIELD: &str = r#"C = 299792458.0
MU = 6.67430e-11 * 5.9722e24
R = 6371000.0
for h in [408000.0, 20200000.0] {
  r = R + h
  v = sqrt(MU / r)
  sr = -(v * v) / (2.0 * C * C) * 86400.0 * 1000000.0
  gr = MU / (C * C) * (1.0 / R - 1.0 / r) * 86400.0 * 1000000.0
  println(str(sr) + " " + str(gr) + " " + str(sr + gr))
}
"#;

#[test]
fn exact_formulas_agree_with_an_independent_weak_field_calculation_in_killer() {
    let weak = run_source(WEAK_FIELD);
    let rows: Vec<Vec<f64>> = weak
        .lines()
        .map(|l| l.split_whitespace().map(|x| x.parse::<f64>().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), 2, "{}", weak);
    let exact = run_example();
    for (name, row) in [("ISS:", &rows[0]), ("GPS satellite:", &rows[1])] {
        let e = block_numbers(&exact, name);
        assert_eq!(e.len(), 3, "{}", exact);
        for (what, (a, b)) in ["speed", "gravity", "net"].iter().zip(e.iter().zip(row.iter())) {
            assert!(
                (a - b).abs() < 0.05,
                "{} {}: exact {} vs weak-field {}",
                name,
                what,
                a,
                b
            );
        }
    }
}
