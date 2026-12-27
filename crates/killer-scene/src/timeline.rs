//! Timeline model: clips of keyframed tracks, shots that play clips, and the
//! movie that joins shots. Plain data and time maths; `killer-vm` reads and
//! writes it as Killer text, the studio evaluates it on its scene.
//!
//! Collections are sorted maps, so equal timelines always give equal text.

use crate::audio::Audio;
use crate::math::Quat;
use crate::particles::Layer;
use std::collections::BTreeMap;

/// How a value moves from one key to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Ease {
    #[default]
    Linear,
    In,
    Out,
    /// Smoothstep: what Killer character clips have always used.
    InOut,
    /// Smootherstep: what Killer camera paths use.
    Smoother,
    /// Keeps the value until the next key.
    Step,
    /// Two control points x1, y1, x2, y2 as in CSS; x within 0..=1.
    Bezier([f32; 4]),
}

/// Names in Killer text. `bezier` is written with its four numbers.
pub const EASES: [(&str, Ease); 6] = [
    ("linear", Ease::Linear),
    ("ease_in", Ease::In),
    ("ease_out", Ease::Out),
    ("ease_in_out", Ease::InOut),
    ("smoother", Ease::Smoother),
    ("step", Ease::Step),
];

impl Ease {
    pub fn at(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        match self {
            Ease::Linear => u,
            Ease::In => u * u,
            Ease::Out => u * (2.0 - u),
            Ease::InOut => u * u * (3.0 - 2.0 * u),
            Ease::Smoother => u * u * u * (u * (u * 6.0 - 15.0) + 10.0),
            Ease::Step => 0.0,
            Ease::Bezier(c) => bezier(c, u),
        }
    }

    pub fn is_valid(self) -> bool {
        match self {
            Ease::Bezier(c) => {
                c.iter().all(|v| v.is_finite()) && (0.0..=1.0).contains(&c[0]) && (0.0..=1.0).contains(&c[2])
            }
            _ => true,
        }
    }
}

/// Height of the curve at horizontal position `x`. Newton steps, kept inside a
/// shrinking bracket so that flat curves cannot throw them out.
fn bezier(c: [f32; 4], x: f32) -> f32 {
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    let [x1, y1, x2, y2] = c.map(f64::from);
    let x = f64::from(x);
    let curve = |a: f64, b: f64, s: f64| ((1.0 - 3.0 * b + 3.0 * a) * s + 3.0 * b - 6.0 * a) * s * s + 3.0 * a * s;
    let slope = |s: f64| 3.0 * (1.0 - 3.0 * x2 + 3.0 * x1) * s * s + 2.0 * (3.0 * x2 - 6.0 * x1) * s + 3.0 * x1;
    let (mut lo, mut hi, mut s) = (0.0, 1.0, x);
    for _ in 0..40 {
        let error = curve(x1, x2, s) - x;
        if error.abs() < 1e-9 {
            break;
        }
        if error > 0.0 {
            hi = s;
        } else {
            lo = s;
        }
        let next = s - error / slope(s);
        s = if next > lo && next < hi { next } else { (lo + hi) * 0.5 };
    }
    curve(y1, y2, s) as f32
}

/// What a track moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Node(u64),
    Material(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Property {
    Position,
    /// Quaternion x, y, z, w; keys are joined on the shortest way.
    Rotation,
    Scale,
    /// A place the node's -Z axis points to. Wins over `Rotation`.
    LookAt,
    /// Shown from 0.5 upwards.
    Visible,
    /// Of a light or a material.
    Color,
    Intensity,
    Radius,
    /// Vertical field of view in degrees.
    Fov,
    /// Focal length in mm on the camera's sensor. Wins over `Fov`.
    Lens,
    Emissive,
    /// Index into [`SURFACE_NAMES`].
    Surface(u8),
    /// Of a camera: aperture, distance of the sharp plane, stops.
    FStop,
    Focus,
    Exposure,
    /// Of a light: colour temperature, angle of a spot.
    Kelvin,
    Cone,
}

/// Number settings of a material.
pub const SURFACE_NAMES: [&str; 11] = [
    "roughness",
    "metallic",
    "specular",
    "clearcoat",
    "subsurface",
    "ao",
    "normal_strength",
    "height",
    "variation",
    "noise_scale",
    "seed",
];

const NODE_PROPERTIES: [(&str, Property); 15] = [
    ("position", Property::Position),
    ("rotation", Property::Rotation),
    ("scale", Property::Scale),
    ("look_at", Property::LookAt),
    ("visible", Property::Visible),
    ("color", Property::Color),
    ("intensity", Property::Intensity),
    ("radius", Property::Radius),
    ("fov", Property::Fov),
    ("lens", Property::Lens),
    ("fstop", Property::FStop),
    ("focus", Property::Focus),
    ("exposure", Property::Exposure),
    ("kelvin", Property::Kelvin),
    ("cone", Property::Cone),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeType {
    Group,
    Object,
    Light,
    Camera,
}

impl Property {
    /// How many numbers a key holds.
    pub fn width(self) -> usize {
        match self {
            Property::Rotation => 4,
            Property::Position | Property::Scale | Property::LookAt | Property::Color | Property::Emissive => 3,
            _ => 1,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Property::Emissive => "emissive",
            Property::Surface(i) => SURFACE_NAMES.get(i as usize).copied().unwrap_or("?"),
            p => NODE_PROPERTIES.iter().find(|(_, q)| *q == p).map_or("?", |(n, _)| n),
        }
    }

    pub fn of_node(name: &str) -> Option<Property> {
        NODE_PROPERTIES.iter().find(|(n, _)| *n == name).map(|(_, p)| *p)
    }

    pub fn of_material(name: &str) -> Option<Property> {
        match name {
            "color" => Some(Property::Color),
            "emissive" => Some(Property::Emissive),
            _ => SURFACE_NAMES.iter().position(|n| *n == name).map(|i| Property::Surface(i as u8)),
        }
    }

    pub fn names(material: bool) -> Vec<&'static str> {
        if material {
            ["color", "emissive"].into_iter().chain(SURFACE_NAMES).collect()
        } else {
            NODE_PROPERTIES.iter().map(|(n, _)| *n).collect()
        }
    }

    /// Whether a node of this type has the property.
    pub fn fits(self, node: NodeType) -> bool {
        match self {
            Property::Color | Property::Intensity | Property::Radius | Property::Kelvin | Property::Cone => {
                node == NodeType::Light
            }
            Property::Fov | Property::Lens | Property::FStop | Property::Focus | Property::Exposure => {
                node == NodeType::Camera
            }
            Property::Emissive | Property::Surface(_) => false,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackId {
    pub target: Target,
    pub property: Property,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub time: f32,
    /// Only the first `Property::width` numbers count; the rest are 0.
    pub value: [f32; 4],
    /// Way to the next key.
    pub ease: Ease,
}

pub fn number(v: f32) -> [f32; 4] {
    [v, 0.0, 0.0, 0.0]
}

pub fn vector(v: [f32; 3]) -> [f32; 4] {
    [v[0], v[1], v[2], 0.0]
}

/// Between two values of one property.
pub fn mix(property: Property, a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    if u <= 0.0 {
        return a;
    }
    if u >= 1.0 && property != Property::Rotation {
        return b;
    }
    if property == Property::Rotation {
        let q = |v: [f32; 4]| Quat { x: v[0], y: v[1], z: v[2], w: v[3] };
        let r = q(a).slerp(q(b), u);
        return [r.x, r.y, r.z, r.w];
    }
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * u)
}

/// Value at time `t`; held before the first and after the last key.
pub fn sample(property: Property, keys: &[Key], t: f32) -> Option<[f32; 4]> {
    let next = keys.partition_point(|k| k.time <= t);
    let Some(before) = next.checked_sub(1).map(|i| &keys[i]) else { return keys.first().map(|k| k.value) };
    let Some(after) = keys.get(next) else { return Some(before.value) };
    let u = (t - before.time) / (after.time - before.time).max(1e-6);
    Some(mix(property, before.value, after.value, before.ease.at(u)))
}

/// Keys are in time order, at different times, and hold usable numbers.
pub fn check_keys(property: Property, keys: &[Key]) -> Result<(), String> {
    let name = property.name();
    if keys.is_empty() {
        return Err(format!("track {name} has no keys"));
    }
    for k in keys {
        if !(k.time.is_finite() && k.time >= 0.0) {
            return Err(format!("track {name}: a key time must be 0 or more"));
        }
        if !k.value.iter().all(|v| v.is_finite()) {
            return Err(format!("track {name}: a key holds a number that is not finite"));
        }
        if !k.ease.is_valid() {
            return Err(format!("track {name}: the x values of bezier must be within 0 and 1"));
        }
    }
    match keys.windows(2).find(|w| w[0].time >= w[1].time) {
        Some(w) if w[0].time == w[1].time => Err(format!("track {name}: two keys at {} s", w[0].time)),
        Some(w) => Err(format!("track {name}: the key at {} s comes after the one at {} s", w[1].time, w[0].time)),
        None => Ok(()),
    }
}

/// A named piece of animation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub seconds: f32,
    pub tracks: BTreeMap<TrackId, Vec<Key>>,
}

/// One clip on the time of a shot. Later plays lie on top of earlier ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    pub clip: String,
    /// Start within the shot.
    pub at: f32,
    /// Start within the clip.
    pub from: f32,
    /// Length on the shot; to the end of the shot when unset.
    pub seconds: Option<f32>,
    pub speed: f32,
    pub looped: bool,
    pub weight: f32,
    /// A play that fades in over another one is a crossfade.
    pub fade_in: f32,
    pub fade_out: f32,
    /// The clip holds offsets that are added to what lies below.
    pub add: bool,
}

impl Play {
    pub fn new(clip: impl Into<String>) -> Self {
        Play {
            clip: clip.into(),
            at: 0.0,
            from: 0.0,
            seconds: None,
            speed: 1.0,
            looped: false,
            weight: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            add: false,
        }
    }

    pub fn length(&self, shot_seconds: f32) -> f32 {
        self.seconds.unwrap_or(shot_seconds - self.at).max(0.0)
    }

    /// Clip time and weight at `local` seconds of the shot; `None` when silent.
    pub fn clip_time(&self, local: f32, shot_seconds: f32, clip_seconds: f32) -> Option<(f32, f32)> {
        let (t, length) = (local - self.at, self.length(shot_seconds));
        if !(0.0..=length).contains(&t) {
            return None;
        }
        let mut time = self.from + t * self.speed;
        if self.looped {
            time %= clip_seconds.max(1e-3);
        }
        let fade = |past: f32, length: f32| if length > 0.0 { Ease::InOut.at(past / length) } else { 1.0 };
        Some((time, self.weight * fade(t, self.fade_in) * fade(length - t, self.fade_out)))
    }

    /// Where a moment of the clip (its first round, when looped) lies in the shot.
    pub fn shot_time(&self, clip_time: f32) -> f32 {
        self.at + (clip_time - self.from) / self.speed
    }
}

/// Two colours: top and bottom, or centre and edge when `radial`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub radial: bool,
    pub from: [f32; 3],
    pub to: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldLight {
    pub ambient: f32,
    pub top: [f32; 3],
    pub horizon: [f32; 3],
    pub bottom: [f32; 3],
    pub intensity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub seconds: f32,
    /// Camera node; the film camera when unset.
    pub camera: Option<u64>,
    /// Replace the film's own while the shot runs.
    pub backdrop: Option<Backdrop>,
    pub world_light: Option<WorldLight>,
    /// Hides the objects of the scene: title cards.
    pub empty: bool,
    pub plays: Vec<Play>,
    /// Effects that belong to this shot; they start at times within it.
    pub effects: Vec<Effect>,
    /// Text on the picture; later ones lie on top.
    pub captions: Vec<Caption>,
}

impl Shot {
    pub fn new(seconds: f32) -> Self {
        Shot {
            seconds,
            camera: None,
            backdrop: None,
            world_light: None,
            empty: false,
            plays: Vec::new(),
            effects: Vec::new(),
            captions: Vec::new(),
        }
    }

    /// The shot at another speed: everything in it keeps its place relative to
    /// the length. (To cut or lengthen a shot, only change `seconds`.)
    pub fn stretched(&self, seconds: f32) -> Shot {
        let f = seconds / self.seconds;
        let mut s = Shot { seconds, ..self.clone() };
        for p in &mut s.plays {
            p.speed /= f;
            for t in [&mut p.at, &mut p.fade_in, &mut p.fade_out].into_iter().chain(&mut p.seconds) {
                *t *= f;
            }
        }
        for e in &mut s.effects {
            e.start *= f;
            e.seconds *= f;
        }
        for c in &mut s.captions {
            for t in [&mut c.at, &mut c.enter.seconds, &mut c.leave.seconds].into_iter().chain(&mut c.seconds) {
                *t *= f;
            }
        }
        s
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

pub const ALIGNS: [(&str, Align); 3] = [("left", Align::Left), ("center", Align::Center), ("right", Align::Right)];

/// How a caption comes or goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Motion {
    /// At once.
    #[default]
    Cut,
    Fade,
    /// Moves upwards, with a fade.
    Rise,
    /// Moves downwards, with a fade.
    Drop,
    /// Gets larger, with a fade.
    Grow,
    /// Letter by letter.
    Type,
}

pub const MOTIONS: [(&str, Motion); 6] = [
    ("cut", Motion::Cut),
    ("fade", Motion::Fade),
    ("rise", Motion::Rise),
    ("drop", Motion::Drop),
    ("grow", Motion::Grow),
    ("type", Motion::Type),
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entrance {
    pub motion: Motion,
    pub seconds: f32,
}

/// Text on the picture. Sizes are parts of the picture's height, so that a
/// caption looks the same at every resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    pub text: String,
    /// Start within the shot.
    pub at: f32,
    /// To the end of the shot when unset.
    pub seconds: Option<f32>,
    pub font: String,
    pub size: f32,
    /// Extra thickness of the letters, 0 to 1.
    pub weight: f32,
    /// Middle of the text (left or right end, when aligned so), from the top
    /// left corner, as parts of width and height.
    pub position: [f32; 2],
    /// Longest line, as a part of the picture's width.
    pub width: f32,
    pub align: Align,
    pub color: [f32; 3],
    /// Dark edge around the letters, as a part of their size.
    pub outline: f32,
    pub outline_color: [f32; 3],
    /// Darkness of the box behind the text, 0 to 1.
    pub plate: f32,
    pub enter: Entrance,
    pub leave: Entrance,
}

impl Default for Caption {
    fn default() -> Self {
        Caption {
            text: String::new(),
            at: 0.0,
            seconds: None,
            font: "sans".into(),
            size: 0.05,
            weight: 0.35,
            position: [0.5, 0.9],
            width: 0.9,
            align: Align::Center,
            color: [1.0; 3],
            outline: 0.07,
            outline_color: [0.0; 3],
            plate: 0.0,
            enter: Entrance::default(),
            leave: Entrance::default(),
        }
    }
}

impl Caption {
    pub fn length(&self, shot_seconds: f32) -> f32 {
        self.seconds.unwrap_or(shot_seconds - self.at).max(0.0)
    }

    /// The look of `style`; text and times stay.
    pub fn styled(&self, style: &Caption) -> Caption {
        Caption { text: self.text.clone(), at: self.at, seconds: self.seconds, ..style.clone() }
    }
}

pub fn check_caption(c: &Caption) -> Result<(), String> {
    let within = |name: &str, v: f32, low: f32, high: f32| {
        if (low..=high).contains(&v) {
            Ok(())
        } else {
            Err(format!("{name} must be within {low} and {high}, got {v}"))
        }
    };
    if c.text.len() > 4000 {
        return Err("the text is longer than 4000 bytes".into());
    }
    within("at", c.at, 0.0, f32::MAX)?;
    within("for", c.seconds.unwrap_or(0.0), 0.0, f32::MAX)?;
    within("size", c.size, 0.005, 1.0)?;
    within("weight", c.weight, 0.0, 1.0)?;
    within("width", c.width, 0.01, 10.0)?;
    within("outline", c.outline, 0.0, 0.3)?;
    within("plate", c.plate, 0.0, 1.0)?;
    c.position.iter().try_for_each(|v| within("position", *v, -2.0, 3.0))?;
    c.color.iter().chain(&c.outline_color).try_for_each(|v| within("a colour", *v, 0.0, 1.0))?;
    for (name, e) in [("enter", c.enter), ("leave", c.leave)] {
        within(name, e.seconds, 0.0, f32::MAX)?;
        if e.motion == Motion::Cut && e.seconds != 0.0 {
            return Err(format!("{name}: a cut takes no time"));
        }
    }
    Ok(())
}

/// A shot in the movie.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    pub shot: String,
    /// Seconds this shot overlaps the end of the one before; 0 is a hard cut.
    pub dissolve: f32,
}

/// Something simulated instead of keyframed. Times are movie times, or times
/// within the shot for effects of a shot.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub name: String,
    pub start: f32,
    pub seconds: f32,
    pub seed: u64,
    /// Place in the world, or offset from the followed node.
    pub at: [f32; 3],
    pub follow: Option<u64>,
    pub kind: EffectKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EffectKind {
    /// A preset of `killer/studio/effects.killer`.
    Particles {
        preset: String,
    },
    Debris {
        count: u32,
        power: f32,
        gravity: f32,
        color: [f32; 3],
    },
    /// A particle recipe: one of the timeline's own, else of
    /// `killer/studio/particles.killer`. `scale` is for all lengths, `strength`
    /// for the number of particles.
    Emitter {
        recipe: String,
        scale: f32,
        strength: f32,
    },
    /// Hanging cloth. `hides` is the stiff cape it replaces.
    Cape {
        size: [f32; 2],
        grid: [u32; 2],
        wind: [f32; 3],
        color: [f32; 3],
        hides: Option<u64>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    pub clips: BTreeMap<String, Clip>,
    pub shots: BTreeMap<String, Shot>,
    /// The movie.
    pub cuts: Vec<Cut>,
    pub effects: Vec<Effect>,
    pub audio: Audio,
    /// Particle recipes made for this film.
    pub recipes: BTreeMap<String, Vec<Layer>>,
}

/// What the movie shows at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub cut: usize,
    /// Seconds since the start of that shot.
    pub local: f32,
    /// During a dissolve: the next shot, its time and how much of it is seen.
    pub next: Option<(usize, f32, f32)>,
}

impl Timeline {
    /// Every effect: of the film, then of its shots.
    pub fn all_effects(&self) -> impl Iterator<Item = &Effect> {
        self.effects.iter().chain(self.shots.values().flat_map(|s| &s.effects))
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
            && self.shots.is_empty()
            && self.cuts.is_empty()
            && self.effects.is_empty()
            && self.audio.is_empty()
            && self.recipes.is_empty()
    }

    fn cut_seconds(&self, i: usize) -> f32 {
        self.cuts.get(i).and_then(|c| self.shots.get(&c.shot)).map_or(0.0, |s| s.seconds)
    }

    /// Start of every shot of the movie, and the end.
    pub fn starts(&self) -> Vec<f32> {
        let mut out = vec![0.0f32];
        for i in 0..self.cuts.len() {
            let overlap = self.cuts.get(i + 1).map_or(0.0, |c| c.dissolve);
            out.push(out[i] + self.cut_seconds(i) - overlap);
        }
        out
    }

    /// Length of the movie.
    pub fn seconds(&self) -> f32 {
        self.starts().last().copied().unwrap_or(0.0)
    }

    pub fn locate(&self, t: f32) -> Option<Moment> {
        let starts = self.starts();
        let last = self.cuts.len().checked_sub(1)?;
        let cut = starts[..=last].partition_point(|s| *s <= t).saturating_sub(1);
        let local = (t - starts[cut]).clamp(0.0, self.cut_seconds(cut));
        let dissolve = self.cuts[cut].dissolve;
        if cut > 0 && local < dissolve {
            let before = (t - starts[cut - 1]).clamp(0.0, self.cut_seconds(cut - 1));
            return Some(Moment { cut: cut - 1, local: before, next: Some((cut, local, local / dissolve)) });
        }
        Some(Moment { cut, local, next: None })
    }

    /// Checks everything except whether tracks fit the scene.
    pub fn check(&self) -> Result<(), String> {
        for (name, c) in &self.clips {
            check_clip(c).map_err(|e| format!("clip {name:?}: {e}"))?;
        }
        self.check_shots()?;
        self.audio.check()?;
        for (name, layers) in &self.recipes {
            check_recipe(layers).map_err(|e| format!("emitter {name:?}: {e}"))?;
        }
        self.effects.iter().try_for_each(|e| check_effect(e).map_err(|m| format!("effect {:?}: {m}", e.name)))
    }

    /// Checks shots and the movie, without looking into clips.
    pub fn check_shots(&self) -> Result<(), String> {
        for (name, s) in &self.shots {
            self.check_shot(s).map_err(|e| format!("shot {name:?}: {e}"))?;
        }
        for (name, t) in &self.audio.tracks {
            if let Some(s) = t.clips.iter().filter_map(|c| c.shot.as_ref()).find(|s| !self.shots.contains_key(*s)) {
                return Err(format!("audio {name:?}: shot {s:?} does not exist"));
            }
        }
        self.check_cuts()
    }

    fn check_shot(&self, s: &Shot) -> Result<(), String> {
        if !(s.seconds.is_finite() && s.seconds > 0.0) {
            return Err("duration must be more than 0".into());
        }
        let look = s.backdrop.iter().flat_map(|b| [b.from, b.to]).flatten().all(f32::is_finite)
            && s.world_light.iter().all(|w| {
                [w.top, w.horizon, w.bottom, [w.ambient, w.intensity, 0.0]].iter().flatten().all(|v| v.is_finite())
            });
        if !look {
            return Err("a colour is not finite".into());
        }
        for p in &s.plays {
            if !self.clips.contains_key(&p.clip) {
                return Err(format!("clip {:?} does not exist", p.clip));
            }
            let zero_up = [p.at, p.from, p.fade_in, p.fade_out, p.seconds.unwrap_or(0.0)];
            if !zero_up.iter().all(|v| v.is_finite() && *v >= 0.0) {
                return Err(format!("play {:?}: times must be 0 or more", p.clip));
            }
            if !(p.speed.is_finite() && p.speed > 0.0 && (0.0..=1.0).contains(&p.weight)) {
                return Err(format!("play {:?}: speed must be more than 0, weight within 0 and 1", p.clip));
            }
        }
        s.effects.iter().try_for_each(|e| check_effect(e).map_err(|m| format!("effect {:?}: {m}", e.name)))?;
        s.captions.iter().try_for_each(|c| check_caption(c).map_err(|m| format!("caption {:?}: {m}", c.text)))
    }

    fn check_cuts(&self) -> Result<(), String> {
        for (i, c) in self.cuts.iter().enumerate() {
            let Some(shot) = self.shots.get(&c.shot) else { return Err(format!("shot {:?} does not exist", c.shot)) };
            let bad = |m: &str| Err(format!("dissolve into shot {:?}: {m}", c.shot));
            if !(c.dissolve.is_finite() && c.dissolve >= 0.0) {
                return bad("must be 0 or more seconds");
            }
            if i == 0 && c.dissolve > 0.0 {
                return bad("there is no shot before it");
            }
            // A dissolve must be over before the next one starts.
            let after = self.cuts.get(i + 1).map_or(0.0, |n| n.dissolve);
            if c.dissolve + after > shot.seconds {
                return bad("the shot is too short for its dissolves");
            }
            if c.dissolve > 0.0 && c.dissolve > self.cut_seconds(i - 1) {
                return bad("the shot before it is too short");
            }
        }
        Ok(())
    }
}

pub fn check_clip(c: &Clip) -> Result<(), String> {
    if !(c.seconds.is_finite() && c.seconds > 0.0) {
        return Err("duration must be more than 0".into());
    }
    c.tracks.iter().try_for_each(|(id, keys)| check_keys(id.property, keys))
}

pub fn check_recipe(layers: &[Layer]) -> Result<(), String> {
    if layers.is_empty() {
        return Err("it has no layers".into());
    }
    if let Some(l) = layers.iter().enumerate().find(|(i, l)| layers[..*i].iter().any(|o| o.name == l.name)) {
        return Err(format!("{:?} is given twice", l.1.name));
    }
    layers.iter().try_for_each(Layer::check)
}

pub fn check_effect(e: &Effect) -> Result<(), String> {
    let mut numbers = vec![e.start, e.seconds];
    numbers.extend(e.at);
    match &e.kind {
        EffectKind::Particles { .. } => {}
        EffectKind::Emitter { scale, strength, .. } => {
            if !((1e-3..=1e3).contains(scale) && (0.0..=100.0).contains(strength)) {
                return Err("scale must be 0.001 to 1000 and strength 0 to 100".into());
            }
        }
        EffectKind::Debris { count, power, gravity, color } => {
            if !(1..=400).contains(count) {
                return Err("count must be 1 to 400".into());
            }
            numbers.extend([*power, *gravity]);
            numbers.extend(color);
        }
        EffectKind::Cape { size, grid, wind, color, .. } => {
            if !grid.iter().all(|n| (2..=64).contains(n)) {
                return Err("grid must be 2 to 64".into());
            }
            numbers.extend(size);
            numbers.extend(wind);
            numbers.extend(color);
        }
    }
    if !numbers.iter().all(|v| v.is_finite()) || e.start < 0.0 || e.seconds < 0.0 {
        return Err("times must be 0 or more, and all numbers finite".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time: f32, v: f32, ease: Ease) -> Key {
        Key { time, value: number(v), ease }
    }

    #[test]
    fn c1_named_curves_follow_their_formulas() {
        for i in 0..=1000 {
            let u = i as f32 / 1000.0;
            let d = f64::from(u);
            let want = [
                (Ease::Linear, d),
                (Ease::In, d * d),
                (Ease::Out, 1.0 - (1.0 - d) * (1.0 - d)),
                (Ease::InOut, 3.0 * d * d - 2.0 * d * d * d),
                (Ease::Smoother, 6.0 * d.powi(5) - 15.0 * d.powi(4) + 10.0 * d.powi(3)),
                (Ease::Step, 0.0),
            ];
            for (e, w) in want {
                assert!((f64::from(e.at(u)) - w).abs() <= 1e-6, "{e:?} at {u}");
            }
            let third = Ease::Bezier([1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0]);
            assert!((third.at(u) - Ease::InOut.at(u)).abs() <= 1e-5);
        }
    }

    #[test]
    fn c1_bezier_agrees_with_a_bisection_solver() {
        let mut x = 0x2545_F491u32;
        let mut unit = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32
        };
        for _ in 0..1000 {
            let c = [unit(), unit() * 3.0 - 1.0, unit(), unit() * 3.0 - 1.0];
            let u = unit();
            let point = |a: f32, b: f32, s: f64| {
                let (a, b, r) = (f64::from(a), f64::from(b), 1.0 - s);
                3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
            };
            let (mut lo, mut hi) = (0.0f64, 1.0f64);
            for _ in 0..80 {
                let m = (lo + hi) / 2.0;
                if point(c[0], c[2], m) < f64::from(u) {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            let want = point(c[1], c[3], lo);
            assert!((f64::from(Ease::Bezier(c).at(u)) - want).abs() <= 1e-4, "{c:?} at {u}");
        }
        for c in [[0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0], [0.0, 5.0, 0.0, 5.0]] {
            assert_eq!((Ease::Bezier(c).at(0.0), Ease::Bezier(c).at(1.0)), (0.0, 1.0));
            assert!(Ease::Bezier(c).at(0.5).is_finite());
        }
    }

    #[test]
    fn c1_values_are_held_outside_and_steps_jump_at_the_key() {
        let keys = [key(1.0, 10.0, Ease::Linear), key(2.0, 20.0, Ease::Step), key(4.0, 0.0, Ease::Linear)];
        let at = |t| sample(Property::Intensity, &keys, t).unwrap()[0];
        assert_eq!(
            [at(0.0), at(1.0), at(1.5), at(2.0), at(3.999), at(4.0), at(99.0)],
            [10.0, 10.0, 15.0, 20.0, 20.0, 0.0, 0.0]
        );
        assert_eq!(sample(Property::Intensity, &[], 1.0), None);
    }

    #[test]
    fn c1_rotation_turns_evenly_on_the_shortest_way() {
        let turn = |a: f32| {
            let q = Quat::from_axis_angle(crate::math::Vec3::new(0.0, 1.0, 0.0), a);
            [q.x, q.y, q.z, q.w]
        };
        // 170 degrees, stored with the opposite sign: still 170, not 190.
        let end = turn(170f32.to_radians()).map(|v| -v);
        let keys = [
            Key { time: 0.0, value: turn(0.0), ease: Ease::Linear },
            Key { time: 1.0, value: end, ease: Ease::Linear },
        ];
        for i in 0..=20 {
            let u = i as f32 / 20.0;
            let q = sample(Property::Rotation, &keys, u).unwrap();
            let angle = 2.0 * q[1].abs().atan2(q[3].abs());
            assert!((angle - u * 170f32.to_radians()).abs() <= 1e-3, "{u}: {angle}");
        }
    }

    fn film(parts: &[(f32, f32)]) -> Timeline {
        let mut t = Timeline::default();
        for (i, (seconds, dissolve)) in parts.iter().enumerate() {
            t.shots.insert(format!("{i}"), Shot::new(*seconds));
            t.cuts.push(Cut { shot: format!("{i}"), dissolve: *dissolve });
        }
        t
    }

    #[test]
    fn c6_dissolves_overlap_two_shots() {
        let t = film(&[(3.0, 0.0), (4.0, 1.0), (2.0, 0.0)]);
        t.check().unwrap();
        assert_eq!(t.starts(), vec![0.0, 2.0, 6.0, 8.0]);
        assert_eq!(t.locate(1.0), Some(Moment { cut: 0, local: 1.0, next: None }));
        assert_eq!(t.locate(2.25), Some(Moment { cut: 0, local: 2.25, next: Some((1, 0.25, 0.25)) }));
        assert_eq!(t.locate(3.0), Some(Moment { cut: 1, local: 1.0, next: None }));
        assert_eq!(t.locate(6.0), Some(Moment { cut: 2, local: 0.0, next: None }));
        assert_eq!(t.locate(50.0), Some(Moment { cut: 2, local: 2.0, next: None }));
        assert_eq!(t.locate(-1.0), Some(Moment { cut: 0, local: 0.0, next: None }));
        assert_eq!(Timeline::default().locate(0.0), None);
        for bad in [
            &[(3.0, 1.0)][..],
            &[(3.0, 0.0), (1.0, 2.0)],
            &[(1.0, 0.0), (4.0, 2.0)],
            &[(3.0, 0.0), (3.0, 2.0), (3.0, 2.0)],
        ] {
            assert!(film(bad).check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn c6_plays_loop_fade_and_run_at_their_speed() {
        let p = Play { at: 1.0, from: 0.5, speed: 2.0, looped: true, ..Play::new("c") };
        assert_eq!(p.clip_time(0.9, 5.0, 2.0), None);
        assert_eq!(p.clip_time(1.0, 5.0, 2.0), Some((0.5, 1.0)));
        assert_eq!(p.clip_time(2.0, 5.0, 2.0), Some((0.5, 1.0)));
        assert_eq!(p.clip_time(2.25, 5.0, 2.0), Some((1.0, 1.0)));
        assert_eq!(p.shot_time(1.5), 1.5);
        let p = Play { seconds: Some(4.0), fade_in: 1.0, fade_out: 2.0, weight: 0.5, ..Play::new("c") };
        assert_eq!(p.clip_time(0.5, 9.0, 1.0), Some((0.5, 0.25)));
        assert_eq!(p.clip_time(3.0, 9.0, 1.0), Some((3.0, 0.25)));
        assert_eq!(p.clip_time(4.5, 9.0, 1.0), None);
    }

    #[test]
    fn broken_keys_are_refused() {
        let p = Property::Intensity;
        assert!(check_keys(p, &[]).is_err());
        assert!(check_keys(p, &[key(1.0, 0.0, Ease::Linear), key(1.0, 1.0, Ease::Linear)]).is_err());
        assert!(check_keys(p, &[key(1.0, 0.0, Ease::Linear), key(0.5, 1.0, Ease::Linear)]).is_err());
        assert!(check_keys(p, &[key(f32::NAN, 0.0, Ease::Linear)]).is_err());
        assert!(check_keys(p, &[key(0.0, 0.0, Ease::Bezier([1.2, 0.0, 0.0, 0.0]))]).is_err());
    }

    #[test]
    fn property_names_go_both_ways() {
        for m in [false, true] {
            for n in Property::names(m) {
                let p = if m { Property::of_material(n) } else { Property::of_node(n) };
                assert_eq!(p.unwrap().name(), n);
            }
        }
    }
}
