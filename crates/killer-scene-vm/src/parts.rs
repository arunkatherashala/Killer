//! Free-form geometry: shapes, surfaces and parts for sets and characters.
//!
//! ```text
//! let set = Scene()
//! set.sky(top = [0.05, 0.06, 0.18], bottom = [0.32, 0.2, 0.42])
//! let stone = matte([0.3, 0.3, 0.4])
//! let tower = set.part("Tower", cylinder(1.25, 8.2, 28), stone, at = [0, 4.1, 0])
//! tower.part("Roof", cone(1.65, 2.8, 28), shiny("purple", roughness = 0.4), at = [0, 5.4, 0], euler = [0, 0.7, 0])
//! hero.node("Head").part("Hat", cone(0.4, 0.6, 24), matte("blue"))
//! ```
//!
//! Angles of parts are radians around X, Y and Z, like those of `hero.key`.

use crate::stage::Args;
use crate::{content, hero_name, CapeShape, PlanBuilder, Result, ScriptError, Value};
use killer_core::animation::{Clip, Key, Track};
use killer_core::framework::{ik_leg_keys, seg, Gait};
use killer_core::math::{Quat, Vec3};
use killer_core::scene::{Color, Light, Material, Mesh, Node, Scene};
use killer_core::vfx::{Emitter, Look, Motion, Start};
use std::sync::Arc;

/// Functions a script can call without an object.
pub(crate) const FUNCTIONS: [&str; 14] = [
    "sphere", "ball", "box", "cone", "capsule", "torus", "cylinder", "disc", "matte", "shiny", "glowing", "surface",
    "shade", "Scene",
];

/// Methods of `studio` handled here.
pub(crate) const STUDIO: [&str; 8] = [
    "handheld",
    "cape_shape",
    "color",
    "surface_preset",
    "effect_preset",
    "effect_ring",
    "effect_beam",
    "effect_bolt",
];

/// Methods of a character handled here.
pub(crate) const HERO: [&str; 6] = ["node", "keys", "shifts", "turns", "grows", "ik_walk"];

/// A node of the set or of a character. Parts are only ever added at the end,
/// so the way from the top (child numbers) stays valid.
#[derive(Clone, Debug, PartialEq)]
pub struct PartRef {
    hero: Option<String>,
    way: Vec<usize>,
}

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(ScriptError(text.into()))
}

fn vec3(v: [f32; 3]) -> Vec3 {
    Vec3::new(v[0], v[1], v[2])
}

fn rgb(v: [f32; 3]) -> Color {
    Color::rgb(v[0], v[1], v[2])
}

fn color(v: Option<&Value>) -> Result<Color> {
    match v {
        Some(Value::Str(s)) => content::color(s),
        Some(Value::List(l)) => match l.as_slice() {
            [Value::Num(r), Value::Num(g), Value::Num(b)] => Ok(Color::rgb(*r as f32, *g as f32, *b as f32)),
            _ => fail("a colour is a name or a list of 3 numbers"),
        },
        v => fail(format!("a colour is a name or a list of 3 numbers, got {v:?}")),
    }
}

pub(crate) fn color_value(c: Color) -> Value {
    Value::List([c.r, c.g, c.b].map(|v| Value::Num(v.into())).to_vec())
}

/// The function's numbers; the first `sizes` are measures, the rest counts.
fn numbers<const N: usize>(name: &str, sizes: usize, args: &[Value]) -> Result<[f32; N]> {
    let v: Option<Vec<f32>> = args.iter().map(|a| if let Value::Num(n) = a { Some(*n as f32) } else { None }).collect();
    let v: Option<[f32; N]> = v.and_then(|v| v.try_into().ok());
    match v {
        Some(v) if v[..sizes].iter().all(|v| v.is_finite()) && v[sizes..].iter().all(|n| (2.0..=512.0).contains(n)) => {
            Ok(v)
        }
        _ => fail(format!("{name}: expected {sizes} sizes and {} counts from 2 to 512", N - sizes)),
    }
}

pub(crate) fn call(api: &mut PlanBuilder, name: &str, args: &[Value]) -> Result<Value> {
    let mesh = |m: Mesh| Ok(Value::Mesh(Arc::new(m)));
    match name {
        "sphere" => numbers(name, 1, args).and_then(|[r, s, n]| mesh(Mesh::sphere(r, s as u32, n as u32))),
        // Segments chosen by size.
        "ball" => numbers(name, 1, args).and_then(|[r]| {
            let s = seg(r * 2.0);
            mesh(Mesh::sphere(r, s, (s * 3 / 4).max(6)))
        }),
        "box" => numbers(name, 3, args).and_then(|v| mesh(Mesh::box_mesh(vec3(v)))),
        "cone" => numbers(name, 2, args).and_then(|[r, h, s]| mesh(Mesh::cone(r, h, s as u32))),
        "capsule" => numbers(name, 2, args).and_then(|[r, l, s]| mesh(Mesh::capsule(r, l, s as u32))),
        "torus" => numbers(name, 2, args).and_then(|[r, t, s, n]| mesh(Mesh::torus(r, t, s as u32, n as u32))),
        "cylinder" => numbers(name, 2, args).and_then(|[r, h, s]| mesh(Mesh::cylinder(r, h, s as u32))),
        "disc" => numbers(name, 1, args).and_then(|[r, s]| mesh(Mesh::disc(r, s as u32))),
        "Scene" => {
            api.scene = Some(Scene::new());
            api.own_lights = false;
            Ok(Value::Object("scene".into()))
        }
        "shade" => match args {
            [c, Value::Num(s)] => Ok(color_value(color(Some(c))?.scaled(*s as f32))),
            _ => fail("shade(colour, factor)"),
        },
        _ => material(name, args),
    }
}

fn material(name: &str, args: &[Value]) -> Result<Value> {
    let mut a = Args::new(name, args)?;
    let first = a.positional.next();
    let mut m = match (name, first) {
        ("matte", c) => Material::matte(color(c)?),
        ("shiny", c) => Material::shiny(color(c)?),
        ("glowing", c) => Material::glowing(color(c)?, color(a.positional.next())?),
        (_, Some(Value::Str(preset))) => content::surface(preset, color(a.positional.next())?)?,
        _ => return fail("surface(\"preset\", colour)"),
    };
    settings(&mut m, &mut a)?;
    a.finish()?;
    Ok(Value::Material(Box::new(m)))
}

/// Named changes of a surface.
fn settings(m: &mut Material, a: &mut Args) -> Result<()> {
    m.emissive = rgb(a.color("emissive", [m.emissive.r, m.emissive.g, m.emissive.b])?);
    for (key, v) in [
        ("shininess", &mut m.shininess),
        ("clearcoat", &mut m.clearcoat),
        ("subsurface", &mut m.subsurface),
        ("roughness", &mut m.roughness),
        ("metallic", &mut m.metallic),
        ("specular", &mut m.specular),
        ("normal_strength", &mut m.normal_strength),
        ("height", &mut m.height),
        ("ao", &mut m.ao),
        ("variation", &mut m.variation),
        ("noise_scale", &mut m.noise_scale),
        ("seed", &mut m.seed),
    ] {
        *v = a.number(key, *v)?;
    }
    Ok(())
}

fn root<'a>(api: &'a mut PlanBuilder, hero: Option<&str>) -> Result<&'a mut Node> {
    match hero {
        None => api.scene.as_mut().map(|s| &mut s.root).ok_or_else(|| ScriptError("call Scene() first".into())),
        Some(h) => api
            .plan
            .character_mut(h)
            .map(|c| &mut c.node)
            .ok_or_else(|| ScriptError(format!("unknown character '{h}'"))),
    }
}

/// `x.part("Name", shape, surface, at = ..., euler = ..., scale = ...)`; without shape and surface a plain joint.
pub(crate) fn add_part(api: &mut PlanBuilder, to: &PartRef, args: &[Value]) -> Result<Value> {
    let mut a = Args::new("part", args)?;
    let mut node = Node::new(&a.name()?);
    match (a.positional.next(), a.positional.next()) {
        (None, _) => {}
        (Some(Value::Mesh(mesh)), Some(Value::Material(material))) => {
            node = node.with_mesh((**mesh).clone(), **material);
        }
        _ => return fail("part(\"Name\", shape, surface, at = [x, y, z])"),
    }
    let t = &mut node.transform;
    t.position = a.vector("at")?.map_or(t.position, vec3);
    if let Some([x, y, z]) = a.vector("euler")? {
        t.rotation = Quat::from_euler(x, y, z);
    }
    t.scale = a.vector("scale")?.map_or(t.scale, vec3);
    node.visible = a.flag("visible", true)?;
    a.finish()?;
    let mut parent = root(api, to.hero.as_deref())?;
    for i in &to.way {
        parent = parent.children.get_mut(*i).ok_or_else(|| ScriptError("this part is gone".into()))?;
    }
    parent.children.push(node);
    let mut way = to.way.clone();
    way.push(parent.children.len() - 1);
    Ok(Value::Part(PartRef { hero: to.hero.clone(), way }))
}

pub(crate) fn scene_call(api: &mut PlanBuilder, method: &str, args: &[Value]) -> Result<Value> {
    if method == "part" {
        return add_part(api, &PartRef { hero: None, way: Vec::new() }, args);
    }
    let own_lights = api.own_lights;
    api.own_lights |= method == "light";
    let s = api.scene.as_mut().ok_or_else(|| ScriptError("call Scene() first".into()))?;
    let mut a = Args::new(method, args)?;
    let array = |c: Color| [c.r, c.g, c.b];
    match method {
        "sky" => {
            s.sky_top = rgb(a.color("top", array(s.sky_top))?);
            s.sky_bottom = rgb(a.color("bottom", array(s.sky_bottom))?);
        }
        "world_light" => {
            s.ambient = a.number("ambient", s.ambient)?;
            s.env_top = rgb(a.color("top", array(s.env_top))?);
            s.env_horizon = rgb(a.color("horizon", array(s.env_horizon))?);
            s.env_bottom = rgb(a.color("bottom", array(s.env_bottom))?);
            s.env_intensity = a.number("intensity", s.env_intensity)?;
        }
        "backdrop" => {
            s.studio_backdrop = true;
            s.backdrop_center = rgb(a.color("center", array(s.backdrop_center))?);
            s.backdrop_edge = rgb(a.color("edge", array(s.backdrop_edge))?);
            s.floor_color = rgb(a.color("floor", array(s.floor_color))?);
        }
        // The first light replaces the standard sun.
        "light" => {
            let Some(direction) = a.vector("to")? else { return fail("light: 'to' = direction is missing") };
            if !own_lights {
                s.lights.clear();
            }
            s.lights.push(Light {
                direction: vec3(direction).normalize(),
                color: rgb(a.color("color", [1.0; 3])?),
                intensity: a.number("intensity", 1.0)?,
                area_radius: a.number("size", 0.1)?,
                position: a.vector("at")?.map(vec3),
            });
        }
        _ => {
            let hint = crate::suggest(method, ["sky", "world_light", "backdrop", "light", "part"].into_iter());
            return fail(format!("unknown call {method}() of a scene{hint}"));
        }
    }
    a.finish()?;
    Ok(Value::None)
}

pub(crate) fn studio_call(api: &mut PlanBuilder, method: &str, args: &[Value]) -> Result<Value> {
    if method == "handheld" {
        // handheld(amount, seed) - gentle camera wander; 0 is a tripod.
        let [amount, seed] = numbers(method, 2, args)?;
        api.plan.handheld = (amount, seed.max(0.0) as u64);
        return Ok(Value::None);
    }
    let mut a = Args::new(method, args)?;
    if method == "cape_shape" {
        let d = api.plan.cape;
        api.plan.cape = CapeShape {
            width: a.number("width", d.width)?,
            height: a.number("height", d.height)?,
            columns: a.count("columns", d.columns)?.clamp(2, 64),
            rows: a.count("rows", d.rows)?.clamp(2, 64),
            at: a.vector("at")?.map_or(d.at, vec3),
        };
        a.finish()?;
        return Ok(Value::None);
    }
    if !api.is_content {
        let file = match method {
            "color" => "libs/colors.killer",
            "surface_preset" => "libs/materials.killer",
            _ => "studio/effects.killer",
        };
        return fail(format!("{method} belongs in killer/{file}"));
    }
    let preset = a.name()?;
    if method == "color" {
        // Names are not ready yet while this file runs.
        let Some(Value::List(_)) = a.positional.clone().next() else {
            return fail(format!("color {preset:?}: give a list of 3 numbers"));
        };
        let c = color(a.positional.next())?;
        a.finish()?;
        if ![c.r, c.g, c.b].iter().all(|v| v.is_finite()) {
            return fail(format!("color {preset:?}: a number is not finite"));
        }
        api.colors.push((preset, c));
        return Ok(Value::None);
    }
    if method == "surface_preset" {
        let need = |v: Option<f32>, what: &str| v.ok_or_else(|| ScriptError(format!("{preset:?}: {what} is missing")));
        let white = Color::rgb(1.0, 1.0, 1.0);
        let (roughness, metallic) = (need(a.optional("roughness")?, "roughness")?, a.number("metallic", 0.0)?);
        let (specular, subsurface) = (a.number("specular", 0.5)?, a.number("subsurface", 0.0)?);
        let mut m = Material::pbr(white, roughness, metallic, specular, subsurface, a.number("clearcoat", 0.0)?);
        settings(&mut m, &mut a)?;
        a.finish()?;
        api.surfaces.push((preset, m));
        return Ok(Value::None);
    }
    if method == "effect_preset" {
        let e = Emitter {
            preset,
            count: a.count("count", 90)?.min(2000) as usize,
            speed: a.number("speed", 1.0)?,
            spread: a.number("spread", 0.5)?,
            gravity: a.number("gravity", 0.0)?,
            turbulence: a.number("turbulence", 0.0)?,
            lifetime: a.number("lifetime", 1.0)?.max(0.01),
            size: a.number("size", 0.05)?,
            color: rgb(a.color("color", [1.0; 3])?),
            core_color: rgb(a.color("core", [1.0; 3])?),
            direction: vec3(a.vector("direction")?.unwrap_or([0.0, 1.0, 0.0])),
            start: match a.text("start")? {
                None | Some("point") => Start::Point,
                Some("ring") => Start::Ring,
                Some("shell") => Start::Shell,
                Some("ground") => Start::Ground,
                Some(s) => return fail(format!("{method}: start is point, ring, shell or ground, got {s:?}")),
            },
            motion: match a.text("motion")? {
                None | Some("burst") => Motion::Burst,
                Some("spiral") => Motion::Spiral,
                Some("outward") => Motion::Outward,
                Some(s) => return fail(format!("{method}: motion is burst, spiral or outward, got {s:?}")),
            },
            looks: Vec::new(),
        };
        a.finish()?;
        api.presets.push(e);
        return Ok(Value::None);
    }
    let name = a.name()?;
    let look = match method {
        "effect_ring" => Look::Ring {
            name,
            radius: a.number("radius", 0.0)?,
            grow: a.number("grow", 0.0)?,
            tube: a.number("tube", 0.05)?,
            segments: a.count("segments", 56)?.clamp(3, 512),
            sides: a.count("sides", 8)?.clamp(3, 512),
            core: a.flag("core", false)?,
            at: vec3(a.vector("at")?.unwrap_or([0.0; 3])),
            euler: vec3(a.vector("euler")?.unwrap_or([0.0; 3])),
            spin: a.number("spin", 0.0)?,
            on_ground: a.flag("on_ground", false)?,
        },
        "effect_beam" => Look::Beam {
            name,
            radius: a.number("radius", 0.1)?,
            length: a.number("length", 1.0)?,
            core: a.flag("core", false)?,
            lift: a.number("lift", 0.0)?,
            tilt: a.number("tilt", 0.0)?,
        },
        _ => Look::Bolt {
            name,
            parts: a.count("parts", 9)?.min(200),
            radius: a.number("radius", 0.03)?,
            top: a.number("top", 1.0)?,
            drop: a.number("drop", 0.4)?,
            sway: a.number("sway", 0.3)?,
            depth: a.number("depth", 0.15)?,
        },
    };
    a.finish()?;
    match api.presets.iter_mut().find(|e| e.preset == preset) {
        Some(e) => e.looks.push(look),
        None => return fail(format!("{method}: effect_preset({preset:?}, ...) must come first")),
    }
    Ok(Value::None)
}

pub(crate) fn hero_call(api: &mut PlanBuilder, object: &str, method: &str, args: &[Value]) -> Result<Value> {
    let hero = hero_name(object);
    if method == "node" {
        // hero.node("Head") finds a part; hero.node() is the character itself.
        let mut way = Vec::new();
        if let Some(name) = args.first() {
            let name = name.as_str()?;
            if !find(root(api, Some(&hero))?, &name, &mut way) {
                return fail(format!("unknown part '{name}'"));
            }
        }
        return Ok(Value::Part(PartRef { hero: Some(hero), way }));
    }
    let mut a = Args::new(method, args)?;
    let clip_name = a.name()?.to_lowercase().replace([' ', '-'], "_");
    let mut tracks = Vec::new();
    if method == "ik_walk" {
        // hero.ik_walk(clip, thigh, shin, ...) - feet stay where they stand.
        let (upper, lower) = (a.name()?, a.name()?);
        let gait = Gait {
            seconds: a.number("seconds", 1.0)?,
            travel: a.number("travel", 1.0)?,
            phase: a.number("phase", 0.0)?,
            hip: a.number("hip", 1.0)?,
            foot: a.number("foot", 0.28)?,
            foot_forward: a.number("foot_forward", 0.1)?,
            thigh: a.number("thigh", 0.46)?,
            shin: a.number("shin", 0.38)?,
            lift: a.number("lift", 0.38)?,
            reach: a.number("reach", 0.835)?,
            step: a.number("step", 0.025)?.max(0.001),
        };
        let (up, low) = ik_leg_keys(&upper, &lower, &gait);
        tracks.extend([up, low]);
    } else {
        // hero.turns(clip, part, [[time, rx, ry, rz], ...]) and its sisters.
        let node = a.name()?;
        let Some(Value::List(rows)) = a.positional.next() else {
            return fail(format!("{method}(clip, part, [[time, ...], ...])"));
        };
        let keys = rows.iter().map(|row| key_row(method, row)).collect::<Result<Vec<Key>>>()?;
        tracks.push(Track { node, keys });
    }
    a.finish()?;
    let c = api.plan.character_mut(&hero).ok_or_else(|| ScriptError(format!("unknown character '{hero}'")))?;
    let clip: &mut Clip = c
        .clips
        .get_mut(&clip_name)
        .ok_or_else(|| ScriptError(format!("define hero.clip(\"{clip_name}\", seconds) before hero.{method}(...)")))?;
    for t in tracks {
        match clip.tracks.iter_mut().find(|o| o.node == t.node) {
            Some(old) => {
                old.keys.extend(t.keys);
                old.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
            }
            None => clip.tracks.push(t),
        }
    }
    Ok(Value::None)
}

fn key_row(method: &str, row: &Value) -> Result<Key> {
    let v: Option<Vec<f32>> = match row {
        Value::List(l) => l.iter().map(|v| if let Value::Num(n) = v { Some(*n as f32) } else { None }).collect(),
        _ => None,
    };
    match (method, v.as_deref()) {
        ("keys", Some(&[t, x, y, z, rx, ry, rz])) => Ok(Key::new(t, Vec3::new(x, y, z), Vec3::new(rx, ry, rz))),
        ("shifts", Some(&[t, x, y, z])) => Ok(Key::pos(t, x, y, z)),
        ("turns", Some(&[t, x, y, z])) => Ok(Key::rot(t, x, y, z)),
        ("grows", Some(&[t, s])) => Ok(Key::scale_key(t, s, s, s)),
        _ => {
            let want = match method {
                "keys" => "[time, x, y, z, rx, ry, rz]",
                "shifts" => "[time, x, y, z]",
                "turns" => "[time, rx, ry, rz]",
                _ => "[time, size]",
            };
            fail(format!("{method}: every row must be {want}, got {row:?}"))
        }
    }
}

/// Child numbers on the way to the first part with this name.
fn find(node: &Node, name: &str, way: &mut Vec<usize>) -> bool {
    if node.name == name {
        return true;
    }
    for (i, c) in node.children.iter().enumerate() {
        way.push(i);
        if find(c, name, way) {
            return true;
        }
        way.pop();
    }
    false
}

/// Checks a body, crown or weapon name against the files there are.
pub(crate) fn check_choice(kind: &str, name: &str) -> Result<()> {
    let (prefix, extra) = match kind {
        "body" => ("body_", Some("cluster")),
        "crown" => ("crown_", None),
        _ => ("weapon_", None),
    };
    let mut known = content::names("bodies", prefix);
    known.extend(extra.map(str::to_string));
    if known.iter().any(|k| k == name) {
        return Ok(());
    }
    fail(format!("unknown {kind} '{name}' ({})", known.join("|")))
}

#[cfg(test)]
mod tests {
    use crate::run_killer_script;

    #[test]
    fn a_script_can_add_parts_and_clips_to_a_character() {
        let plan = run_killer_script(
            "let studio = Studio()
             let hero = studio.character(\"H\")
             let head = hero.node().part(\"Head\", ball(0.5), matte(\"red\", roughness = 0.9), at = [0, 2, 0])
             let sizes = [[0.4, 0.6], [0.2, 0.3]]
             for i in range(2) { head.part(\"Hat\" + i, cone(sizes[i][0], sizes[i][1], 24), shiny([0, 0, 1])) }
             hero.node(\"Hat1\").part(\"Tip\", box(0.1, 0.1, 0.1), glowing(\"gold\", [1, 1, 0]))
             hero.clip(\"nod\", 1)
             hero.turns(\"nod\", \"Head\", [[0, 0, 0, 0], [0.5, 0.3, 0, 0], [1, 0, 0, 0]])
             studio.handheld(0, 1)
             studio.play(hero, \"nod\", 1)",
        )
        .unwrap();
        let h = &plan.characters[0];
        assert_eq!(h.node.find("Hat1").unwrap().children[0].name, "Tip");
        assert_eq!(h.node.find("Head").unwrap().material.unwrap().roughness, 0.9);
        assert_eq!(h.clips["nod"].tracks[0].keys.len(), 3);
        assert_eq!((plan.handheld.0, plan.cape.columns), (0.0, 9), "film.killer gives the rest");
    }

    #[test]
    fn mistakes_are_explained() {
        let e = |s: &str| run_killer_script(&format!("let hero = studio.character(\"H\")\n{s}")).unwrap_err().0;
        assert!(e("hero.node(\"Hed\")").contains("line 2: unknown part 'Hed'"));
        assert!(e("hero.node().part(\"A\", matte(\"red\"))").contains("shape, surface"));
        assert!(e("ball(\"x\")").contains("ball: expected 1 sizes"));
        assert!(e("sphere(1, 1000000, 9)").contains("counts from 2 to 512"));
        assert!(
            e("hero.node().part(\"A\", ball(1), matte(\"red\", rougness = 1))").contains("did you mean 'roughness'?")
        );
        assert!(e("let l = [1, 2]\nlet x = l[2]").contains("line 3: there is no item 2 in a list of 2"));
        assert!(e("hero.config(\"crown\", \"silver\")").contains("unknown crown 'silver' (gold|horned|none)"));
        assert!(e("studio.effect_preset(\"x\")").contains("effects.killer"));
        assert!(e("hero.clip(\"a\", 1)\nhero.turns(\"a\", \"Head\", [[0, 1]])").contains("[time, rx, ry, rz]"));
    }
}
