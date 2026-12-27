//! Tests that moved here from killer-core together with the content they check
//! (sets, bodies, clips, effects). Names and assertions are the same.

use killer_core::animation::*;
use killer_core::framework::CharacterConfig;
use killer_core::math::Vec3;
use killer_core::validate::validate_scene;
use killer_core::vfx::{simulate, Particle};
use killer_vm::backdrop_scene;
use killer_vm::content::*;

const PRESETS: [&str; 6] =
    ["solar_sword", "void_portal", "lightning", "energy_shield", "shockwave", "energy_beam"];

fn track(node: &str, keys: Vec<Key>) -> Track {
    Track { node: node.to_string(), keys }
}

#[test]
fn library_has_hero_clips() {
    for name in ["idle", "jump", "flying_kick", "spin", "superhero_landing", "dance"] {
        assert!(find_clip(name).is_some(), "{name}");
    }
    assert!(find_clip("flying kick").is_some());
    assert!(find_clip("nope").is_none());
}

#[test]
fn jump_peaks_in_middle() {
    let clip = find_clip("jump").unwrap();
    let body = clip.tracks.iter().find(|t| t.node == "Body").unwrap();
    let (start, _, _) = body.sample(0.0);
    let (mid, _, _) = body.sample(0.55);
    assert!(mid.y > start.y + 1.0);
}

#[test]
fn scale_keys_grow_energy_effects() {
    let clip = Clip {
        name: "burst".into(),
        duration: 1.0,
        tracks: vec![track("Body", vec![
            Key::scale_key(0.0, 0.01, 0.01, 0.01),
            Key::scale_key(1.0, 3.0, 3.0, 3.0),
        ])],
    };
    let mut hero = watermelon_superhero();
    let rest = capture_rest(&hero);
    let rest_scale = hero.find("Body").unwrap().transform.scale;
    clip.apply(&mut hero, &rest, 1.0);
    let grown = hero.find("Body").unwrap().transform.scale;
    assert!(grown.x > rest_scale.x * 2.9);
}

#[test]
fn state_machine_transitions_and_no_pops() {
    let mut sm = StateMachine::default();
    assert!(!sm.transition(AnimState::Fall), "idle->fall must be rejected");
    assert!(sm.transition(AnimState::Walk));
    assert!(sm.transition(AnimState::Jump));
    assert!(!sm.transition(AnimState::Walk), "jump->walk must be rejected");
    assert!(sm.transition(AnimState::Fall));
    assert!(sm.transition(AnimState::Land));
    assert!(sm.transition(AnimState::Idle));
    for name in ["idle","walk","run","jump","fall","land","attack","defend"] {
        assert!(find_clip(name).is_some(), "{name} clip");
        assert!(AnimState::from_name(name).is_some());
    }
    // Crossfade: Body position moves smoothly, no pop steps.
    let mut hero = watermelon_superhero();
    let rest = capture_rest(&hero);
    let mut sm = StateMachine::default();
    sm.update(0.9);
    assert!(sm.transition(AnimState::Attack));
    let mut prev: Option<Vec3> = None;
    for _ in 0..30 {
        sm.update(1.0 / 60.0);
        sm.apply(&mut hero, &rest, &|n| find_clip(n));
        let pos = hero.find("Body").unwrap().transform.position;
        if let Some(p) = prev {
            assert!((pos - p).length() < 0.12, "pop: {p:?} -> {pos:?}");
        }
        prev = Some(pos);
    }
}

#[test]
fn foot_slide_metric_distinguishes_planted_from_skating() {
    let hero = watermelon_superhero();
    let rest = capture_rest(&hero);
    // Planted: foot node held still while body idles.
    let planted = Clip { name: "planted".into(), duration: 1.0, tracks: vec![
        track("LeftLeg", vec![Key::rot(0.0,0.0,0.0,0.0), Key::rot(1.0,0.0,0.0,0.0)])] };
    // Skating: leg swings fast at ground level.
    let skating = Clip { name: "skating".into(), duration: 1.0, tracks: vec![
        track("LeftLeg", vec![Key::rot(0.0,-0.8,0.0,0.0), Key::rot(0.5,0.8,0.0,0.0), Key::rot(1.0,-0.8,0.0,0.0)])] };
    let a = foot_slide_metric(&planted, &hero, &rest, "Shoe");
    let b = foot_slide_metric(&skating, &hero, &rest, "Shoe");
    assert!(a < 0.01, "planted slide {a}");
    assert!(b > 0.5, "skating slide {b}");
    assert!(foot_slide_metric(&planted, &hero, &rest, "Nope").is_nan());
}

#[test]
fn apply_poses_hero() {
    let mut hero = watermelon_superhero();
    let rest = capture_rest(&hero);
    let rest_y = hero.find("Body").unwrap().transform.position.y;
    find_clip("jump").unwrap().apply(&mut hero, &rest, 0.55);
    assert!(hero.find("Body").unwrap().transform.position.y > rest_y + 1.0);
}

#[test]
fn hero_has_named_parts() {
    let hero = watermelon_superhero();
    for name in ["Body", "Cape", "LeftArm", "RightArm", "LeftLeg", "RightLeg", "Badge"] {
        assert!(hero.find(name).is_some(), "missing {name}");
    }
    assert!(hero.count_nodes() > 25);
}

#[test]
fn dark_castle_has_battlefield() {
    let scene = backdrop_scene("dark_castle");
    for name in ["DarkCastle", "Keep", "LeftTower", "RightTower", "BrokenTower",
                 "BattlePlatform", "MagicRing", "Moon", "Lightning0", "StormCloud0"] {
        assert!(scene.root.find(name).is_some(), "{name}");
    }
    assert!(scene.root.count_nodes() > 80);
}

#[test]
fn scene_find_and_count() {
    let scene = backdrop_scene("magic_forest");
    assert!(scene.root.find("Ground").is_some());
    assert!(scene.root.find("Tree0").is_some());
    assert!(scene.root.count_nodes() > 30);
}

#[test]
fn framework_builds_kings_from_config_only() {
    for (body, crown, weapon) in [("apple","gold","solar_blade"), ("dragon","horned","void_staff")] {
        let cfg = CharacterConfig { body: body.into(), crown: crown.into(),
            weapon: weapon.into(), ..Default::default() };
        let (node, rig) = character(&cfg).unwrap();
        assert!(rig.is_humanoid());
        for part in ["Body","LeftEye","RightIris","Mouth","Crown","ChestArmor",
                     "LeftPauldron","Weapon","Cape","Aura","LeftBoot"] {
            assert!(node.find(part).is_some(), "{body} missing {part}");
        }
        let report = validate_scene(&node);
        assert_eq!(report.degenerate_faces, 0, "{body}");
        assert_eq!(report.non_manifold_edges, 0, "{body}");
        assert_eq!(report.uv_errors, 0, "{body}");
        assert!(report.faces > 10_000 && report.faces < 120_000, "{body} faces {}", report.faces);
    }
    let bad = CharacterConfig { body: "banana".into(), ..Default::default() };
    assert!(character(&bad).is_err());
    let cluster = CharacterConfig { body: "cluster".into(), ..Default::default() };
    assert!(character(&cluster).is_err());
}

#[test]
fn standard_clips_walk_slide_low() {
    let cfg = CharacterConfig::default();
    let (node, _) = character(&cfg).unwrap();
    let rest = capture_rest(&node);
    let clips = standard_clips().unwrap();
    for name in ["idle","poster","walk","run","jump","attack","defend"] {
        assert!(clips.contains_key(name), "{name}");
    }
    let walk = &clips["walk"];
    let l = foot_slide_metric(walk, &node, &rest, "LeftFoot");
    let r = foot_slide_metric(walk, &node, &rest, "RightFoot");
    assert!(l < 0.35 && r < 0.35, "walk slide l={l} r={r}");
}

#[test]
fn vfx_deterministic_and_lifecycle() {
    for preset in PRESETS {
        let e = emitter(preset).unwrap();
        let a = simulate(e, 42, 0.8, Vec3::new(0.0, 1.5, 0.0));
        let b = simulate(e, 42, 0.8, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!(a, b, "{preset} must be deterministic");
        assert!(!a.is_empty(), "{preset} alive at 0.8s");
        assert!(a.iter().all(|p| p.pos.y >= 0.02), "{preset} floor collision");
        assert!(a.iter().all(|p| p.life > 0.0 && p.life <= 1.0));
        let c = simulate(e, 43, 0.8, Vec3::new(0.0, 1.5, 0.0));
        assert_ne!(a, c, "{preset} seed changes particles");
        let late = simulate(e, 42, 30.0, Vec3::new(0.0, 1.5, 0.0));
        assert!(late.is_empty(), "{preset} expires");
        let node = effect_node(preset, 7, 0.8, Vec3::new(0.0, 1.5, 0.0)).unwrap();
        assert!(node.count_nodes() > 20, "{preset} node");
    }
    assert!(emitter("nope").is_err());
    assert!(effect_node("nope", 1, 0.5, Vec3::ZERO).is_err());
}

#[test]
fn vfx_gravity_and_motion() {
    let e = emitter("shockwave").unwrap();
    let early = simulate(e, 9, 0.25, Vec3::ZERO);
    let later = simulate(e, 9, 0.9, Vec3::ZERO);
    let spread = |ps: &[Particle]| ps.iter()
        .map(|p| (p.pos.x * p.pos.x + p.pos.z * p.pos.z).sqrt())
        .fold(0.0f32, f32::max);
    assert!(spread(&later) > spread(&early), "shockwave expands");
}
