//! Built-in content: sets, character bodies, clips, effects and film defaults.
//!
//! All of it is Killer text in the `killer` folder, read at run time: from the
//! folder named by `KORE_STUDIO_KILLER`, a `killer` folder next to the program
//! or the source folder. A copy inside the program is used where a file is
//! missing. Files are read once per run of the program.
//!
//! These files calculate with 32-bit numbers, as the engine does, so that a
//! formula gives the same bits here as in Rust.

use crate::stage::StageDef;
use crate::{interpret, parts, PlanBuilder, Result, ScriptError, Value};
use killer_core::animation::Clip;
use killer_core::framework::CharacterConfig;
use killer_core::math::Vec3;
use killer_core::particles::Layer;
use killer_core::rig::Rig;
use killer_core::scene::{Color, Material, Node, Scene};
use killer_core::vfx::{build_vfx_node, Emitter};
use std::cell::Cell;
use killer_core::timeline::{Caption, Effect, Shot};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

macro_rules! embedded {
    ($($name:literal)*) => {
        &[$(($name, include_str!(concat!("../content/killer/", $name)))),*]
    };
}

const EMBEDDED: &[(&str, &str)] = embedded![
    "animations/cycle_jump.killer"
    "animations/cycle_run.killer"
    "animations/cycle_walk.killer"
    "animations/gait.killer"
    "animations/library.killer"
    "animations/standard.killer"
    "bodies/body_apple.killer"
    "bodies/body_dragon.killer"
    "bodies/crown.killer"
    "bodies/crown_gold.killer"
    "bodies/crown_horned.killer"
    "bodies/crown_none.killer"
    "bodies/hero.killer"
    "bodies/rig.killer"
    "bodies/watermelon.killer"
    "bodies/weapon_none.killer"
    "bodies/weapon_solar_blade.killer"
    "bodies/weapon_void_staff.killer"
    "cards/chapter.killer"
    "cards/end.killer"
    "cards/title.killer"
    "libs/captions.killer"
    "libs/colors.killer"
    "libs/effects.killer"
    "libs/materials.killer"
    "libs/primitives.killer"
    "libs/skies.killer"
    "props/barrel.killer"
    "props/bush.killer"
    "props/crate.killer"
    "props/fence.killer"
    "props/fruit_stand.killer"
    "props/house.killer"
    "props/pine.killer"
    "props/rock.killer"
    "props/tree.killer"
    "rigs/biped.killer"
    "sets/apple_king.killer"
    "sets/dark_castle.killer"
    "sets/dark_king.killer"
    "sets/green.killer"
    "sets/magic_forest.killer"
    "sets/purple.killer"
    "sets/red.killer"
    "sets/team.killer"
    "sets/yellow.killer"
    "studio/backdrop.killer"
    "studio/effects.killer"
    "studio/film.killer"
    "studio/particles.killer"
    "studio/sounds.killer"
    "studio/starter.killer"
    "studio/world.killer"
    "terrains/dunes.killer"
    "terrains/island.killer"
    "terrains/meadow.killer"
    "terrains/mountains.killer"
];

/// The folder the files are read from, if there is one.
pub fn folder() -> Option<&'static PathBuf> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let named = std::env::var_os("KORE_STUDIO_KILLER").map(PathBuf::from);
            let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("killer")));
            let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/content/killer"));
            [named, beside, Some(source)].into_iter().flatten().find(|d| d.join("studio").is_dir())
        })
        .as_ref()
}

/// Text of a content file, by its path below the `killer` folder.
pub fn text(name: &str) -> Result<String> {
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || "_-/.".contains(c)) && !name.contains("..");
    if plain && !name.starts_with('/') {
        if let Some(path) = folder().map(|f| f.join(name)).filter(|p| p.is_file()) {
            return std::fs::read_to_string(&path).map_err(|e| ScriptError(format!("{}: {e}", path.display())));
        }
        if let Some((_, text)) = EMBEDDED.iter().find(|(n, _)| *n == name) {
            return Ok(text.to_string());
        }
    }
    Err(ScriptError(format!("there is no content file {name}")))
}

/// Names of the files `dir/prefix*.killer`, without prefix and ending.
pub fn names(dir: &str, prefix: &str) -> Vec<String> {
    let mut files: Vec<String> =
        EMBEDDED.iter().filter_map(|(n, _)| n.strip_prefix(dir)?.strip_prefix('/')).map(String::from).collect();
    let listed = folder().and_then(|f| std::fs::read_dir(f.join(dir)).ok());
    files.extend(listed.into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok()));
    let mut out: Vec<String> =
        files.iter().filter_map(|f| f.strip_prefix(prefix)?.strip_suffix(".killer")).map(String::from).collect();
    out.sort();
    out.dedup();
    out
}

pub(crate) fn run(file: &str, vars: Vec<(&str, Value)>) -> Result<PlanBuilder> {
    let vars = vars.into_iter().map(|(n, v)| (n.to_string(), v)).collect();
    interpret(&text(file)?, file, None, true, vars, None)
}

type Clips = HashMap<String, Clip>;

fn clips(file: &str, store: &'static OnceLock<Result<Clips>>) -> Result<&'static Clips> {
    let load = || {
        let mut heroes = run(file, Vec::new())?.plan.characters;
        heroes.pop().map(|c| c.clips).ok_or_else(|| ScriptError(format!("{file}: no studio.character(...)")))
    };
    store.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn library() -> Result<&'static Clips> {
    static STORE: OnceLock<Result<Clips>> = OnceLock::new();
    clips("animations/library.killer", &STORE)
}

/// Clips every character can play.
pub fn clip_library() -> Vec<Clip> {
    library().map(|c| c.values().cloned().collect()).unwrap_or_default()
}

pub fn find_clip(name: &str) -> Option<Clip> {
    library().ok()?.get(&name.to_lowercase().replace([' ', '-'], "_")).cloned()
}

/// Clips of characters made with `hero.build()`.
pub fn standard_clips() -> Result<&'static Clips> {
    static STORE: OnceLock<Result<Clips>> = OnceLock::new();
    clips("animations/standard.killer", &STORE)
}

/// Loads what every movie script may need, so that a mistake in those files is
/// reported where the script starts.
pub(crate) fn check() -> Result<()> {
    colors()?;
    surfaces()?;
    library()?;
    presets().map(drop)
}

/// Runs `load`, unless this thread is already in it: a file that needs itself
/// is a mistake in the file.
fn once<T>(
    file: &str,
    busy: &'static std::thread::LocalKey<Cell<bool>>,
    store: &'static OnceLock<Result<T>>,
    load: impl FnOnce() -> Result<T>,
) -> Result<&'static T> {
    if busy.get() {
        return Err(ScriptError(format!("{file} uses names that it defines itself")));
    }
    let load = || {
        busy.set(true);
        let loaded = load();
        busy.set(false);
        loaded
    };
    store.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn colors() -> Result<&'static HashMap<String, Color>> {
    static STORE: OnceLock<Result<HashMap<String, Color>>> = OnceLock::new();
    thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
    const FILE: &str = "libs/colors.killer";
    once(FILE, &BUSY, &STORE, || unique(FILE, run(FILE, Vec::new())?.colors))
}

fn surfaces() -> Result<&'static HashMap<String, Material>> {
    static STORE: OnceLock<Result<HashMap<String, Material>>> = OnceLock::new();
    thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
    const FILE: &str = "libs/materials.killer";
    once(FILE, &BUSY, &STORE, || unique(FILE, run(FILE, Vec::new())?.surfaces))
}

/// A library file that is a stage: its shots, captions, effects or nodes are the entries.
macro_rules! stage_library {
    ($(#[$doc:meta])* $name:ident, $file:literal, $type:ty, $pick:expr) => {
        $(#[$doc])*
        pub fn $name() -> Result<&'static $type> {
            static STORE: OnceLock<Result<$type>> = OnceLock::new();
            thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
            once($file, &BUSY, &STORE, || {
                let pick: fn(StageDef) -> $type = $pick;
                Ok(pick(run($file, Vec::new())?.stage.stage))
            })
        }
    };
}

stage_library!(
    /// Entries of the Add menu: top nodes with their meshes and materials.
    primitives, "libs/primitives.killer", StageDef, |s| s);
stage_library!(
    /// Effects to add to a shot, with their first settings.
    effect_templates, "libs/effects.killer", Vec<Effect>, |s| s.timeline.all_effects().cloned().collect());
stage_library!(
    /// Named skies: shots of which only backdrop and light count.
    skies, "libs/skies.killer", BTreeMap<String, Shot>, |s| s.timeline.shots);
stage_library!(
    /// Looks of captions; the text is the name.
    caption_styles, "libs/captions.killer", Vec<Caption>,
    |s| s.timeline.shots.into_values().flat_map(|s| s.captions).collect());

pub fn caption_style(name: &str) -> Result<&'static Caption> {
    let all = caption_styles()?;
    all.iter().find(|c| c.text == name).ok_or_else(|| {
        let hint = match crate::suggest(name, all.iter().map(|c| c.text.as_str())) {
            h if h.is_empty() => {
                format!(" ({})", all.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(", "))
            }
            h => h,
        };
        ScriptError(format!("style: unknown {name:?}{hint}"))
    })
}

/// Kinds of cards: the files of `killer/cards`.
pub fn card_kinds() -> Vec<String> {
    names("cards", "")
}

/// A title card or another shot made only of text, with its name.
pub fn card(kind: &str, line1: &str, line2: &str) -> Result<(String, Shot)> {
    let kinds = card_kinds();
    if !kinds.iter().any(|k| k == kind) {
        let hint = crate::suggest(kind, kinds.iter().map(String::as_str));
        return Err(ScriptError(format!("card: unknown kind {kind:?} ({}){hint}", kinds.join(", "))));
    }
    let file = format!("cards/{kind}.killer");
    let lines = vec![("line1", Value::Str(line1.into())), ("line2", Value::Str(line2.into()))];
    let mut shots = run(&file, lines)?.stage.stage.timeline.shots.into_iter();
    let (name, mut shot) = shots.next().ok_or_else(|| ScriptError(format!("{file}: no shot")))?;
    // What was not given is not there, instead of being an empty text.
    shot.captions.retain(|c| !c.text.is_empty());
    Ok((name, shot))
}

/// Names of the sets (`studio.environment`).
pub fn set_names() -> Vec<String> {
    names("sets", "")
}

/// Fonts for captions in `killer/fonts`, by name.
pub fn font_files() -> Vec<(String, PathBuf)> {
    let listed = folder().and_then(|f| std::fs::read_dir(f.join("fonts")).ok());
    let mut out: Vec<(String, PathBuf)> = listed
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let path = e.ok()?.path();
            let kind = path.extension()?.to_str()?.to_ascii_lowercase();
            ["ttf", "otf"].contains(&kind.as_str()).then_some(())?;
            Some((path.file_stem()?.to_str()?.to_string(), path))
        })
        .collect();
    out.sort();
    out
}

fn unique<T>(file: &str, items: Vec<(String, T)>) -> Result<HashMap<String, T>> {
    let mut out = HashMap::new();
    for (name, item) in items {
        if out.insert(name.clone(), item).is_some() {
            return Err(ScriptError(format!("{file}: {name:?} is there twice")));
        }
    }
    Ok(out)
}

/// A colour by name; unknown names have always been grey. An error means that
/// the colour file has a mistake.
pub fn color(name: &str) -> Result<Color> {
    let all = colors()?;
    Ok(*all.get(name).or_else(|| all.get("unknown")).unwrap_or(&Color::rgb(0.8, 0.8, 0.8)))
}

/// Whether the colour file has this name, and if not, which one is close.
pub(crate) fn check_color(name: &str) -> Result<()> {
    let all = colors()?;
    if all.contains_key(name) {
        return Ok(());
    }
    Err(ScriptError(format!("unknown colour {name:?}{}", crate::suggest(name, all.keys().map(String::as_str)))))
}

/// A surface in the given colour. Unknown names have always been shiny.
pub fn surface(preset: &str, color: Color) -> Result<Material> {
    Ok(surfaces()?.get(preset).map_or(Material::shiny(color), |m| Material { color, ..*m }))
}

/// Names of all surfaces, sorted.
pub fn surface_names() -> Result<Vec<&'static str>> {
    let mut names: Vec<&str> = surfaces()?.keys().map(String::as_str).collect();
    names.sort_unstable();
    Ok(names)
}

fn presets() -> Result<&'static Vec<Emitter>> {
    static STORE: OnceLock<Result<Vec<Emitter>>> = OnceLock::new();
    STORE.get_or_init(|| Ok(run("studio/effects.killer", Vec::new())?.presets)).as_ref().map_err(Clone::clone)
}

pub fn emitter(preset: &str) -> Result<&'static Emitter> {
    let all = presets()?;
    all.iter().find(|e| e.preset == preset).ok_or_else(|| {
        let known: Vec<&str> = all.iter().map(|e| e.preset.as_str()).collect();
        ScriptError(format!("unknown VFX preset '{preset}' ({})", known.join("|")))
    })
}

type Sounds = std::collections::BTreeMap<String, killer_core::audio::Sound>;

/// Sound effects that every audio track can play.
pub fn sounds() -> Result<&'static Sounds> {
    static STORE: OnceLock<Result<Sounds>> = OnceLock::new();
    let load = || Ok(run("studio/sounds.killer", Vec::new())?.stage.stage.timeline.audio.sounds);
    STORE.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// Names of the particle presets, in the order of their file.
pub fn preset_names() -> Result<Vec<&'static str>> {
    Ok(presets()?.iter().map(|e| e.preset.as_str()).collect())
}

pub type Recipes = BTreeMap<String, Vec<Layer>>;

/// The recipes of `studio/particles.killer`.
pub fn recipes() -> Result<&'static Recipes> {
    static STORE: OnceLock<Result<Recipes>> = OnceLock::new();
    let load = || Ok(run("studio/particles.killer", Vec::new())?.stage.stage.timeline.recipes);
    STORE.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// A particle recipe: one of the film's own, else of the content files.
pub fn recipe<'a>(own: &'a Recipes, name: &str) -> Result<&'a Vec<Layer>> {
    if let Some(r) = own.get(name) {
        return Ok(r);
    }
    let all = recipes()?;
    all.get(name).ok_or_else(|| {
        let hint = crate::suggest(name, own.keys().chain(all.keys()).map(String::as_str));
        ScriptError(format!("unknown emitter {name:?}{hint}"))
    })
}

/// The effect `t` seconds after its start.
pub fn effect_node(preset: &str, seed: u64, t: f32, origin: Vec3) -> Result<Node> {
    Ok(build_vfx_node(emitter(preset)?, seed, t, origin))
}

/// The starting plan of a movie script, with the film defaults.
pub(crate) fn film() -> Result<crate::MoviePlan> {
    static STORE: OnceLock<Result<crate::MoviePlan>> = OnceLock::new();
    STORE.get_or_init(|| Ok(run("studio/film.killer", Vec::new())?.plan)).clone()
}

fn set(name: &str) -> Result<Arc<Scene>> {
    static STORE: Mutex<Option<HashMap<String, Result<Arc<Scene>>>>> = Mutex::new(None);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let known = store.get_or_insert_with(HashMap::new);
    if let Some(s) = known.get(name) {
        return s.clone();
    }
    let file = format!("sets/{name}.killer");
    let scene = run(&file, Vec::new())
        .and_then(|b| b.scene.map(Arc::new).ok_or_else(|| ScriptError(format!("{file}: no Scene()"))));
    known.insert(name.into(), scene.clone());
    scene
}

/// Unknown names have always meant the forest.
fn set_name(name: &str) -> &str {
    if text(&format!("sets/{name}.killer")).is_ok() {
        name
    } else {
        "magic_forest"
    }
}

pub(crate) fn check_set(name: &str) -> Result<()> {
    set(set_name(name)).map(drop)
}

/// A named set. A file with a mistake gives an empty scene; `check_set` has
/// told the script about it.
pub fn backdrop_scene(name: &str) -> Scene {
    set(set_name(name)).map_or_else(|_| Scene::new(), |s| (*s).clone())
}

/// Skies, sky colours and weather of `studio/world.killer`.
pub fn world_presets() -> Result<&'static crate::world::Presets> {
    static STORE: OnceLock<Result<crate::world::Presets>> = OnceLock::new();
    let load = || {
        let p = run("studio/world.killer", Vec::new())?.world_presets;
        if p.sky_keys.is_empty() {
            return Err(ScriptError("studio/world.killer: there is no sky_key".into()));
        }
        Ok(p)
    };
    STORE.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn known(dir: &str, what: &str, name: &str) -> Result<()> {
    if name.contains('/') || text(&format!("{dir}/{name}.killer")).is_err() {
        let known = names(dir, "");
        let hint = crate::suggest(name, known.iter().map(String::as_str));
        return Err(ScriptError(format!("unknown {what} {name:?}{hint} ({})", known.join(", "))));
    }
    Ok(())
}

/// The recipe in `terrains/name.killer`.
pub fn terrain(name: &str) -> Result<killer_core::world::Terrain> {
    known("terrains", "terrain", name)?;
    let file = format!("terrains/{name}.killer");
    let made = run(&file, Vec::new())?.stage.stage.world.terrain;
    made.ok_or_else(|| ScriptError(format!("{file}: no terrain {{ ... }}")))
}

pub(crate) fn check_prop(name: &str) -> Result<()> {
    known("props", "prop", name)
}

/// Shape number `variant` of a prop. Its file gets `variant` and `r`, a list of
/// 64 numbers from 0 to 1 that depend on the variant alone.
pub fn prop(name: &str, variant: u32) -> Result<Node> {
    check_prop(name)?;
    let mut x = u64::from(variant).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        Value::Num(f64::from((x >> 40) as f32 / (1u64 << 24) as f32))
    };
    let r = (0..64).map(|_| random()).collect();
    let file = format!("props/{name}.killer");
    let made = run(&file, vec![("variant", Value::Num(variant.into())), ("r", Value::List(r))])?.scene;
    made.map(|s| s.root).ok_or_else(|| ScriptError(format!("{file}: no Scene()")))
}

fn body(file: &str, vars: Vec<(&str, Value)>) -> Result<(Node, Rig)> {
    let c = run(file, vars)?.plan.characters.pop();
    c.map(|c| (c.node, c.rig)).ok_or_else(|| ScriptError(format!("{file}: no studio.character(...)")))
}

pub fn watermelon_superhero() -> Node {
    static STORE: OnceLock<Result<(Node, Rig)>> = OnceLock::new();
    let built = STORE.get_or_init(|| body("bodies/watermelon.killer", Vec::new()));
    built.as_ref().map_or_else(|_| Node::new("WatermelonHero"), |(n, _)| n.clone())
}

pub fn standard_rig() -> Result<Rig> {
    Ok(body("bodies/rig.killer", vec![("name", Value::Str("Hero".into()))])?.1)
}

/// Builds a whole character from its settings (`hero.config(...)`).
pub fn character(c: &CharacterConfig) -> Result<(Node, Rig)> {
    c.validate().map_err(ScriptError)?;
    for (kind, name) in [("body", &c.body), ("crown", &c.crown), ("weapon", &c.weapon)] {
        parts::check_choice(kind, name)?;
    }
    if c.body == "cluster" {
        return Err(ScriptError("cluster body is a geometry override (authored in Killer)".into()));
    }
    let text = |s: &String| Value::Str(s.clone());
    let color = parts::color_value;
    body(
        "bodies/hero.killer",
        vec![
            ("name", text(&c.name)),
            ("body", text(&c.body)),
            ("crown", text(&c.crown)),
            ("weapon", text(&c.weapon)),
            ("skin_preset", text(&c.skin_preset)),
            ("armor_preset", text(&c.armor_preset)),
            ("skin", color(c.skin)),
            ("skin_dark", color(c.skin_dark)),
            ("skin_light", color(c.skin_light)),
            ("armor", color(c.armor)),
            ("trim", color(c.trim)),
            ("cape", color(c.cape)),
            ("iris", color(c.iris)),
            ("energy", color(c.energy)),
            ("energy_core", color(c.energy_core)),
            ("scale_color", color(c.scale_color)),
            ("brow_tilt", Value::Num(c.brow_tilt.into())),
            ("body_width", Value::Num(c.body_width.into())),
        ],
    )
}
