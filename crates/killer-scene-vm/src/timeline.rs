//! Timeline blocks of the language: clips, tracks, shots and the movie.
//!
//! ```text
//! clip "Hop" {
//!   duration 1.2
//!   track position of hero {
//!     key 0, [0, 0, 0], ease_out
//!     key 0.6, [0, 1, 0], bezier(0.4, 0, 0.8, 1)
//!     key 1.2, [0, 0, 0]
//!   }
//!   track roughness of material paint {
//!     key 0, 0.2
//!     key 1, 0.9
//!   }
//! }
//! shot "Hello" {
//!   camera wide
//!   duration 4
//!   play "Hop", loop
//!   play "Wave", at = 1, from = 0.2, for = 2, speed = 1.5, weight = 0.8, fade_in = 0.3, fade_out = 0.3
//!   play "Shake", add
//!   backdrop "radial", center = "purple", edge = [0.1, 0, 0.2]
//!   effect "Rocks", debris = 20, at = [0, 1, 0], start = 0.5, for = 3
//!   caption "Long ago..." at 0.5 for 2 {
//!     style "subtitle"
//!     size 0.06
//!     position [0.5, 0.85]
//!     color "gold"
//!     enter "rise", 0.4
//!     leave "fade", 0.3
//!   }
//! }
//! caption "The end" at "Hello"/3
//! movie {
//!   frame_rate 30
//!   duration 7.5
//!   shot "Hello"
//!   dissolve 0.5
//!   shot "Close" { duration 4  camera near }
//!   card "end", "The End", "Thank you", duration = 3
//! }
//! ```
//!
//! `start` of an effect and `at` of a caption count from the start of the shot,
//! so both follow when the shot moves. `empty` in a shot hides the scene.
//! Styles and cards are files (`killer/libs/captions.killer`, `killer/cards`).
//!
//! Inside a block a line is a word and its values, separated by commas; loops,
//! variables and calls work there too. [`write`] gives the text back.

use crate::stage::{number, quoted, Args};
use crate::{suggest, Expr, Interpreter, Result, ScriptError, Stmt, Value};
use killer_core::audio::{AudioTrack, Mix, Sound};
use killer_core::timeline::*;
use std::fmt::Write;

/// Words that may open a block.
pub(crate) const BLOCKS: [&str; 12] =
    ["clip", "track", "shot", "movie", "caption", "sound", "audio", "mix", "rig", "weights", "pose", "cycle"];

/// Words that start a block or line outside of blocks when text follows.
pub(crate) const NAMED: [&str; 8] = ["clip", "shot", "caption", "card", "sound", "audio", "rig", "cycle"];

/// One line inside a timeline block, or a whole block.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Word {
    pub word: String,
    /// For `track`: the property, `"node"` or `"material"`, and which one.
    pub args: Vec<Expr>,
    pub body: Option<Vec<Stmt>>,
}

/// The blocks around the line that runs.
#[derive(Debug)]
pub(crate) enum Open {
    Clip(Clip),
    Track(TrackId, Vec<Key>),
    Shot(Shot),
    /// With the shot it names, and whether it has settings already.
    Caption {
        caption: Box<Caption>,
        shot: Option<String>,
        changed: bool,
    },
    Movie { frame_rate: Option<u32>, seconds: Option<f32>, dissolve: Option<f32> },
    Sound(Sound),
    Audio(AudioTrack),
    Mix(Mix),
    /// See [`crate::world`].
    World(crate::world::Part),
}

impl Open {
    fn words(&self) -> (&'static str, &'static [&'static str]) {
        match self {
            Open::Clip(_) => ("a clip", &["duration", "track", "pose"]),
            Open::Track(..) => ("a track", &["key"]),
            Open::Shot(_) => (
                "a shot",
                &["camera", "duration", "play", "backdrop", "world_light", "effect", "caption", "empty"],
            ),
            Open::Caption { .. } => ("a caption", &CAPTION),
            Open::Movie { .. } => ("a movie", &["frame_rate", "duration", "shot", "cut", "dissolve", "card"]),
            Open::Sound(_) => ("a sound", &["duration", "tone", "noise"]),
            Open::Audio(_) => ("an audio track", &["bus", "gain", "pan", "play"]),
            Open::Mix(_) => ("a mix", &["music", "effects", "voice", "master"]),
            Open::World(p) => p.words(),
        }
    }
}

const CAPTION: [&str; 13] = [
    "style",
    "font",
    "size",
    "weight",
    "position",
    "width",
    "align",
    "color",
    "outline",
    "outline_color",
    "plate",
    "enter",
    "leave",
];

/// Every word, for hints.
pub(crate) const WORDS: [&str; 35] = [
    "effect",
    "caption",
    "card",
    "empty",
    "clip",
    "track",
    "shot",
    "movie",
    "key",
    "duration",
    "camera",
    "play",
    "backdrop",
    "world_light",
    "frame_rate",
    "cut",
    "dissolve",
    "sound",
    "audio",
    "mix",
    "tone",
    "noise",
    "bus",
    "gain",
    "pan",
    "music",
    "effects",
    "voice",
    "master",
    "rig",
    "bone",
    "weights",
    "ik",
    "pose",
    "cycle",
];

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(ScriptError(text.into()))
}

pub(crate) fn run(i: &mut Interpreter, w: &Word) -> Result<()> {
    if crate::rigging::takes(i, &w.word) {
        return crate::rigging::run(i, w);
    }
    if let Some(done) = crate::world::run(i, w) {
        return done;
    }
    const TOP: &[&str] = &["clip", "shot", "movie", "caption", "card", "sound", "audio", "mix", "rig", "cycle"];
    let (place, allowed) = i.api.stage.open.last().map_or(("the script", TOP), Open::words);
    let word = w.word.as_str();
    if !allowed.contains(&word) {
        let hint = suggest(word, allowed.iter().copied());
        return fail(format!("'{word}' has no place in {place}{hint}"));
    }
    match (&w.body, word) {
        (None, "clip" | "track" | "movie" | "sound" | "audio" | "mix") => return fail(format!("{word}: expected {{ ... }}")),
        (Some(body), _) => return block(i, w, body),
        _ => {}
    }
    if word != "duration" && matches!(i.api.stage.open.last(), Some(Open::Sound(_) | Open::Audio(_) | Open::Mix(_))) {
        return crate::audio::line(i, word, &w.args);
    }
    match word {
        "key" => return key(i, &w.args),
        "play" => return play(i, &w.args),
        // Without a block: all settings at their default.
        "caption" => return block(i, w, &[]),
        _ => {}
    }
    let values: Vec<Value> = w.args.iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
    let mut a = Args::new(word, &values)?;
    if word == "card" {
        return card(i, a);
    }
    if let Some(Open::Caption { .. }) = i.api.stage.open.last() {
        return caption_word(i, word, &values);
    }
    if word == "effect" {
        let e = i.api.stage.effect(&mut a)?;
        a.finish()?;
        let Some(Open::Shot(s)) = i.api.stage.open.last_mut() else { unreachable!("the word was checked") };
        s.effects.push(e);
        return Ok(());
    }
    let single = |what: &str| match values.as_slice() {
        [Value::Num(n)] if (*n as f32).is_finite() => Ok(*n),
        _ => fail(format!("{word}: expected {what}")),
    };
    let stage = &mut i.api.stage;
    let is_camera = matches!(values.first(), Some(Value::Num(id)) if stage.node_type(*id) == Some(NodeType::Camera));
    match (stage.open.last_mut(), word) {
        (Some(Open::Clip(c)), "duration") => c.seconds = positive(word, single("seconds")?)?,
        (Some(Open::Sound(s)), "duration") => s.seconds = positive(word, single("seconds")?)?,
        (Some(Open::Shot(s)), "duration") => s.seconds = positive(word, single("seconds")?)?,
        (Some(Open::Shot(s)), "camera") => {
            let id = single("a camera made before")?;
            if !is_camera {
                return fail(format!("camera: {id} is not a camera made before"));
            }
            s.camera = Some(id as u64);
        }
        (Some(Open::Shot(s)), "empty") => {
            s.empty = true;
            a.finish()?;
        }
        (Some(Open::Shot(s)), "backdrop") => {
            s.backdrop = Some(crate::stage::backdrop(&mut a)?);
            a.finish()?;
        }
        (Some(Open::Shot(s)), "world_light") => {
            s.world_light = Some(crate::stage::world_light(&mut a)?);
            a.finish()?;
        }
        (Some(Open::Movie { frame_rate, .. }), "frame_rate") => match single("frames per second")? {
            n if n.fract() == 0.0 && (1.0..=1000.0).contains(&n) => *frame_rate = Some(n as u32),
            n => return fail(format!("frame_rate: a whole number from 1 to 1000, got {n}")),
        },
        (Some(Open::Movie { seconds, .. }), "duration") => *seconds = Some(positive(word, single("seconds")?)?),
        (Some(Open::Movie { dissolve, .. }), "dissolve") => *dissolve = Some(positive(word, single("seconds")?)?),
        (Some(Open::Movie { dissolve, .. }), "cut") => *dissolve = None,
        (Some(Open::Movie { dissolve, .. }), "shot") => {
            let [Value::Str(name)] = values.as_slice() else { return fail("shot: expected a name in quotes") };
            let dissolve = dissolve.take().unwrap_or(0.0);
            if !stage.stage.timeline.shots.contains_key(name) {
                let hint = suggest(name, stage.stage.timeline.shots.keys().map(String::as_str));
                return fail(format!("shot {name:?} does not exist{hint}"));
            }
            stage.stage.timeline.cuts.push(Cut { shot: name.clone(), dissolve });
        }
        // A shot outside the movie, without a body.
        _ => return fail(format!("{word}: expected {{ ... }}")),
    }
    Ok(())
}

fn positive(word: &str, n: f64) -> Result<f32> {
    let v = n as f32;
    if v > 0.0 && v.is_finite() {
        Ok(v)
    } else {
        fail(format!("{word}: must be more than 0, got {n}"))
    }
}

/// One setting of a caption.
fn caption_word(i: &mut Interpreter, word: &str, values: &[Value]) -> Result<()> {
    let Some(Open::Caption { caption: c, changed, .. }) = i.api.stage.open.last_mut() else {
        unreachable!("checked by the caller")
    };
    let number = || match values {
        [Value::Num(n)] if (*n as f32).is_finite() => Ok(*n as f32),
        _ => fail(format!("{word}: expected a number")),
    };
    let text = || match values {
        [Value::Str(s)] => Ok(s.as_str()),
        _ => fail(format!("{word}: expected a name in quotes")),
    };
    let numbers = |list: &Value, n: usize| match list {
        Value::List(l) if l.len() == n => {
            let v = l.iter().map(|v| if let Value::Num(n) = v { Some(*n as f32) } else { None });
            v.collect::<Option<Vec<f32>>>().filter(|v| v.iter().all(|v| v.is_finite()))
        }
        _ => None,
    };
    let color = || match values {
        [Value::Str(s)] => {
            crate::content::check_color(s).map_err(|e| ScriptError(format!("{word}: {}", e.0)))?;
            crate::content::color(s).map(|c| [c.r, c.g, c.b])
        }
        [list] => match numbers(list, 3).as_deref() {
            Some([r, g, b]) => Ok([*r, *g, *b]),
            _ => fail(format!("{word}: expected a colour name or a list of 3 numbers")),
        },
        _ => fail(format!("{word}: expected a colour name or a list of 3 numbers")),
    };
    let entrance = || {
        let (name, seconds) = match values {
            [Value::Str(s)] => (s, 0.3),
            [Value::Str(s), Value::Num(n)] => (s, *n as f32),
            _ => return fail(format!("{word}: expected a movement and seconds, as in {word} \"fade\", 0.3")),
        };
        let motion = known(word, name, &MOTIONS)?;
        Ok(Entrance { motion, seconds: if motion == Motion::Cut { 0.0 } else { seconds } })
    };
    match word {
        "style" => {
            if *changed {
                return fail("style: write it before the other settings, which change it");
            }
            **c = c.styled(crate::content::caption_style(text()?)?);
        }
        "font" => c.font = text()?.into(),
        "size" => c.size = number()?,
        "weight" => c.weight = number()?,
        "position" => match values {
            [list] => match numbers(list, 2).as_deref() {
                Some([x, y]) => c.position = [*x, *y],
                _ => return fail("position: expected [x, y], parts of the picture's width and height"),
            },
            _ => return fail("position: expected [x, y], parts of the picture's width and height"),
        },
        "width" => c.width = number()?,
        "align" => c.align = known(word, text()?, &ALIGNS)?,
        "color" => c.color = color()?,
        "outline" => c.outline = number()?,
        "outline_color" => c.outline_color = color()?,
        "plate" => c.plate = number()?,
        "enter" => c.enter = entrance()?,
        _ => c.leave = entrance()?,
    }
    *changed = true;
    check_caption(c).map_err(ScriptError)
}

fn known<T: Copy>(word: &str, name: &str, all: &[(&'static str, T)]) -> Result<T> {
    all.iter().find(|(n, _)| *n == name).map(|(_, v)| *v).ok_or_else(|| {
        let names: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
        let hint = match suggest(name, names.iter().copied()) {
            h if h.is_empty() => format!(" ({})", names.join(", ")),
            h => h,
        };
        ScriptError(format!("{word}: unknown {name:?}{hint}"))
    })
}

/// `card "title", "Name", "line below", duration = 4`: a shot made by a file
/// of `killer/cards`.
fn card(i: &mut Interpreter, mut a: Args) -> Result<()> {
    let kind = a.name()?;
    let mut line = || match a.positional.next() {
        None => Ok(String::new()),
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(v) => fail(format!("card: the lines are text, got {v:?}")),
    };
    let (first, second) = (line()?, line()?);
    let seconds = a.optional("duration")?;
    a.finish()?;
    let (name, mut shot) = crate::content::card(&kind, &first, &second)?;
    if let Some(s) = seconds {
        shot = shot.stretched(positive("duration", s.into())?);
    }
    let stage = &mut i.api.stage;
    let shots = &mut stage.stage.timeline.shots;
    let free = (1..).map(|n| if n == 1 { name.clone() } else { format!("{name} {n}") });
    let name = free.into_iter().find(|n| !shots.contains_key(n)).expect("some number is free");
    shots.insert(name.clone(), shot);
    if let Some(Open::Movie { dissolve, .. }) = stage.open.last_mut() {
        let dissolve = dissolve.take().unwrap_or(0.0);
        stage.stage.timeline.cuts.push(Cut { shot: name, dissolve });
    }
    Ok(())
}

fn block(i: &mut Interpreter, w: &Word, body: &[Stmt]) -> Result<()> {
    let name = match w.word.as_str() {
        "caption" => {
            let values: Vec<Value> = w.args.iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
            let mut a = Args::new("caption", &values)?;
            let caption = Caption {
                text: a.name()?,
                at: a.number("at", 0.0)?,
                seconds: a.optional("for")?,
                ..Caption::default()
            };
            let shot = a.text("shot")?.map(str::to_string);
            a.finish()?;
            check_caption(&caption).map_err(|e| ScriptError(format!("caption: {e}")))?;
            let inside = matches!(i.api.stage.open.last(), Some(Open::Shot(_)));
            match &shot {
                Some(s) if inside => {
                    return fail(format!("caption: inside a shot write the time alone, without {s:?}/"));
                }
                None if !inside => return fail("caption: name the shot, as in caption \"text\" at \"Shot 1\"/0.5"),
                Some(s) if !i.api.stage.stage.timeline.shots.contains_key(s) => {
                    let hint = suggest(s, i.api.stage.stage.timeline.shots.keys().map(String::as_str));
                    return fail(format!("caption: shot {s:?} does not exist{hint}"));
                }
                _ => {}
            }
            i.api.stage.open.push(Open::Caption { caption: Box::new(caption), shot, changed: false });
            String::new()
        }
        "track" => {
            let id = track(i, &w.args)?;
            i.api.stage.open.push(Open::Track(id, Vec::new()));
            String::new()
        }
        "movie" => {
            if !i.api.stage.stage.timeline.cuts.is_empty() {
                return fail("there is already a movie");
            }
            i.api.stage.open.push(Open::Movie { frame_rate: None, seconds: None, dissolve: None });
            String::new()
        }
        "mix" => {
            if i.api.stage.stage.timeline.audio.mix != Mix::default() {
                return fail("there is already a mix");
            }
            i.api.stage.open.push(Open::Mix(Mix::default()));
            String::new()
        }
        word => {
            let values: Vec<Value> = w.args.iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
            let [Value::Str(name)] = values.as_slice() else {
                return fail(format!("{word}: expected a name in quotes"));
            };
            let t = &i.api.stage.stage.timeline;
            let taken = match word {
                "clip" => t.clips.contains_key(name),
                "sound" => t.audio.sounds.contains_key(name),
                "audio" => t.audio.tracks.contains_key(name),
                _ => t.shots.contains_key(name),
            };
            if taken {
                return fail(format!("{word} {name:?} is defined twice"));
            }
            i.api.stage.open.push(match word {
                "clip" => Open::Clip(Clip { seconds: 0.0, ..Clip::default() }),
                "sound" => Open::Sound(Sound::default()),
                "audio" => Open::Audio(AudioTrack::default()),
                _ => Open::Shot(Shot::new(0.0)),
            });
            name.clone()
        }
    };
    i.run(body)?;
    let open = i.api.stage.open.pop().expect("pushed above");
    close(i, open, name)
}

fn close(i: &mut Interpreter, open: Open, name: String) -> Result<()> {
    let stage = &mut i.api.stage;
    match open {
        Open::Track(id, keys) => {
            check_keys(id.property, &keys).map_err(ScriptError)?;
            let Some(Open::Clip(clip)) = stage.open.last_mut() else { unreachable!("tracks open inside clips") };
            if clip.tracks.insert(id, keys).is_some() {
                return fail(format!("track {}: this clip already has this track", id.property.name()));
            }
        }
        Open::Caption { caption, shot, .. } => {
            let to = match (&shot, stage.open.last_mut()) {
                (None, Some(Open::Shot(s))) => s,
                (Some(name), _) => match stage.stage.timeline.shots.get_mut(name) {
                    Some(s) => s,
                    None => return fail(format!("caption: shot {name:?} does not exist")),
                },
                _ => unreachable!("checked when it was opened"),
            };
            to.captions.push(*caption);
        }
        Open::Clip(mut clip) => {
            crate::rigging::finish_clip(stage, &mut clip)?;
            if clip.seconds == 0.0 {
                // Without a duration a clip ends at its last key.
                clip.seconds = clip.tracks.values().flatten().map(|k| k.time).fold(0.0, f32::max);
            }
            check_clip(&clip).map_err(|e| ScriptError(format!("clip {name:?}: {e}")))?;
            stage.stage.timeline.clips.insert(name, clip);
        }
        Open::Sound(s) => crate::audio::close_sound(i, name, s)?,
        Open::Audio(t) => drop(stage.stage.timeline.audio.tracks.insert(name, t)),
        Open::Mix(m) => stage.stage.timeline.audio.mix = m,
        Open::Shot(shot) => {
            if shot.seconds == 0.0 {
                return fail(format!("shot {name:?}: duration is missing"));
            }
            // Written inside the movie block, it is also shown there.
            if let Some(Open::Movie { dissolve, .. }) = stage.open.last_mut() {
                let dissolve = dissolve.take().unwrap_or(0.0);
                stage.stage.timeline.cuts.push(Cut { shot: name.clone(), dissolve });
            }
            stage.stage.timeline.shots.insert(name, shot);
        }
        Open::World(_) => unreachable!("closed in crate::world"),
        Open::Movie { frame_rate, seconds, dissolve } => {
            if dissolve.is_some() {
                return fail("dissolve: there is no shot after it");
            }
            stage.stage.timeline.check_shots().map_err(ScriptError)?;
            let mut picture = stage.stage.picture.unwrap_or_default();
            picture.fps = frame_rate.unwrap_or(picture.fps);
            if let Some(want) = seconds {
                let is = stage.stage.timeline.seconds();
                if (is - want).abs() > 0.5 / picture.fps as f32 {
                    return fail(format!("movie: duration is {want} s, but its shots take {is} s"));
                }
                picture.frames = ((want * picture.fps as f32).round() as u32).max(1);
            }
            if frame_rate.is_some() || seconds.is_some() {
                stage.stage.picture = Some(picture);
            }
        }
    }
    Ok(())
}

fn track(i: &mut Interpreter, args: &[Expr]) -> Result<TrackId> {
    let [Expr::Str(name), Expr::Str(what), of] = args else { return fail("track: expected 'track position of ...'") };
    let material = what == "material";
    let property = if material { Property::of_material(name) } else { Property::of_node(name) };
    let Some(property) = property else {
        // A material setting on a node is the likely mistake.
        let hint = match suggest(name, Property::names(material).into_iter()) {
            h if h.is_empty() && !material && Property::of_material(name).is_some() => {
                format!(", for a material write 'track {name} of material ...'")
            }
            h => h,
        };
        return fail(format!("track: unknown property '{name}'{hint}"));
    };
    let Value::Num(id) = i.expr(of)? else { return fail(format!("track {name}: 'of' needs an item made before")) };
    let stage = &i.api.stage;
    let target = if material {
        if !stage.has_material(id) {
            return fail(format!("track {name}: material {id} does not exist"));
        }
        Target::Material(id as u64)
    } else {
        match stage.node_type(id) {
            None => return fail(format!("track {name}: {id} is not a node made before")),
            Some(t) if !property.fits(t) => {
                let kind = format!("{t:?}").to_lowercase();
                return fail(format!("track {name}: node {id} is of type {kind} and has no {name}"));
            }
            Some(_) => Target::Node(id as u64),
        }
    };
    Ok(TrackId { target, property })
}

fn key(i: &mut Interpreter, args: &[Expr]) -> Result<()> {
    let Some(Open::Track(id, _)) = i.api.stage.open.last() else { unreachable!("the word was checked") };
    let property = id.property;
    if !(2..=3).contains(&args.len()) {
        return fail("key: expected 'key time, value' or 'key time, value, ease_in_out'");
    }
    let time = match i.expr(&args[0])? {
        Value::Num(n) if n >= 0.0 && (n as f32).is_finite() => n as f32,
        v => return fail(format!("key: the time must be 0 or more seconds, got {v:?}")),
    };
    let value = i.expr(&args[1])?;
    let value = key_value(property, &value)
        .ok_or_else(|| ScriptError(format!("key: {} needs {}, got {value:?}", property.name(), wanted(property))))?;
    let ease = args.get(2).map_or(Ok(Ease::Linear), |e| ease(i, e))?;
    let Some(Open::Track(_, keys)) = i.api.stage.open.last_mut() else { unreachable!("still open") };
    let at = keys.partition_point(|k| k.time < time);
    if keys.get(at).is_some_and(|k| k.time == time) {
        return fail(format!("key: there are two keys at {time} s"));
    }
    keys.insert(at, Key { time, value, ease });
    Ok(())
}

pub(crate) fn wanted(p: Property) -> &'static str {
    match p {
        Property::Rotation => "three angles in degrees (or a quaternion of 4 numbers)",
        Property::Scale => "a number or a list of 3 numbers",
        Property::Color | Property::Emissive => "a colour name or a list of 3 numbers",
        Property::Visible => "true or false",
        p if p.width() == 3 => "a list of 3 numbers",
        _ => "a number",
    }
}

pub(crate) fn key_value(p: Property, v: &Value) -> Option<[f32; 4]> {
    let finite = |n: &f64| Some(*n as f32).filter(|v| v.is_finite());
    let list = |items: &[Value]| -> Option<Vec<f32>> {
        items.iter().map(|v| if let Value::Num(n) = v { finite(n) } else { None }).collect()
    };
    match (p, v) {
        (Property::Rotation, Value::List(items)) => match list(items)?.as_slice() {
            [x, y, z] => Some(crate::stage::turned([*x, *y, *z])),
            [x, y, z, w] => Some([*x, *y, *z, *w]),
            _ => None,
        },
        (Property::Color | Property::Emissive, Value::Str(s)) => {
            crate::content::color(s).ok().map(|c| vector([c.r, c.g, c.b]))
        }
        (Property::Scale, Value::Num(n)) => finite(n).map(|n| vector([n; 3])),
        (p, Value::List(items)) if p.width() == 3 => {
            let v = list(items)?;
            Some(vector(v.try_into().ok()?))
        }
        (p, Value::Num(n)) if p.width() == 1 => finite(n).map(killer_core::timeline::number),
        _ => None,
    }
}

pub(crate) fn ease(i: &mut Interpreter, e: &Expr) -> Result<Ease> {
    match e {
        Expr::Var(name) => match EASES.iter().find(|(n, _)| n == name) {
            Some((_, e)) => Ok(*e),
            None => {
                let hint = suggest(name, EASES.iter().map(|(n, _)| *n).chain(["bezier"]));
                fail(format!("key: unknown way to move '{name}'{hint}"))
            }
        },
        Expr::Call { callee, args } if **callee == Expr::Var("bezier".into()) => {
            let v: Vec<Value> = args.iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
            let c: Option<Vec<f32>> =
                v.iter().map(|v| if let Value::Num(n) = v { Some(*n as f32) } else { None }).collect();
            match c.and_then(|c| <[f32; 4]>::try_from(c).ok()).map(Ease::Bezier) {
                Some(e) if e.is_valid() => Ok(e),
                _ => fail("key: bezier needs 4 numbers x1, y1, x2, y2 with x1 and x2 within 0 and 1"),
            }
        }
        _ => fail("key: the third value is linear, ease_in, ease_out, ease_in_out, smoother, step or bezier(...)"),
    }
}

fn play(i: &mut Interpreter, args: &[Expr]) -> Result<()> {
    let mut values = Vec::new();
    for a in args {
        values.push(match a {
            // `loop` and `add` alone mean `= true`.
            Expr::Var(n) if n == "loop" || n == "add" => Value::Named(n.clone(), Box::new(Value::Num(1.0))),
            a => i.expr(a)?,
        });
    }
    let mut a = Args::new("play", &values)?;
    let clip = a.name()?;
    let clips = &i.api.stage.stage.timeline.clips;
    if !clips.contains_key(&clip) {
        let hint = suggest(&clip, clips.keys().map(String::as_str));
        return fail(format!("play: clip {clip:?} does not exist{hint}"));
    }
    let p = Play {
        clip,
        at: a.number("at", 0.0)?,
        from: a.number("from", 0.0)?,
        seconds: a.optional("for")?,
        speed: a.number("speed", 1.0)?,
        looped: a.flag("loop", false)?,
        weight: a.number("weight", 1.0)?,
        fade_in: a.number("fade_in", 0.0)?,
        fade_out: a.number("fade_out", 0.0)?,
        add: a.flag("add", false)?,
    };
    a.finish()?;
    if [p.at, p.from, p.fade_in, p.fade_out, p.seconds.unwrap_or(0.0)].iter().any(|v| *v < 0.0) {
        return fail("play: times must be 0 or more");
    }
    if p.speed <= 0.0 || !(0.0..=1.0).contains(&p.weight) {
        return fail("play: speed must be more than 0, and weight within 0 and 1");
    }
    let Some(Open::Shot(shot)) = i.api.stage.open.last_mut() else { unreachable!("the word was checked") };
    shot.plays.push(p);
    Ok(())
}

// ------------------------------------------------------------ timeline -> Killer

fn values(property: Property, v: &[f32; 4]) -> String {
    match property.width() {
        1 => number(v[0]),
        n => crate::stage::list(&v[..n]),
    }
}

fn ease_text(e: Ease) -> String {
    match e {
        Ease::Linear => String::new(),
        Ease::Bezier(c) => format!(", bezier({})", c.map(number).join(", ")),
        e => format!(", {}", EASES.iter().find(|(_, x)| *x == e).map_or("linear", |(n, _)| n)),
    }
}

fn write_caption(o: &mut String, c: &Caption) {
    let _ = write!(o, "  caption {} at {}", quoted(&c.text), number(c.at));
    if let Some(s) = c.seconds {
        let _ = write!(o, " for {}", number(s));
    }
    let d = Caption::default();
    let mut lines: Vec<String> = Vec::new();
    let name = |all: &[(&'static str, Motion)], m| all.iter().find(|(_, x)| *x == m).map_or("cut", |(n, _)| n);
    if c.font != d.font {
        lines.push(format!("font {}", quoted(&c.font)));
    }
    let mut set = |word: &str, v: &[f32], default: &[f32]| {
        if v.iter().zip(default).any(|(a, b)| a.to_bits() != b.to_bits()) {
            lines.push(match v {
                [v] => format!("{word} {}", number(*v)),
                v => format!("{word} {}", crate::stage::list(v)),
            });
        }
    };
    set("size", &[c.size], &[d.size]);
    set("weight", &[c.weight], &[d.weight]);
    set("position", &c.position, &d.position);
    set("width", &[c.width], &[d.width]);
    set("color", &c.color, &d.color);
    set("outline", &[c.outline], &[d.outline]);
    set("outline_color", &c.outline_color, &d.outline_color);
    set("plate", &[c.plate], &[d.plate]);
    if c.align != d.align {
        let align = ALIGNS.iter().find(|(_, a)| *a == c.align).map_or("center", |(n, _)| n);
        lines.push(format!("align {align:?}"));
    }
    for (word, e) in [("enter", c.enter), ("leave", c.leave)] {
        // A cut takes no time, whatever its seconds say.
        if e.motion != Motion::Cut {
            lines.push(format!("{word} {:?}, {}", name(&MOTIONS, e.motion), number(e.seconds)));
        }
    }
    if lines.is_empty() {
        o.push('\n');
        return;
    }
    let _ = writeln!(o, " {{\n    {}\n  }}", lines.join("\n    "));
}

/// The tracks of a clip as they are written inside its block.
pub fn tracks_text(c: &Clip) -> String {
    let mut o = String::new();
    write_tracks(&mut o, c);
    o
}

fn write_tracks(o: &mut String, c: &Clip) {
    for (id, keys) in &c.tracks {
        let (kind, of) = match id.target {
            Target::Node(n) => ("", n),
            Target::Material(m) => ("material ", m),
        };
        let _ = writeln!(o, "  track {} of {kind}{of} {{", id.property.name());
        for k in keys {
            let _ = writeln!(o, "    key {}, {}{}", number(k.time), values(id.property, &k.value), ease_text(k.ease));
        }
        o.push_str("  }\n");
    }
}

/// Text that runs to an equal timeline. Settings at their default are left out.
pub(crate) fn write(o: &mut String, t: &Timeline) {
    crate::stage::section(o, "Clips", t.clips.is_empty());
    for (name, c) in &t.clips {
        let _ = writeln!(o, "clip {} {{\n  duration {}", quoted(name), number(c.seconds));
        write_tracks(o, c);
        o.push_str("}\n");
    }
    crate::stage::section(o, "Shots", t.shots.is_empty());
    for (name, s) in &t.shots {
        let _ = writeln!(o, "shot {} {{\n  duration {}", quoted(name), number(s.seconds));
        if let Some(c) = s.camera {
            let _ = writeln!(o, "  camera {c}");
        }
        if s.empty {
            o.push_str("  empty\n");
        }
        if let Some(b) = &s.backdrop {
            let _ = writeln!(o, "  backdrop {}", crate::stage::backdrop_text(b));
        }
        if let Some(w) = &s.world_light {
            let _ = writeln!(o, "  world_light {}", crate::stage::world_light_text(w));
        }
        for p in &s.plays {
            let mut line = format!("  play {}", quoted(&p.clip));
            let mut set = |name: &str, v: f32, default: f32| {
                if v.to_bits() != default.to_bits() {
                    let _ = write!(line, ", {name} = {}", number(v));
                }
            };
            set("at", p.at, 0.0);
            set("from", p.from, 0.0);
            if let Some(v) = p.seconds {
                set("for", v, f32::NAN);
            }
            set("speed", p.speed, 1.0);
            set("weight", p.weight, 1.0);
            set("fade_in", p.fade_in, 0.0);
            set("fade_out", p.fade_out, 0.0);
            line += if p.looped { ", loop" } else { "" };
            line += if p.add { ", add" } else { "" };
            let _ = writeln!(o, "{line}");
        }
        for e in &s.effects {
            let _ = writeln!(o, "  {}", crate::stage::shot_effect_text(e));
        }
        s.captions.iter().for_each(|c| write_caption(o, c));
        o.push_str("}\n");
    }
    crate::stage::section(o, "Movie", t.cuts.is_empty());
    if !t.cuts.is_empty() {
        o.push_str("movie {\n");
        for c in &t.cuts {
            if c.dissolve != 0.0 {
                let _ = writeln!(o, "  dissolve {}", number(c.dissolve));
            }
            let _ = writeln!(o, "  shot {}", quoted(&c.shot));
        }
        o.push_str("}\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_killer_stage;

    const SET: &str = "let hero = studio.group(\"Hero\")
let box = studio.object(\"Box\", shape = \"cube\")
let lamp = studio.light(\"Lamp\")
let eye = studio.stage_camera(\"Eye\")
let paint = studio.material(\"Paint\")
";
    const FILM: &str = r#"
clip "Hop" {
  for i in range(3) { key_time = i * 0.5 }
  track position of hero {
    for i in range(3) {
      key i * 0.5, [0, i, 0], ease_in_out
    }
    key 4, [1, 2, 3], bezier(0.4, 0, 0.8, 1)
  }
  track rotation of hero { key 0, [0, 90, 0] }
  track color of lamp { key 0, "red", step  key 1, [0, 0, 1] }
  track lens of eye { key 0, 24, smoother  key 2, 85 }
  track roughness of material paint { key 0, 0.2  key 1, 0.9, ease_out }
  track visible of box { key 0, false }
}
shot "One" {
  duration 4
  camera eye
  play "Hop", loop
  play "Hop", at = 1, from = 0.25, for = 2, speed = 1.5, weight = 0.5, fade_in = 0.25, fade_out = 0.5, add
  backdrop "radial", center = "red", edge = [0, 0, 0.1]
  world_light ambient = 0.1
}
movie {
  frame_rate 24
  duration 5.5
  shot "One"
  dissolve 0.5
  shot "Two" { duration 2 }
}
"#;

    #[test]
    fn blocks_become_a_timeline() {
        let s = run_killer_stage(&format!("{SET}{FILM}")).unwrap();
        let t = &s.timeline;
        let hop = &t.clips["Hop"];
        assert_eq!((hop.seconds, hop.tracks.len()), (4.0, 6));
        let keys = &hop.tracks[&TrackId { target: Target::Node(1), property: Property::Position }];
        assert_eq!(keys[1], Key { time: 0.5, value: [0.0, 1.0, 0.0, 0.0], ease: Ease::InOut });
        assert_eq!(keys[3].ease, Ease::Bezier([0.4, 0.0, 0.8, 1.0]));
        let one = &t.shots["One"];
        assert_eq!(
            (one.camera, one.plays.len(), one.plays[0].looped, one.plays[1].seconds),
            (Some(4), 2, true, Some(2.0))
        );
        assert_eq!(one.world_light.unwrap().ambient, 0.1);
        assert_eq!(t.cuts, vec![Cut { shot: "One".into(), dissolve: 0.0 }, Cut { shot: "Two".into(), dissolve: 0.5 }]);
        assert_eq!(s.picture.map(|p| (p.fps, p.frames)), Some((24, 132)));
    }

    #[test]
    fn c2_text_goes_both_ways() {
        let s = run_killer_stage(&format!("{SET}{FILM}")).unwrap();
        let text = s.to_killer();
        let back = run_killer_stage(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_killer(), text);
        assert!(text.contains("  track lens of 4 {\n    key 0, 24, smoother\n    key 2, 85\n  }\n"), "{text}");
    }

    /// Runs a script after the set and gives the error, with lines counted from the script.
    fn error(script: &str) -> String {
        let e = run_killer_stage(&format!("{SET}{script}")).expect_err(script).0;
        let (line, rest) =
            e.strip_prefix("line ").and_then(|r| r.split_once(": ")).unwrap_or_else(|| panic!("no line: {e}"));
        format!("{}: {rest}", line.parse::<usize>().unwrap() - SET.lines().count())
    }

    #[test]
    fn c3_mistakes_name_their_line() {
        let track = |body: &str| error(&format!("clip \"a\" {{\n track position of hero {{\n{body}\n}}\n}}"));
        assert_eq!(
            track("key 0, [0, 0, 0]\nkye 1, [0, 0, 0]"),
            "4: 'kye' has no place in a track, did you mean 'key'?"
        );
        assert_eq!(track("key 0, 5"), "3: key: position needs a list of 3 numbers, got Num(5.0)");
        assert_eq!(track("key 1, [0,0,0]\nkey 1, [0,0,1]"), "4: key: there are two keys at 1 s");
        assert_eq!(
            track("key 0, [0,0,0], ease_inout"),
            "3: key: unknown way to move 'ease_inout', did you mean 'ease_in_out'?"
        );
        assert!(track("key 0, [0,0,0], bezier(2, 0, 0, 0)").contains("3: key: bezier needs"));
        assert!(track("key -1, [0,0,0]").contains("must be 0 or more"));
        assert!(track("key(0, [0,0,0])").contains("3: write 'key ...' without brackets"));
        assert_eq!(track(""), "2: track position has no keys");
        assert_eq!(
            error("\nclip \"a\" { track postion of hero { key 0, 1 } }"),
            "2: track: unknown property 'postion', did you mean 'position'?"
        );
        assert!(error("clip \"a\" { track roughness of hero { key 0, 1 } }")
            .contains("for a material write 'track roughness of material ...'"));
        assert_eq!(
            error("clip \"a\" { track fov of hero { key 0, 1 } }"),
            "1: track fov: node 1 is of type group and has no fov"
        );
        assert!(error("clip \"a\" { track position of 77 { key 0, 1 } }").contains("77 is not a node"));
        assert!(error("clip \"a\" { track position to hero { } }").contains("expected 'of'"));
        assert!(error("clip \"a\" { duration 0 }").contains("must be more than 0"));
        assert!(
            error("clip \"a\" { duration 1 }\nclip \"a\" { duration 1 }").starts_with("2: clip \"a\" is defined twice")
        );
        assert!(error("clip \"a\" { duration 1").contains("unterminated"));
        assert!(error("clip \"a\" { duration 1 }\nshot \"s\" {\n duration 1\n play \"b\" }")
            .starts_with("4: play: clip \"b\" does not exist"));
        assert!(error("shot \"s\" { camera hero duration 1 }").contains("is not a camera"));
        assert!(error("shot \"s\" { }").contains("duration is missing"));
        assert!(error("movie {\n shot \"s\"\n}").starts_with("2: shot \"s\" does not exist"));
        assert!(error("shot \"s\" { duration 1 }\nmovie { shot \"s\" dissolve 1 }").contains("no shot after it"));
        assert!(error("shot \"s\" { duration 1 }\nmovie { duration 3 shot \"s\" }").contains("its shots take 1 s"));
        assert!(error("shot \"s\" { duration 1 }\nmovie { shot \"s\" dissolve 2 shot \"s\" }").contains("too short"));
        assert!(error("clip \"a\"").contains("expected"));
        assert!(error("track position of hero { key 0, [0,0,0] }").starts_with("1:"));
    }

    #[test]
    fn c3_cut_and_shuffled_text_never_panics() {
        never_panics(&format!("{SET}{FILM}"));
    }

    fn never_panics(text: &str) {
        for cut in 0..text.len() {
            if text.is_char_boundary(cut) {
                let _ = run_killer_stage(&text[..cut]);
                let _ = run_killer_stage(&text[cut..]);
            }
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut x = 7usize;
        for _ in 0..3000 {
            let shuffled: Vec<&str> = (0..25)
                .map(|_| {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    words[(x >> 33) % words.len()]
                })
                .collect();
            let _ = run_killer_stage(&format!("{SET}\n{}", shuffled.join(" ")));
        }
    }

    const TEXTS: &str = r#"
shot "One" {
  duration 4
  empty
  effect "Rocks", debris = 20, at = [0, 1, 0], of = hero, start = 0.5, for = 3
  effect "Cloak", cape = [1, 2], hides = box
  caption "Long \"ago\"\nదూకు" at 0.5 for 2 {
    style "title"
    size 0.06
    position [0.5, 0.85]
    align "right"
    color "gold"
    outline_color [0, 0, 0.5]
    enter "rise", 0.4
    leave "cut"
  }
  for i in range(2) { caption "Line " + i at 2.5 + i * 0.5 for 0.5 }
  caption "plain"
}
caption "Later" at "One"/3 { plate 0.5  font "mono"  width 0.4  weight 0  outline 0 }
movie {
  card "title", "FRUIT WARS", "Episode 1"
  dissolve 0.5
  shot "One"
  card "end", "The End", duration = 8
}
"#;

    #[test]
    fn d1_shots_hold_effects_and_captions() {
        let s = run_killer_stage(&format!("{SET}{TEXTS}")).unwrap();
        let t = &s.timeline;
        let one = &t.shots["One"];
        assert!(one.empty && t.effects.is_empty());
        assert_eq!(one.effects.len(), 2);
        assert_eq!((one.effects[0].start, one.effects[0].seconds, one.effects[0].follow), (0.5, 3.0, Some(1)));
        let texts: Vec<&str> = one.captions.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Long \"ago\"\nదూకు", "Line 0", "Line 1", "plain", "Later"]);
        let c = &one.captions[0];
        assert_eq!((c.at, c.seconds, c.size, c.align), (0.5, Some(2.0), 0.06, Align::Right));
        assert_eq!(c.enter, Entrance { motion: Motion::Rise, seconds: 0.4 });
        assert_eq!(c.leave, Entrance::default(), "the style's fade is replaced");
        assert_eq!(c.weight, crate::content::caption_style("title").unwrap().weight);
        assert_eq!((one.captions[2].at, one.captions[3].seconds), (3.0, None));
        assert_eq!(one.captions[4].at, 3.0);
        let names: Vec<&str> = t.cuts.iter().map(|c| c.shot.as_str()).collect();
        assert_eq!(names, ["Title card", "One", "End card"]);
        assert_eq!(t.cuts[1].dissolve, 0.5);
        assert_eq!(t.shots["Title card"].captions[0].text, "FRUIT WARS");
        let end = &t.shots["End card"];
        assert_eq!((end.seconds, end.captions.len()), (8.0, 1), "without a second line");
        assert!((end.captions[0].at - 0.8).abs() < 1e-6, "twice as long, twice as late");

        let text = s.to_killer();
        let back = run_killer_stage(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_killer(), text);
        assert!(text.contains("  caption \"plain\" at 0\n"), "{text}");
    }

    #[test]
    fn d3_mistakes_in_captions_name_their_line() {
        let shot = |body: &str| error(&format!("shot \"s\" {{\n duration 3\n{body}\n}}"));
        assert_eq!(shot("caption \"a\" {\nsiez 1\n}"), "4: 'siez' has no place in a caption, did you mean 'size'?");
        assert_eq!(shot("caption \"a\" {\nsize 5\n}"), "4: size must be within 0.005 and 1, got 5");
        assert_eq!(shot("caption \"a\" { color \"goold\" }"), "3: color: unknown colour \"goold\", did you mean 'gold'?");
        assert_eq!(shot("caption \"a\" { style \"titel\" }"), "3: style: unknown \"titel\", did you mean 'title'?");
        assert_eq!(shot("caption \"a\" { enter \"fad\" }"), "3: enter: unknown \"fad\", did you mean 'fade'?");
        assert!(shot("caption \"a\" { size 0.1\nstyle \"title\" }").starts_with("4: style: write it before"));
        assert!(shot("caption \"a\" { position 3 }").contains("expected [x, y]"));
        assert!(shot("caption \"a\" { align \"middle\" }").contains("(left, center, right)"));
        assert!(shot("caption \"a\", 3").contains("without commas"));
        assert!(shot("caption \"a\" at -1").contains("at must be within"));
        assert!(shot("caption 5").contains("in quotes"));
        assert!(shot("caption \"a\" at \"s\"/1").contains("write the time alone"));
        assert!(shot("effect \"x\"").contains("give one of particles"));
        assert!(shot("effect \"x\", particles = \"fire\"").contains("unknown VFX preset"));
        assert!(shot("empty 1").contains("one value too many"));
        assert!(error("caption \"a\" at 1").contains("name the shot"));
        assert!(error("caption \"a\" at \"Sot\"/1").contains("shot \"Sot\" does not exist"));
        let card = error("movie {\n card \"titel\", \"a\"\n}");
        assert!(card.starts_with("2: card: unknown kind") && card.ends_with("did you mean 'title'?"), "{card}");
        assert!(error("card \"title\", 5").contains("the lines are text"));
        assert!(error("shot \"s\" { duration 1 }\ncaption(\"a\")").contains("without brackets"));
    }

    #[test]
    fn d3_cut_and_shuffled_captions_never_panic() {
        never_panics(&format!("{SET}{TEXTS}"));
    }

    #[test]
    fn timeline_words_stay_free_for_scripts() {
        let s = run_killer_stage("let shot = 2\nlet key = shot + 1\nstudio.group(\"G\", at = [shot, key, 0])").unwrap();
        assert_eq!(s.nodes[0].position, [2.0, 3.0, 0.0]);
    }
}
