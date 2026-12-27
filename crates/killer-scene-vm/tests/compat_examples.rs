//! Compatibility gate: every existing example must give exactly the plan that
//! the crates gave when they were imported (before any language change).
//! The digests below were recorded from the unmodified crates. If one changes,
//! an existing `.killer` file changed meaning: fix the VM, do not edit the digest.

use killer_vm::{run_killer_script_in, MoviePlan};
use std::fmt::Write;
use std::path::PathBuf;

const GOLDEN: &[(&str, u64)] = &[
    ("fruit_heroes.killer", 0xcaabf994adb3e62e),
    ("fruit_wars2.killer", 0x706738b4f9f7aad0),
    ("fruit_wars_battle10s.killer", 0x9d25972578a64219),
    ("fruit_wars_ep01.killer", 0xadba11047975d40c),
    ("grape2_benchmark.killer", 0x4f05340c6bcd2f4d),
    ("watermelon_hero.killer", 0x37916084b5b13d4d),
];

fn examples_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("content/examples")
}

/// Canonical text of a plan. Fields are listed one by one (hash maps sorted), so
/// a new plan field with a neutral default does not disturb the digest.
fn canonical(p: &MoviePlan) -> String {
    let mut s = String::new();
    let w = &mut s;
    write!(w, "{:?}|{:?}|{:?}|{:?}|", p.title, p.environment, p.hero, p.segments).unwrap();
    write!(w, "{:?}|{}|{:?}|{:?}|", p.output_dir, p.frames, p.poster, p.posters).unwrap();
    write!(w, "{:?}|{:?}|{:?}|{:?}|", p.vfx, p.gravity, p.debris, p.cloths).unwrap();
    write!(w, "{:?}|{:?}|{:?}|", p.camera_path, p.shakes, p.composite).unwrap();
    write!(w, "{:?}|{:?}|", p.lens_mm, p.aperture).unwrap();
    for c in &p.characters {
        write!(w, "{:?}|{:?}|{:?}|{:?}|", c.name, c.node, c.rig, c.expression).unwrap();
        let mut weights: Vec<_> = c.facial.weights.iter().collect();
        weights.sort_by(|a, b| a.0.cmp(b.0));
        write!(w, "{weights:?}|{:?}|{:?}|{:?}|", c.facial.gaze, c.state_machine, c.config).unwrap();
        let mut clips: Vec<_> = c.clips.iter().collect();
        clips.sort_by(|a, b| a.0.cmp(b.0));
        write!(w, "{clips:?}|").unwrap();
    }
    // The built scene covers the environment, every character node and VFX.
    write!(w, "{:?}", p.build_scene()).unwrap();
    s
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

#[test]
fn every_example_gives_the_recorded_plan() {
    let mut found: Vec<String> = std::fs::read_dir(examples_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".killer"))
        .collect();
    found.sort();
    let mut wrong = Vec::new();
    for (name, want) in GOLDEN {
        assert!(found.iter().any(|f| f == name), "missing example {name}");
        let src = std::fs::read_to_string(examples_dir().join(name)).unwrap();
        let plan = run_killer_script_in(&src, &examples_dir()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let got = fnv1a(&canonical(&plan));
        if got != *want {
            wrong.push(format!("(\"{name}\", 0x{got:016x})"));
        }
    }
    assert!(wrong.is_empty(), "plans changed:\n{}", wrong.join(",\n"));
}
