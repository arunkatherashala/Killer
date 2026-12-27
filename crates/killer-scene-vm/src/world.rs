//! World blocks of the language: terrain, sky, scatter, props, weather, bodies,
//! constraints and simulations.
//!
//! ```text
//! world {
//!   terrain "Valley" {
//!     from "meadow"                       // killer/terrains/meadow.killer
//!     seed 7
//!     size 160
//!     hill [0, -20], radius = 25, height = 9
//!     flat [0, 12], radius = 8, blend = 6, level = 1
//!     layer "rock", color = [0.4, 0.38, 0.36], slope = [35, 90], wobble = 6
//!     water 0.4
//!   }
//!   sky "sunset", sun = [6, 250], fog = 0.01
//!   scatter "Trees" { prop "tree"  density 0.01  slope [0, 25]  avoid [0, 12, 10] }
//!   prop "house", at = [4, 10], turn = 30, solid = true
//!   weather "rain", count = 1500, start = 2
//! }
//! body melon { collider "sphere"  bounce 0.3  velocity [0, 0, 4] }
//! body wall { kind "fixed" }
//! constraint "Door" { between door, frame  hinge [0, 1, 0], axis = [0, 1, 0] }
//! simulate "Fall" { duration 6  follow "Push" }
//! shot "One" { duration 6  play "Fall" }
//! ```
//!
//! `simulate` names the clip that receives the keys. Until the simulation has
//! run, that clip is empty. [`write`] gives the text back.

use crate::stage::{list, number, quoted, section, Args};
use crate::timeline::{Open, Word};
use crate::{content, suggest, Interpreter, PlanBuilder, Result, ScriptError, Stmt, Value};
use killer_core::timeline::{Clip, NodeType};
use killer_core::world::*;
use std::fmt::Write;

/// Words that open a block at the start of a script, before a name or a node.
pub(crate) const NAMED: [&str; 2] = ["constraint", "simulate"];
pub(crate) const BLOCKS: [&str; 6] = ["world", "terrain", "scatter", "body", "constraint", "simulate"];

/// Methods of `studio` in `killer/studio/world.killer`.
pub(crate) const STUDIO: [&str; 3] = ["sky_key", "sky_preset", "weather_preset"];

#[derive(Debug)]
pub(crate) enum Part {
    World,
    Terrain(Terrain),
    Scatter(Scatter),
    Body(u64, Body),
    Constraint { name: String, between: Option<(u64, Option<u64>)>, place: Option<Place> },
    Simulate(String, Simulation),
}

type Place = ([f32; 3], Option<[f32; 3]>);

impl Part {
    pub(crate) fn words(&self) -> (&'static str, &'static [&'static str]) {
        match self {
            Part::World => ("a world", &["terrain", "sky", "scatter", "prop", "weather"]),
            Part::Terrain(_) => (
                "a terrain",
                &[
                    "from", "seed", "size", "cells", "height", "base", "noise", "scale", "octaves", "gain", "lod",
                    "hill", "flat", "layer", "water",
                ],
            ),
            Part::Scatter(_) => (
                "a scatter",
                &["prop", "seed", "density", "spacing", "slope", "level", "scale", "variants", "lean", "area", "avoid"],
            ),
            Part::Body(..) => (
                "a body",
                &["kind", "collider", "density", "friction", "bounce", "rolling", "velocity", "spin", "asleep"],
            ),
            Part::Constraint { .. } => ("a constraint", &["between", "ball", "hinge"]),
            Part::Simulate(..) => ("a simulation", &["duration", "rate", "substeps", "gravity", "follow"]),
        }
    }
}

/// What the sky looks like with the sun at one height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyKey {
    pub sun_height: f32,
    pub zenith: [f32; 3],
    pub horizon: [f32; 3],
    pub ground: [f32; 3],
    pub sun: [f32; 3],
    pub sun_power: f32,
    pub ambient: f32,
    pub reflections: f32,
}

/// Content of `killer/studio/world.killer`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presets {
    /// Sorted by the height of the sun.
    pub sky_keys: Vec<SkyKey>,
    pub skies: Vec<Sky>,
    pub weather: Vec<Weather>,
}

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(ScriptError(text.into()))
}

fn named<T: Copy>(what: &str, all: &[(&str, T)], name: &str) -> Result<T> {
    all.iter().find(|(n, _)| *n == name).map(|(_, v)| *v).ok_or_else(|| {
        let known: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
        let hint = suggest(name, known.iter().copied());
        ScriptError(format!("{what}: unknown {name:?}{hint} ({})", known.join(", ")))
    })
}

fn name_of<T: Copy + PartialEq>(all: &[(&'static str, T)], v: T) -> &'static str {
    all.iter().find(|(_, x)| *x == v).map_or("", |(n, _)| n)
}

fn sky_settings(a: &mut Args, d: Sky) -> Result<Sky> {
    Ok(Sky {
        sun: a.vector("sun")?.unwrap_or(d.sun),
        haze: a.number("haze", d.haze)?,
        fog: a.number("fog", d.fog)?,
        fog_start: a.number("fog_start", d.fog_start)?,
        stars: a.number("stars", d.stars)?,
        power: a.number("power", d.power)?,
        preset: d.preset,
    })
}

fn weather_settings(a: &mut Args, d: Weather) -> Result<Weather> {
    Ok(Weather {
        count: a.count("count", d.count)?,
        fall: a.number("fall", d.fall)?,
        wind: a.vector("wind")?.unwrap_or(d.wind),
        sway: a.number("sway", d.sway)?,
        size: a.vector("size")?.unwrap_or(d.size),
        color: a.color("color", d.color)?,
        area: a.vector("area")?.unwrap_or(d.area),
        start: a.number("start", d.start)?,
        seconds: a.number("for", d.seconds)?,
        seed: a.count("seed", d.seed)?,
        preset: d.preset,
    })
}

/// Calls of the content file.
pub(crate) fn studio_call(api: &mut PlanBuilder, method: &str, args: &[Value]) -> Result<Value> {
    if !api.is_content {
        return fail(format!("{method} belongs in killer/studio/world.killer"));
    }
    let mut a = Args::new(method, args)?;
    let p = &mut api.world_presets;
    match method {
        "sky_key" => {
            let Some(Value::Num(height)) = a.positional.next() else { return fail("sky_key: the sun's height first") };
            let key = SkyKey {
                sun_height: *height as f32,
                zenith: a.color("zenith", [0.0; 3])?,
                horizon: a.color("horizon", [0.0; 3])?,
                ground: a.color("ground", [0.0; 3])?,
                sun: a.color("sun", [1.0; 3])?,
                sun_power: a.number("sun_power", 1.0)?,
                ambient: a.number("ambient", 0.3)?,
                reflections: a.number("reflections", 0.5)?,
            };
            let at = p.sky_keys.partition_point(|k| k.sun_height < key.sun_height);
            p.sky_keys.insert(at, key);
        }
        "sky_preset" => {
            let preset = a.name()?;
            let start = Sky { preset, sun: [45.0, 30.0], haze: 0.2, fog: 0.0, fog_start: 0.0, stars: 0.0, power: 1.0 };
            p.skies.push(sky_settings(&mut a, start)?);
        }
        _ => {
            let start = Weather {
                preset: a.name()?,
                count: 1000,
                fall: 5.0,
                wind: [0.0; 2],
                sway: 0.0,
                size: [0.02, 0.02],
                color: [0.8; 3],
                area: [30.0, 16.0],
                start: 0.0,
                seconds: 0.0,
                seed: 1,
            };
            p.weather.push(weather_settings(&mut a, start)?);
        }
    }
    a.finish()?;
    Ok(Value::None)
}

/// Runs a line or block that belongs to a world; `None` when it does not.
pub(crate) fn run(i: &mut Interpreter, w: &Word) -> Option<Result<()>> {
    let word = w.word.as_str();
    match i.api.stage.open.last() {
        None if ["world", "body", "constraint", "simulate"].contains(&word) => {}
        Some(Open::World(p)) => {
            let (place, allowed) = p.words();
            if !allowed.contains(&word) {
                let hint = suggest(word, allowed.iter().copied());
                return Some(fail(format!("'{word}' has no place in {place}{hint}")));
            }
        }
        _ => return None,
    }
    Some(match &w.body {
        Some(body) => block(i, w, body),
        None if BLOCKS.contains(&word) => fail(format!("{word}: expected {{ ... }}")),
        None => line(i, w),
    })
}

fn values(i: &mut Interpreter, w: &Word) -> Result<Vec<Value>> {
    w.args.iter().map(|a| i.expr(a)).collect()
}

fn block(i: &mut Interpreter, w: &Word, body: &[Stmt]) -> Result<()> {
    let values = values(i, w)?;
    let word = w.word.as_str();
    let name = |default: Option<&str>| match (values.as_slice(), default) {
        ([Value::Str(name)], _) => Ok(name.clone()),
        ([], Some(d)) => Ok(d.to_string()),
        _ => fail(format!("{word}: expected a name in quotes")),
    };
    let world = &i.api.stage.stage.world;
    let part = match word {
        "world" if values.is_empty() => Part::World,
        "world" => return fail("world: expected { ... }"),
        "terrain" if world.terrain.is_some() => return fail("there is already a terrain"),
        "terrain" => Part::Terrain(Terrain { name: name(Some("Terrain"))?, ..Terrain::default() }),
        "scatter" => Part::Scatter(Scatter::new(name(None)?, "")),
        "body" => {
            let id = node(i, "body", values.first())?;
            if values.len() > 1 {
                return fail("body: one node, then { ... }");
            }
            if i.api.stage.stage.world.bodies.contains_key(&id) {
                return fail(format!("body: node {id} already has a body"));
            }
            Part::Body(id, Body::default())
        }
        "constraint" => Part::Constraint { name: name(None)?, between: None, place: None },
        _ => {
            let name = name(None)?;
            if world.simulations.contains_key(&name) {
                return fail(format!("simulate {name:?} is defined twice"));
            }
            Part::Simulate(name, Simulation::default())
        }
    };
    i.api.stage.open.push(Open::World(part));
    i.run(body)?;
    let Some(Open::World(part)) = i.api.stage.open.pop() else { unreachable!("pushed above") };
    close(&mut i.api, part)
}

/// Id of a node made before.
fn node(i: &Interpreter, word: &str, v: Option<&Value>) -> Result<u64> {
    match v {
        Some(Value::Num(n)) if i.api.stage.node_type(*n).is_some() => Ok(*n as u64),
        Some(Value::Num(n)) => fail(format!("{word}: {n} is not a node made before")),
        _ => fail(format!("{word}: expected a node made before")),
    }
}

fn close(api: &mut PlanBuilder, part: Part) -> Result<()> {
    let checked = |w: WorldDef| w.check().map_err(ScriptError);
    let stage = &mut api.stage.stage;
    match part {
        Part::World => {}
        Part::Terrain(t) => {
            t.check().map_err(ScriptError)?;
            stage.world.terrain = Some(t);
        }
        Part::Scatter(s) => {
            if s.prop.is_empty() {
                return fail(format!("scatter {:?}: prop \"tree\" is missing", s.name));
            }
            checked(WorldDef { scatters: vec![s.clone()], ..WorldDef::default() })?;
            stage.world.scatters.push(s);
        }
        Part::Body(id, b) => {
            checked(WorldDef { bodies: [(id, b)].into(), ..WorldDef::default() })?;
            stage.world.bodies.insert(id, b);
        }
        Part::Constraint { name, between, place } => {
            let Some((first, second)) = between else {
                return fail(format!("constraint {name:?}: between a, b is missing"));
            };
            let Some((at, axis)) = place else {
                return fail(format!(
                    "constraint {name:?}: ball [x, y, z] or hinge [x, y, z], axis = [...] is missing"
                ));
            };
            let c = Constraint { name, first, second, at, axis };
            let bodies = stage.world.bodies.clone();
            checked(WorldDef { bodies, constraints: vec![c.clone()], ..WorldDef::default() })?;
            stage.world.constraints.push(c);
        }
        Part::Simulate(name, s) => {
            checked(WorldDef { simulations: [(name.clone(), s.clone())].into(), ..WorldDef::default() })?;
            let empty = || Clip { seconds: s.seconds, ..Clip::default() };
            stage.timeline.clips.entry(name.clone()).or_insert_with(empty);
            stage.world.simulations.insert(name, s);
        }
    }
    Ok(())
}

fn line(i: &mut Interpreter, w: &Word) -> Result<()> {
    let word = w.word.as_str();
    let values = values(i, w)?;
    let mut a = Args::new(word, &values)?;
    // Nodes and clips are looked up before the open block is borrowed.
    let mut nodes = Vec::new();
    if word == "between" {
        for v in &values {
            nodes.push(node(i, word, Some(v))?);
        }
    }
    let clip_exists = |n: &str| i.api.stage.stage.timeline.clips.contains_key(n);
    if let ("follow", Some(Value::Str(n))) = (word, values.first()) {
        if !clip_exists(n) {
            let hint = suggest(n, i.api.stage.stage.timeline.clips.keys().map(String::as_str));
            return fail(format!("follow: clip {n:?} does not exist{hint}"));
        }
    }
    let stage = &mut i.api.stage;
    let Some(Open::World(part)) = stage.open.last_mut() else { unreachable!("the word was checked") };
    match part {
        Part::World => return world_line(&mut stage.stage.world, word, a),
        Part::Terrain(t) => match word {
            "from" => {
                let name = a.name()?;
                *t = Terrain { name: std::mem::take(&mut t.name), ..content::terrain(&name)? };
            }
            "seed" => t.seed = whole(&mut a)?,
            "size" => t.size = single(&mut a)?,
            "cells" => t.cells = whole(&mut a)?,
            "height" => t.height = single(&mut a)?,
            "base" => t.base = single(&mut a)?,
            "noise" => t.noise = named("noise", &NOISES, &a.name()?)?,
            "scale" => t.scale = single(&mut a)?,
            "octaves" => t.octaves = whole(&mut a)?,
            "gain" => t.gain = single(&mut a)?,
            "lod" => t.lod = single(&mut a)?,
            "hill" => {
                let at = vector(&mut a)?;
                t.hills.push(Hill { at, radius: a.number("radius", 10.0)?, height: a.number("height", 3.0)? });
            }
            "flat" => t.flats.push(Flat {
                at: vector(&mut a)?,
                radius: a.number("radius", 5.0)?,
                blend: a.number("blend", 5.0)?,
                level: a.number("level", 0.0)?,
            }),
            "layer" => {
                let d = Layer::new(a.name()?);
                let l = Layer {
                    color: a.color("color", d.color)?,
                    roughness: a.number("roughness", d.roughness)?,
                    variation: a.number("variation", d.variation)?,
                    slope: a.vector("slope")?.unwrap_or(d.slope),
                    level: a.vector("level")?.unwrap_or(d.level),
                    wobble: a.number("wobble", d.wobble)?,
                    name: d.name,
                };
                // Changes a layer of the recipe it starts from.
                match t.layers.iter_mut().find(|x| x.name == l.name) {
                    Some(old) => *old = l,
                    None => t.layers.push(l),
                }
            }
            _ => {
                t.water = Some(Water {
                    level: single(&mut a)?,
                    color: a.color("color", WATER.color)?,
                    roughness: a.number("roughness", WATER.roughness)?,
                });
            }
        },
        Part::Scatter(s) => match word {
            "prop" => {
                s.prop = a.name()?;
                content::check_prop(&s.prop)?;
            }
            "seed" => s.seed = whole(&mut a)?,
            "density" => s.density = single(&mut a)?,
            "spacing" => s.spacing = single(&mut a)?,
            "slope" => s.slope = vector(&mut a)?,
            "level" => s.level = vector(&mut a)?,
            "scale" => s.scale = vector(&mut a)?,
            "variants" => s.variants = whole(&mut a)?,
            "lean" => s.lean = single(&mut a)?,
            "area" => s.area = vector(&mut a)?,
            _ => s.avoid.push(vector(&mut a)?),
        },
        Part::Body(_, b) => match word {
            "kind" => b.kind = named("kind", &BODY_KINDS, &a.name()?)?,
            "collider" => b.collider = named("collider", &COLLIDERS, &a.name()?)?,
            "density" => b.density = single(&mut a)?,
            "friction" => b.friction = single(&mut a)?,
            "bounce" => b.bounce = single(&mut a)?,
            "rolling" => b.rolling = single(&mut a)?,
            "velocity" => b.velocity = vector(&mut a)?,
            "spin" => b.spin = vector(&mut a)?,
            _ => match a.positional.next() {
                Some(Value::Num(n)) if *n == 0.0 || *n == 1.0 => b.asleep = *n == 1.0,
                _ => return fail("asleep: true or false"),
            },
        },
        Part::Constraint { between, place, .. } => match word {
            "between" => {
                *between = Some(match nodes.as_slice() {
                    [a] => (*a, None),
                    [a, b] => (*a, Some(*b)),
                    _ => return fail("between: one body (tied to the world) or two"),
                });
                return Ok(());
            }
            "ball" => *place = Some((vector(&mut a)?, None)),
            _ => {
                let at = vector(&mut a)?;
                *place = Some((at, Some(a.vector("axis")?.unwrap_or([0.0, 1.0, 0.0]))));
            }
        },
        Part::Simulate(_, s) => match word {
            "duration" => s.seconds = single(&mut a)?,
            "rate" => s.rate = whole(&mut a)?,
            "substeps" => s.substeps = whole(&mut a)?,
            "gravity" => s.gravity = single(&mut a)?,
            _ => s.follow = Some(a.name()?),
        },
    }
    a.finish()
}

pub const WATER: Water = Water { level: 0.0, color: [0.10, 0.22, 0.28], roughness: 0.08 };

fn world_line(world: &mut WorldDef, word: &str, mut a: Args) -> Result<()> {
    let first = a.name()?;
    match word {
        "sky" => {
            if world.sky.is_some() {
                return fail("there is already a sky");
            }
            let presets = &content::world_presets()?.skies;
            world.sky = Some(sky_settings(&mut a, preset("sky", presets, |s| &s.preset, &first)?)?);
        }
        "weather" => {
            let presets = &content::world_presets()?.weather;
            let w = weather_settings(&mut a, preset("weather", presets, |w| &w.preset, &first)?)?;
            world.weather.push(w);
        }
        _ => {
            content::check_prop(&first)?;
            let d = PropPlace::new(a.text("name")?.unwrap_or(&first), first.clone(), [0.0; 2]);
            world.props.push(PropPlace {
                variant: a.count("variant", d.variant)?,
                at: a.vector("at")?.unwrap_or(d.at),
                lift: a.number("lift", d.lift)?,
                turn: a.number("turn", d.turn)?,
                scale: a.number("scale", d.scale)?,
                solid: a.flag("solid", d.solid)?,
                ..d
            });
        }
    }
    a.finish()?;
    world.check().map_err(ScriptError)
}

fn preset<T: Clone>(what: &str, all: &[T], name: impl Fn(&T) -> &String, wanted: &str) -> Result<T> {
    all.iter().find(|p| name(p) == wanted).cloned().ok_or_else(|| {
        let known: Vec<&str> = all.iter().map(|p| name(p).as_str()).collect();
        let hint = suggest(wanted, known.iter().copied());
        ScriptError(format!("{what}: unknown {wanted:?}{hint} ({})", known.join(", ")))
    })
}

fn single(a: &mut Args) -> Result<f32> {
    match a.positional.next() {
        Some(Value::Num(n)) if (*n as f32).is_finite() => Ok(*n as f32),
        v => a.wrong("a number", v),
    }
}

fn whole(a: &mut Args) -> Result<u32> {
    match a.positional.next() {
        Some(Value::Num(n)) if n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(n) => Ok(*n as u32),
        v => a.wrong("a whole number", v),
    }
}

fn vector<const N: usize>(a: &mut Args) -> Result<[f32; N]> {
    let v = a.positional.next();
    let numbers = v.and_then(|v| if let Value::List(l) = v { Some(l) } else { None }).and_then(|l| {
        let n: Option<Vec<f32>> =
            l.iter().map(|v| if let Value::Num(n) = v { Some(*n as f32) } else { None }).collect();
        <[f32; N]>::try_from(n?).ok().filter(|v| v.iter().all(|v| v.is_finite()))
    });
    match numbers {
        Some(n) => Ok(n),
        None => a.wrong(&format!("a list of {N} numbers"), v),
    }
}

// ------------------------------------------------------------ world -> Killer

/// Lines of one block; settings at their default are left out.
struct Lines<'a> {
    o: &'a mut String,
    indent: &'static str,
}

impl Lines<'_> {
    fn line(&mut self, word: &str, value: &str) {
        let _ = writeln!(self.o, "{}{word} {value}", self.indent);
    }
    fn number(&mut self, word: &str, v: f32, default: f32) {
        if v.to_bits() != default.to_bits() {
            self.line(word, &number(v));
        }
    }
    fn whole(&mut self, word: &str, v: u32, default: u32) {
        if v != default {
            self.line(word, &v.to_string());
        }
    }
    fn list(&mut self, word: &str, v: &[f32], default: &[f32]) {
        if !same(v, default) {
            self.line(word, &list(v));
        }
    }
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.iter().map(|v| v.to_bits()).eq(b.iter().map(|v| v.to_bits()))
}

/// `, name = value` for each setting that is not at its default.
#[derive(Default)]
struct Extra(String);

impl Extra {
    fn number(&mut self, key: &str, v: f32, default: Option<f32>) {
        if default.is_none_or(|d| d.to_bits() != v.to_bits()) {
            let _ = write!(self.0, ", {key} = {}", number(v));
        }
    }
    fn list(&mut self, key: &str, v: &[f32], default: Option<&[f32]>) {
        if default.is_none_or(|d| !same(v, d)) {
            let _ = write!(self.0, ", {key} = {}", list(v));
        }
    }
    fn whole(&mut self, key: &str, v: u32, default: Option<u32>) {
        if default != Some(v) {
            let _ = write!(self.0, ", {key} = {v}");
        }
    }
}

/// The world, bodies and constraints. Simulations follow with [`write_simulations`].
pub(crate) fn write(o: &mut String, w: &WorldDef) {
    let scenery = w.terrain.is_some()
        || w.sky.is_some()
        || !(w.scatters.is_empty() && w.props.is_empty() && w.weather.is_empty());
    section(o, "World", !scenery);
    if scenery {
        o.push_str("world {\n");
        if let Some(t) = &w.terrain {
            write_terrain(o, t);
        }
        if let Some(s) = &w.sky {
            let mut x = Extra::default();
            x.list("sun", &s.sun, None);
            x.number("haze", s.haze, None);
            x.number("fog", s.fog, None);
            x.number("fog_start", s.fog_start, None);
            x.number("stars", s.stars, None);
            x.number("power", s.power, None);
            let _ = writeln!(o, "  sky {}{}", quoted(&s.preset), x.0);
        }
        w.scatters.iter().for_each(|s| write_scatter(o, s));
        for p in &w.props {
            let d = PropPlace::new("", "", [0.0; 2]);
            let mut x = Extra::default();
            if p.name != p.prop {
                let _ = write!(x.0, ", name = {}", quoted(&p.name));
            }
            x.whole("variant", p.variant, Some(d.variant));
            x.list("at", &p.at, None);
            x.number("lift", p.lift, Some(d.lift));
            x.number("turn", p.turn, Some(d.turn));
            x.number("scale", p.scale, Some(d.scale));
            x.0 += if p.solid { ", solid = true" } else { "" };
            let _ = writeln!(o, "  prop {}{}", quoted(&p.prop), x.0);
        }
        for w in &w.weather {
            let mut x = Extra::default();
            x.whole("count", w.count, None);
            x.number("fall", w.fall, None);
            x.list("wind", &w.wind, None);
            x.number("sway", w.sway, None);
            x.list("size", &w.size, None);
            x.list("color", &w.color, None);
            x.list("area", &w.area, None);
            x.number("start", w.start, None);
            x.number("for", w.seconds, None);
            x.whole("seed", w.seed, None);
            let _ = writeln!(o, "  weather {}{}", quoted(&w.preset), x.0);
        }
        o.push_str("}\n");
    }
    section(o, "Bodies", w.bodies.is_empty());
    for (id, b) in &w.bodies {
        let d = Body::default();
        let _ = writeln!(o, "body {id} {{");
        let mut l = Lines { o: &mut *o, indent: "  " };
        if b.kind != d.kind {
            l.line("kind", &quoted(name_of(&BODY_KINDS, b.kind)));
        }
        if b.collider != d.collider {
            l.line("collider", &quoted(name_of(&COLLIDERS, b.collider)));
        }
        l.number("density", b.density, d.density);
        l.number("friction", b.friction, d.friction);
        l.number("bounce", b.bounce, d.bounce);
        l.number("rolling", b.rolling, d.rolling);
        l.list("velocity", &b.velocity, &d.velocity);
        l.list("spin", &b.spin, &d.spin);
        if b.asleep {
            l.line("asleep", "true");
        }
        o.push_str("}\n");
    }
    section(o, "Constraints", w.constraints.is_empty());
    for c in &w.constraints {
        let _ = writeln!(o, "constraint {} {{", quoted(&c.name));
        let between = c.second.map_or(c.first.to_string(), |s| format!("{}, {s}", c.first));
        let mut l = Lines { o: &mut *o, indent: "  " };
        l.line("between", &between);
        match c.axis {
            None => l.line("ball", &list(&c.at)),
            Some(axis) => l.line("hinge", &format!("{}, axis = {}", list(&c.at), list(&axis))),
        }
        o.push_str("}\n");
    }
}

fn write_terrain(o: &mut String, t: &Terrain) {
    let d = Terrain::default();
    let _ = writeln!(o, "  terrain {} {{", quoted(&t.name));
    let mut l = Lines { o: &mut *o, indent: "    " };
    l.whole("seed", t.seed, d.seed);
    l.number("size", t.size, d.size);
    l.whole("cells", t.cells, d.cells);
    l.number("height", t.height, d.height);
    l.number("base", t.base, d.base);
    if t.noise != d.noise {
        l.line("noise", &quoted(name_of(&NOISES, t.noise)));
    }
    l.number("scale", t.scale, d.scale);
    l.whole("octaves", t.octaves, d.octaves);
    l.number("gain", t.gain, d.gain);
    l.number("lod", t.lod, d.lod);
    for h in &t.hills {
        let (radius, height) = (number(h.radius), number(h.height));
        l.line("hill", &format!("{}, radius = {radius}, height = {height}", list(&h.at)));
    }
    for f in &t.flats {
        let (radius, blend, level) = (number(f.radius), number(f.blend), number(f.level));
        l.line("flat", &format!("{}, radius = {radius}, blend = {blend}, level = {level}", list(&f.at)));
    }
    for layer in &t.layers {
        let d = Layer::new("");
        let mut x = Extra::default();
        x.list("color", &layer.color, None);
        x.number("roughness", layer.roughness, Some(d.roughness));
        x.number("variation", layer.variation, Some(d.variation));
        x.list("slope", &layer.slope, Some(&d.slope));
        x.list("level", &layer.level, Some(&d.level));
        x.number("wobble", layer.wobble, Some(d.wobble));
        l.line("layer", &format!("{}{}", quoted(&layer.name), x.0));
    }
    if let Some(w) = &t.water {
        let mut x = Extra::default();
        x.list("color", &w.color, Some(&WATER.color));
        x.number("roughness", w.roughness, Some(WATER.roughness));
        l.line("water", &format!("{}{}", number(w.level), x.0));
    }
    o.push_str("  }\n");
}

fn write_scatter(o: &mut String, s: &Scatter) {
    let d = Scatter::new("", "");
    let _ = writeln!(o, "  scatter {} {{", quoted(&s.name));
    let mut l = Lines { o: &mut *o, indent: "    " };
    l.line("prop", &quoted(&s.prop));
    l.whole("seed", s.seed, d.seed);
    l.number("density", s.density, d.density);
    l.number("spacing", s.spacing, d.spacing);
    l.list("slope", &s.slope, &d.slope);
    l.list("level", &s.level, &d.level);
    l.list("scale", &s.scale, &d.scale);
    l.whole("variants", s.variants, d.variants);
    l.number("lean", s.lean, d.lean);
    l.list("area", &s.area, &d.area);
    s.avoid.iter().for_each(|a| l.line("avoid", &list(a)));
    o.push_str("  }\n");
}

/// Written after the clips, which hold the keys.
pub(crate) fn write_simulations(o: &mut String, w: &WorldDef) {
    section(o, "Simulations (their keys are in the clips of the same name)", w.simulations.is_empty());
    for (name, s) in &w.simulations {
        let d = Simulation::default();
        let _ = writeln!(o, "simulate {} {{", quoted(name));
        let mut l = Lines { o: &mut *o, indent: "  " };
        l.line("duration", &number(s.seconds));
        l.whole("rate", s.rate, d.rate);
        l.whole("substeps", s.substeps, d.substeps);
        l.number("gravity", s.gravity, d.gravity);
        if let Some(f) = &s.follow {
            l.line("follow", &quoted(f));
        }
        o.push_str("}\n");
    }
}

/// A node that can carry a body.
pub fn can_have_body(t: NodeType) -> bool {
    matches!(t, NodeType::Object | NodeType::Group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_killer_stage;

    const SET: &str = "let melon = studio.object(\"Melon\", shape = \"sphere\")
let wall = studio.object(\"Wall\", shape = \"cube\")
let sun = studio.light(\"Sun\")
";
    const WORLD: &str = r#"
world {
  terrain "Valley" {
    from "meadow"
    seed 7
    size 160
    hill [0, -20], radius = 25, height = 9
    flat [0, 12], radius = 8, blend = 6, level = 1
    layer "rock", color = [0.4, 0.38, 0.36], slope = [35, 90], wobble = 6
    water 0.4
  }
  sky "sunset", sun = [6, 250], fog = 0.01
  scatter "Trees" {
    prop "tree"
    density 0.01
    for i in range(2) { avoid [i * 10, 12, 10] }
  }
  prop "house", at = [4, 10], turn = 30, solid = true
  prop "rock", name = "Big \"rock\"", at = [1, 2], scale = 3
  weather "rain", count = 1500, start = 2
}
body melon { collider "sphere"  bounce 0.3  velocity [0, 0, 4] }
body wall { kind "moved" }
constraint "Rope" { between melon, wall  ball [0, 3, 0] }
constraint "Door" { hinge [0, 1, 0], axis = [0, 0, 1]  between wall }
clip "Push" { duration 2  track position of wall { key 0, [0, 0, 0] } }
simulate "Fall" { duration 6  follow "Push" }
shot "One" { duration 6  play "Fall" }
"#;

    #[test]
    fn w13_blocks_become_a_world_and_go_back() {
        let s = run_killer_stage(&format!("{SET}{WORLD}")).unwrap();
        let w = &s.world;
        let t = w.terrain.as_ref().unwrap();
        assert_eq!((t.name.as_str(), t.seed, t.size, t.scale), ("Valley", 7, 160.0, 70.0));
        let layers: Vec<&str> = t.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(layers, ["grass", "dry grass", "earth", "rock"], "rock was changed, not added");
        assert_eq!(t.layers[3].slope, [35.0, 90.0]);
        assert_eq!(w.scatters[0].avoid, vec![[0.0, 12.0, 10.0], [10.0, 12.0, 10.0]]);
        assert_eq!(w.sky.as_ref().unwrap().sun, [6.0, 250.0]);
        assert_eq!(w.weather[0].fall, 11.0);
        assert_eq!(w.bodies[&2].kind, BodyKind::Moved);
        assert_eq!(w.constraints[1].axis, Some([0.0, 0.0, 1.0]));
        assert!(s.timeline.clips["Fall"].tracks.is_empty() && s.timeline.clips["Fall"].seconds == 6.0);
        let text = s.to_killer();
        let back = run_killer_stage(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_killer(), text);
    }

    #[test]
    fn a_world_alone_is_a_script() {
        assert!(crate::run_killer_script("world { sky \"day\" }").is_ok());
        // The words stay free for scripts.
        let s =
            run_killer_stage("let body = 2\nlet world = body + 1\nstudio.group(\"g\", at = [body, world, 0])").unwrap();
        assert_eq!(s.nodes[0].position, [2.0, 3.0, 0.0]);
    }

    #[test]
    fn w13_mistakes_name_their_line() {
        let e = |src: &str| {
            let e = run_killer_stage(&format!("{SET}{src}")).expect_err(src).0;
            let (line, rest) =
                e.strip_prefix("line ").and_then(|r| r.split_once(": ")).unwrap_or_else(|| panic!("{e}"));
            format!("{}: {rest}", line.parse::<usize>().unwrap() - SET.lines().count())
        };
        assert_eq!(e("world {\n terain { }\n}"), "2: 'terain' has no place in a world, did you mean 'terrain'?");
        assert!(e("world {\n terrain {\n  sede 4\n }\n}").starts_with("3: 'sede' has no place in a terrain"));
        assert!(e("world {\n terrain { cells 100 }\n}").contains("multiple of 64"));
        assert!(e("world {\n terrain { from \"meadw\" }\n}").contains("did you mean 'meadow'?"));
        assert!(e("world {\n terrain { noise \"rigded\" }\n}").contains("did you mean 'ridged'?"));
        assert!(e("world {\n sky \"sunst\"\n}").starts_with("2: sky: unknown \"sunst\", did you mean 'sunset'?"));
        assert!(e("world {\n sky \"day\", foog = 1\n}").contains("did you mean 'fog'?"));
        assert!(e("world {\n sky \"day\"\n sky \"day\"\n}").starts_with("3: there is already a sky"));
        assert!(e("world {\n scatter \"a\" { density 1 }\n}").contains("prop \"tree\" is missing"));
        assert!(e("world {\n scatter \"a\" { prop \"tre\" }\n}").contains("did you mean 'tree'?"));
        assert!(e("world {\n prop \"house\", at = [1]\n}").contains("a list of 2 numbers"));
        assert!(e("body 77 { }").contains("77 is not a node made before"));
        assert!(e("body melon {\n bounce 2\n}").contains("bounce 0 to 1"));
        assert!(e("body melon {\n collider \"spere\"\n}").contains("did you mean 'sphere'?"));
        assert!(e("body melon { }\nbody melon { }").starts_with("2: body: node 1 already has a body"));
        assert!(e("constraint \"c\" { ball [0, 0, 0] }").contains("between a, b is missing"));
        assert!(e("constraint \"c\" { ball [0, 0, 0]  between melon }").contains("node 1 has no body"));
        assert!(e("simulate \"s\" { duration 0 }").contains("more than 0"));
        assert!(e("simulate \"s\" {\n follow \"x\"\n}").starts_with("2: follow: clip \"x\" does not exist"));
        assert!(e("world { sky \"day\"").contains("unterminated"));
        assert!(e("studio.sky_key(3)").contains("belongs in killer/studio/world.killer"));
    }

    #[test]
    fn w13_cut_text_never_panics() {
        let text = format!("{SET}{WORLD}");
        for cut in (0..text.len()).filter(|c| text.is_char_boundary(*c)) {
            let _ = run_killer_stage(&text[..cut]);
            let _ = run_killer_stage(&text[cut..]);
        }
    }

    #[test]
    fn every_prop_terrain_and_sky_file_works() {
        for name in content::names("props", "") {
            for variant in 0..6 {
                assert!(content::prop(&name, variant).unwrap().count_nodes() > 1, "{name}");
            }
        }
        for name in content::names("terrains", "") {
            content::terrain(&name).unwrap().check().unwrap();
        }
        let p = content::world_presets().unwrap();
        assert!(p.skies.len() >= 3 && p.weather.len() >= 2 && p.sky_keys.len() >= 3);
    }
}
