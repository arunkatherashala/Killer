//! P5: rigs, IK, weights, poses and cycles in Killer text.

use killer_core::skeleton::{Solver, Weights};
use killer_core::timeline::{Ease, Property, Target, TrackId};
use killer_vm::rigging::{cycle, cycle_kinds, cycle_settings};
use killer_vm::{content, run_killer_stage};

const ARM: &str = r#"
let hero = studio.group("Hero", at = [1, 0, 0])
let coat = studio.object("Coat", parent = hero, shape = "cube", at = [0, 0.5, 0])
let far = studio.group("Reach", parent = hero, at = [0, 1, 1])
rig "Arm" {
  root hero
  bone "Upper", tail = [0, 1, 0], radius = 0.1
  bone "Lower", parent = "Upper", at = [0, 1, 0], tail = [0, 1, 0], radius = [0.1, 0.05], limit = [[-150, 0, 0], [0, 0, 0]]
  bone "Hand", parent = "Lower", at = [0, 1, 0], rotate = [0, 90, 0]
  ik "Hand", bone = "Hand", target = far, blend = 0.5, turn
  ik "Eyes", bone = "Hand", solver = "look_at", aim = [0, 1, 0]
  body "Skin", color = "red", segments = 8, dual
  weights coat {
    vertex "Upper", 1, count = 12
    vertex "Upper", 0.25, "Lower", 0.75, count = 11
    vertex "Hand", 1
  }
  pose "Wave" {
    turn "Upper", [0, 0, 90]
    move "Upper", [0, 0.5, 0]
    turn "Hand", [0, 0, 0, 1]
  }
}
clip "Hello" {
  pose 0, "Arm", "Rest", ease_out
  pose 1, "Arm", "Wave"
  track visible of far { key 0, true }
}
"#;

#[test]
fn a_rig_makes_its_nodes_and_poses_become_keys() {
    let s = run_killer_stage(ARM).unwrap();
    let r = &s.rigs["Arm"];
    let hand = s.nodes.iter().find(|n| n.id == r.bones[2].node).unwrap();
    assert_eq!((hand.name.as_str(), hand.parent), ("Hand", Some(r.bones[1].node)));
    assert_eq!((r.root, r.iks[0].solver, r.iks[1].solver), (1, Solver::TwoBone, Solver::LookAt));
    // The look-at target was made one step along the aim.
    let eyes = s.nodes.iter().find(|n| n.id == r.iks[1].target).unwrap();
    assert_eq!((eyes.name.as_str(), eyes.position), ("Eyes target", [0.0, 3.0, 0.0]));
    // The coat knows where it hung at rest.
    let coat = &r.skins[&2];
    assert_eq!(coat.bind.at, [0.0, 0.5, 0.0]);
    assert!(matches!(&coat.weights, Weights::Stored(v) if v.len() == 24 && v[12].weights[..2] == [0.25, 0.75]));
    assert_eq!(s.capsules.values().next().unwrap().parts.len(), 2);

    let clip = &s.timeline.clips["Hello"];
    let track =
        |bone: usize, property| clip.tracks.get(&TrackId { target: Target::Node(r.bones[bone].node), property });
    let turn = track(0, Property::Rotation).unwrap();
    assert_eq!((turn[0].value, turn[0].ease, turn[1].time), ([0.0, 0.0, 0.0, 1.0], Ease::Out, 1.0));
    assert!((turn[1].value[2] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    assert_eq!(track(0, Property::Position).unwrap()[1].value, [0.0, 0.5, 0.0, 0.0]);
    assert!(track(1, Property::Rotation).is_none(), "no pose names this bone");
    assert_eq!(track(2, Property::Rotation).unwrap()[1].value, r.bones[2].rest.turn);
}

#[test]
fn written_rigs_run_to_equal_rigs() {
    let biped = content::text("rigs/biped.killer").unwrap();
    for text in [ARM, &biped] {
        let s = run_killer_stage(text).unwrap();
        let written = s.to_killer();
        let back = run_killer_stage(&written).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_killer(), written);
    }
}

#[test]
fn a_cycle_block_is_a_clip_made_by_a_killer_file() {
    let text = content::text("rigs/biped.killer").unwrap();
    let s = run_killer_stage(&(text + "\ncycle \"Go\" { rig \"Walker\"  kind \"walk\"\n stride 1  speed 2 }")).unwrap();
    let clip = &s.timeline.clips["Go"];
    assert_eq!(clip.seconds, 0.5);
    let r = &s.rigs["Walker"];
    assert_eq!(&cycle(r, "walk", &[("speed".into(), 2.0), ("stride".into(), 1.0)]).unwrap(), clip);
    assert_eq!(cycle_kinds(), ["jump", "run", "walk"]);
    assert_eq!(cycle_settings(r, "walk").unwrap()[0], ("stride".into(), 1.1));
}

/// Mistakes, with the line and a part of the message.
const MISTAKES: &[(&str, &str)] = &[
    ("rig \"A\" { }", "line 1: rig \"A\": a rig needs a bone"),
    ("rig \"A\" { bone \"a\" }\nrig \"A\" { bone \"a\" }", "line 2: rig \"A\" is defined twice"),
    ("rig \"A\" {\n bone \"a\"\n bone \"a\"\n}", "line 3: bone \"a\": there are two bones with this name"),
    ("rig \"A\" {\n bone \"arm\"\n bone \"b\", parent = \"amr\"\n}", "line 3: bone: parent: there is no bone \"amr\", did you mean 'arm'?"),
    ("rig \"A\" {\n bon \"a\"\n}", "line 2: 'bon' has no place in a rig, did you mean 'bone'?"),
    ("rig \"A\" {\n bone \"a\", tial = [0, 1, 0]\n}", "line 2: bone: unknown setting 'tial', did you mean 'tail'?"),
    ("rig \"A\" {\n bone \"a\", radius = \"x\"\n}", "line 2: bone: 'radius' must be a list of 2 numbers"),
    ("rig \"A\" {\n bone \"a\", limit = [1, 2, 3]\n}", "line 2: bone: 'limit' must be [[x, y, z], [x, y, z]]"),
    ("rig \"A\" {\n bone \"a\", limit = [[1, 0, 0], [0, 0, 0]]\n}", "line 2: bone \"a\": limit needs smallest <= largest"),
    ("rig \"A\" {\n root 7\n}", "line 2: root: 7 is not a node made before"),
    ("let g = studio.group(\"g\")\nrig \"A\" {\n bone \"a\"\n root g\n}", "line 4: root: it must be the first line"),
    ("rig \"A\" {\n bone \"a\", node = 9\n}", "line 2: bone: node 9 is not a node made before"),
    ("rig \"A\" {\n bone \"a\"\n ik \"i\"\n}", "line 3: ik: bone = \"...\" is missing"),
    ("rig \"A\" {\n bone \"a\"\n ik \"i\", bone = \"a\"\n}", "line 3: ik \"i\": its chain needs 2 bones above the end, there are 0"),
    ("rig \"A\" {\n bone \"a\"\n ik \"i\", bone = \"a\", solver = \"fabric\"\n}", "unknown solver \"fabric\", did you mean 'fabrik'?"),
    ("rig \"A\" {\n bone \"a\"\n ik \"i\", bone = \"a\", solver = \"look_at\", blend = 3\n}", "line 3: ik \"i\": blend must be within 0 and 1"),
    ("rig \"A\" {\n bone \"a\"\n ik \"i\", bone = \"a\", solver = \"look_at\", pole = 77\n}", "line 3: ik: pole 77 is not a node"),
    ("rig \"A\" {\n bone \"a\"\n body \"b\"\n}", "line 3: body: no bone made so far has a radius"),
    ("rig \"A\" {\n bone \"a\"\n weights 1\n}", "line 3: weights: expected an object made before"),
    (
        "let o = studio.object(\"o\", shape = \"cube\")\nrig \"A\" {\n bone \"a\"\n weights o\n}",
        "line 4: weights: object 1 is not below the root",
    ),
    (
        "let o = studio.object(\"o\", shape = \"cube\")\nrig \"A\" {\n bone \"a\"\n weights o, at = [0,0,0] {\n vertex \"a\", 0.4\n }\n}",
        "line 5: vertex: weights must be 0 or more and add up to 1",
    ),
    (
        "let o = studio.object(\"o\", shape = \"cube\")\nrig \"A\" {\n bone \"a\"\n weights o, at = [0,0,0], falloff = 99\n}",
        "line 4: weights of 1: falloff must be within",
    ),
    ("rig \"A\" {\n bone \"a\"\n pose \"p\" {\n turn \"b\", [0,0,0]\n }\n}", "line 4: turn: there is no bone \"b\""),
    ("rig \"A\" {\n bone \"a\"\n pose \"p\" {\n turn \"a\", 4\n }\n}", "line 4: turn: needs three angles in degrees"),
    ("rig \"A\" {\n bone \"a\"\n pose \"p\" {\n bend \"a\", [0,0,0]\n }\n}", "line 4: 'bend' has no place in a pose"),
    ("rig \"A\" {\n bone \"a\"\n pose \"Rest\" { }\n}", "line 3: pose: \"Rest\" is the rest pose"),
    ("rig \"A\" { bone \"a\" }\nclip \"c\" {\n pose 0, \"A\", \"wav\"\n}", "line 3: pose: rig \"A\" has no pose \"wav\""),
    ("clip \"c\" {\n pose 0, \"B\", \"Rest\"\n}", "line 2: pose: rig \"B\" does not exist"),
    ("clip \"c\" {\n pose \"B\"\n}", "line 2: pose: expected 'pose time"),
    ("cycle \"c\" {\n kind \"walk\"\n}", "line 1: cycle: rig \"...\" and kind \"...\" are needed"),
    ("rig \"A\" { bone \"a\" }\ncycle \"c\" {\n rig \"B\"\n}", "line 3: cycle: rig \"B\" does not exist"),
    ("rig \"A\" { bone \"a\" }\ncycle \"c\" { rig \"A\" \n kind \"wlak\" }", "unknown kind \"wlak\" (jump, run, walk), did you mean 'walk'?"),
    ("rig \"A\" { bone \"a\" }\ncycle \"c\" { rig \"A\" \n kind \"walk\" }", "line 2: cycle: the rig needs the IK chains"),
    ("studio.mesh(\"m\", shape = \"capsules\")", "line 1: mesh: capsules need parts"),
    ("studio.turn_key(\"m\", 0, [0,0,0])", "line 1: turn_key: only cycle files can use this"),
    ("studio.rig_node(\"A\", \"b\")", "line 1: rig_node: rig \"A\" does not exist"),
];

#[test]
fn mistakes_in_rigs_name_their_line() {
    for (text, want) in MISTAKES {
        let e = run_killer_stage(text).expect_err(text).0;
        assert!(e.contains(want), "{text}\n  gives {e:?}\n  wanted {want:?}");
    }
    let biped = content::text("rigs/biped.killer").unwrap();
    let e = run_killer_stage(&(biped + "\ncycle \"c\" { rig \"Walker\"  kind \"walk\"\n sped 2 }")).unwrap_err().0;
    assert!(e.contains("\"walk\" has no setting 'sped', did you mean 'speed'?"), "{e}");
}

#[test]
fn cut_and_shuffled_rigs_never_panic() {
    for (cut, _) in ARM.char_indices() {
        let _ = run_killer_stage(&ARM[..cut]);
    }
    let words: Vec<&str> = ARM.split_inclusive([' ', '\n']).collect();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    for _ in 0..3000 {
        let mut w = words.clone();
        for _ in 0..1 + next(4) {
            let (a, b) = (next(w.len()), next(w.len()));
            w.swap(a, b);
        }
        let _ = run_killer_stage(&w.concat());
    }
}

#[test]
fn words_of_rigs_can_still_be_variables() {
    let s = "let rig = 1\nlet bone = 2\nlet pose = 3\nlet cycle = 4\nlet weights = rig + bone\nstudio.group(\"g\", at = [rig, pose, weights + cycle])";
    assert_eq!(run_killer_stage(s).unwrap().nodes[0].position, [1.0, 3.0, 7.0]);
}
