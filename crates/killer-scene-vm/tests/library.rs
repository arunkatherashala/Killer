//! Colour names and material presets must stay what they were when they were
//! Rust code. The digests were recorded before the move to `.killer` files.

use killer_core::scene::{Color, Material};
use killer_vm::content;

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// All names, and one that does not exist.
#[rustfmt::skip]
const COLORS: &[&str] = &["green","dark_green","red","skin","white","black","gold","pink","orange","yellow","purple","blue","brown","grape","grape_dark","grape_light","leaf","melon","melon_dark","banana","banana_dark","strawberry","strawberry_dark","cream","ninja","glove","tongue","apple","apple_dark","apple_light","armor_red","armor_gold","solar","solar_core","cape_red","dragon","dragon_dark","dragon_pink","scale","scale_dark","void","void_core","dark_armor","dark_steel","cape_dark","stone","leather","iris_gold","iris_violet","no_such_colour"];
#[rustfmt::skip]
const PRESETS: &[&str] = &["grape_skin", "apple_skin", "dragon_skin", "melon_rind", "leaf", "cloth", "leather", "metal",
    "gold_metal", "eye_white", "iris", "cornea", "sunglass", "no_such_preset"];

/// Exact bits, also of numbers that print alike.
fn bits(m: &Material) -> Vec<u32> {
    let c = |c: Color| [c.r, c.g, c.b];
    let rest = [
        m.shininess, m.clearcoat, m.subsurface, m.roughness, m.metallic, m.specular, m.normal_strength, m.height, m.ao,
        m.variation, m.noise_scale, m.seed,
    ];
    c(m.color).into_iter().chain(c(m.emissive)).chain(rest).map(f32::to_bits).collect()
}

#[test]
fn d4_named_colours_are_unchanged() {
    let text: String = COLORS
        .iter()
        .map(|n| {
            let c = killer_vm::color_named(n);
            format!("{n} {:?}\n", [c.r, c.g, c.b].map(f32::to_bits))
        })
        .collect();
    assert_eq!(fnv1a(&text), 0xc29a222adf68b542, "{:#x}", fnv1a(&text));
}

#[test]
fn d4_material_presets_are_unchanged() {
    let text: String = PRESETS
        .iter()
        .map(|n| format!("{n} {:?}\n", bits(&content::surface(n, Color::rgb(0.21, 0.47, 0.83)).unwrap())))
        .collect();
    assert_eq!(fnv1a(&text), 0x5c7a389c05351773, "{:#x}", fnv1a(&text));
}

/// A content folder with other files, for a program of its own: files are read once per run.
fn in_folder(change: impl Fn(&std::path::Path), script: &str) -> String {
    in_folder_with("helper_that_runs_a_script", change, script)
}

fn in_folder_with(helper: &str, change: impl Fn(&std::path::Path), script: &str) -> String {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/killer");
    let name = format!("kore-library-{}-{:x}", std::process::id(), fnv1a(script));
    let folder = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&folder);
    copy(&source, &folder);
    change(&folder);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", helper, "--nocapture"])
        .env("KORE_STUDIO_KILLER", &folder)
        .env("KORE_TEST_SCRIPT", script)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&folder);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().map(|e| e.unwrap().path()) {
        let target = to.join(e.file_name().unwrap());
        if e.is_dir() {
            copy(&e, &target);
        } else {
            std::fs::copy(&e, &target).unwrap();
        }
    }
}

#[test]
#[ignore = "started by the tests of this file"]
fn helper_that_runs_a_script() {
    let Ok(script) = std::env::var("KORE_TEST_SCRIPT") else { return };
    match killer_vm::run_killer_stage(&script) {
        Ok(s) => println!("<<{}>>", s.to_killer()),
        Err(e) => println!("<<ERROR {}>>", e.0),
    }
}

const RED_BOX: &str = "studio.object(\"Box\", shape = \"cube\", color = \"red\")";

#[test]
fn d4_a_changed_colour_file_changes_the_result() {
    let write = |text: &'static str| {
        move |f: &std::path::Path| std::fs::write(f.join("libs/colors.killer"), text).unwrap()
    };
    let out = in_folder(write("studio.color(\"red\", [0.5, 0.25, 0])"), RED_BOX);
    assert!(out.contains("color = [0.5, 0.25, 0]"), "{out}");
    let out = in_folder(write("\nstudio.color(\"red\", 5)"), RED_BOX);
    assert!(out.contains("ERROR") && out.contains("libs/colors.killer, line 2: color \"red\": give a list"), "{out}");
    let out = in_folder(write("studio.color(\"red\", [1, 0, 0])\nstudio.color(\"red\", [1, 1, 0])"), RED_BOX);
    assert!(out.contains("\"red\" is there twice"), "{out}");
    let out = in_folder(write("studio.color(\"red\", shade(\"blue\", 0.5))"), RED_BOX);
    assert!(out.contains("uses names that it defines itself"), "{out}");
}

#[test]
#[ignore = "started by the tests of this file"]
fn helper_that_lists_the_libraries() {
    let show = |name: &str, r: Result<String, killer_vm::ScriptError>| match r {
        Ok(text) => println!("{name}: {text}"),
        Err(e) => println!("{name}: ERROR {}", e.0),
    };
    show("menu", content::primitives().map(|s| format!("{:?}", s.nodes.iter().map(|n| &n.name).collect::<Vec<_>>())));
    show("effects", content::effect_templates().map(|e| format!("{:?}", e.iter().map(|e| &e.name).collect::<Vec<_>>())));
    show("skies", content::skies().map(|s| format!("{:?}", s.keys().collect::<Vec<_>>())));
    show("styles", content::caption_styles().map(|s| format!("{:?}", s.iter().map(|c| (&c.text, c.size)).collect::<Vec<_>>())));
    show("card", content::card("loud", "Hi", "").map(|(name, s)| format!("{name} {} {}", s.seconds, s.captions[0].size)));
}

#[test]
fn d4_the_other_libraries_are_read_at_run_time_too() {
    let run = |files: &'static [(&'static str, &'static str)]| {
        let change = |f: &std::path::Path| files.iter().for_each(|(n, t)| std::fs::write(f.join(n), t).unwrap());
        in_folder_with("helper_that_lists_the_libraries", change, files[0].1)
    };
    let out = run(&[
        ("libs/primitives.killer", "studio.object(\"Tower\", shape = \"cube\", size = 9)"),
        ("libs/effects.killer", "shot \"E\" { duration 1  effect \"Sparks\", debris = 3 }"),
        ("libs/skies.killer", "shot \"Mars\" { duration 1  backdrop \"vertical\", top = \"red\", bottom = \"brown\" }"),
        ("libs/captions.killer", "shot \"C\" { duration 1  caption \"loud\" { size 0.5 } }"),
        ("cards/loud.killer", "shot \"Loud card\" { duration 2  caption line1 { style \"loud\" } }"),
    ]);
    for want in
        ["menu: [\"Tower\"]", "effects: [\"Sparks\"]", "skies: [\"Mars\"]", "styles: [(\"loud\", 0.5)]", "card: Loud card 2 0.5"]
    {
        assert!(out.contains(want), "{want} is missing in\n{out}");
    }
    let out = run(&[
        ("libs/primitives.killer", "\nstudio.objct(\"Tower\")"),
        ("libs/effects.killer", "shot \"E\" {\n duration 1\n effect \"x\", debris = 0 }"),
        ("libs/skies.killer", "shot \"Mars\" { }"),
        ("libs/captions.killer", "shot \"C\" { duration 1\n caption \"loud\" { size 50 } }"),
        ("cards/loud.killer", "shot \"Loud card\" {\n durtion 2 }"),
    ]);
    for want in [
        "menu: ERROR libs/primitives.killer, line 2:",
        "effects: ERROR libs/effects.killer, line 3:",
        "skies: ERROR libs/skies.killer, line 1:",
        "styles: ERROR libs/captions.killer, line 2:",
        "card: ERROR cards/loud.killer, line 2:",
    ] {
        assert!(out.contains(want), "{want} is missing in\n{out}");
    }
}
