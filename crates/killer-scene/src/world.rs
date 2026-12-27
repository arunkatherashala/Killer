//! World model: terrain, sky, scatter, placed props, weather and physics as
//! plain numbers. `killer-vm` reads and writes it as Killer text, `studio-world`
//! makes geometry from it and `studio-physics` moves the bodies.

use std::collections::BTreeMap;

type Checked = Result<(), String>;

fn fail(text: impl Into<String>) -> Checked {
    Err(text.into())
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|v| v.is_finite())
}

/// Everything of a project that is a recipe instead of a node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldDef {
    pub terrain: Option<Terrain>,
    pub sky: Option<Sky>,
    pub scatters: Vec<Scatter>,
    pub props: Vec<PropPlace>,
    pub weather: Vec<Weather>,
    /// By the id of the node that the body moves.
    pub bodies: BTreeMap<u64, Body>,
    pub constraints: Vec<Constraint>,
    /// By the name of the clip that receives the keys.
    pub simulations: BTreeMap<String, Simulation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noise {
    /// Rolling hills.
    Fbm,
    /// Sharp crests.
    Ridged,
}

pub const NOISES: [(&str, Noise); 2] = [("fbm", Noise::Fbm), ("ridged", Noise::Ridged)];

#[derive(Clone, Debug, PartialEq)]
pub struct Terrain {
    pub name: String,
    pub seed: u32,
    /// Side of the square in metres; its middle is at the origin.
    pub size: f32,
    /// Squares along one side, a multiple of [`CHUNK`].
    pub cells: u32,
    /// Height between the lowest and the highest noise value.
    pub height: f32,
    /// Added to every height.
    pub base: f32,
    pub noise: Noise,
    /// Width in metres of the largest shapes.
    pub scale: f32,
    pub octaves: u32,
    /// Strength of each finer octave against the one before.
    pub gain: f32,
    /// Distance of the first step to less detail; 0 is full detail everywhere.
    pub lod: f32,
    /// Added on top of the noise, in this order.
    pub hills: Vec<Hill>,
    /// Even places, after noise and hills.
    pub flats: Vec<Flat>,
    /// The last layer whose rule holds is shown; the first is the ground.
    pub layers: Vec<Layer>,
    pub water: Option<Water>,
}

/// Squares along one side of a terrain chunk.
pub const CHUNK: u32 = 64;

impl Default for Terrain {
    fn default() -> Self {
        Terrain {
            name: "Terrain".into(),
            seed: 1,
            size: 200.0,
            cells: 256,
            height: 12.0,
            base: 0.0,
            noise: Noise::Fbm,
            scale: 60.0,
            octaves: 5,
            gain: 0.5,
            lod: 80.0,
            hills: Vec::new(),
            flats: Vec::new(),
            layers: Vec::new(),
            water: None,
        }
    }
}

/// A smooth hill, or a pit with a negative height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hill {
    pub at: [f32; 2],
    pub radius: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flat {
    pub at: [f32; 2],
    pub radius: f32,
    /// Width of the slope around the even place.
    pub blend: f32,
    pub level: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    pub color: [f32; 3],
    pub roughness: f32,
    /// Patchiness of the colour.
    pub variation: f32,
    /// Shown on slopes between these angles (degrees)...
    pub slope: [f32; 2],
    /// ...and between these heights.
    pub level: [f32; 2],
    /// How far noise moves the border: degrees on slopes, metres in height.
    pub wobble: f32,
}

impl Layer {
    pub fn new(name: impl Into<String>) -> Layer {
        Layer {
            name: name.into(),
            color: [0.3, 0.45, 0.2],
            roughness: 0.95,
            variation: 0.25,
            slope: [0.0, 90.0],
            level: [-10_000.0, 10_000.0],
            wobble: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Water {
    pub level: f32,
    pub color: [f32; 3],
    pub roughness: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sky {
    pub preset: String,
    /// Height above the horizon and compass direction (0 = -Z, 90 = +X), degrees.
    pub sun: [f32; 2],
    /// 0 is clear air, 1 a milky sky.
    pub haze: f32,
    /// How fast things fade with distance, per metre.
    pub fog: f32,
    /// Distance without fog.
    pub fog_start: f32,
    pub stars: f32,
    /// Factor for all light of the sky and the sun.
    pub power: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scatter {
    pub name: String,
    pub prop: String,
    pub seed: u32,
    /// Pieces per square metre.
    pub density: f32,
    /// Least distance between two pieces.
    pub spacing: f32,
    pub slope: [f32; 2],
    pub level: [f32; 2],
    pub scale: [f32; 2],
    /// Number of different shapes.
    pub variants: u32,
    /// Leans with the ground (0 = upright, 1 = along its normal).
    pub lean: f32,
    /// Circle x, z, radius the pieces stay in; radius 0 is the whole terrain.
    pub area: [f32; 3],
    /// Circles x, z, radius without pieces.
    pub avoid: Vec<[f32; 3]>,
}

impl Scatter {
    pub fn new(name: impl Into<String>, prop: impl Into<String>) -> Scatter {
        Scatter {
            name: name.into(),
            prop: prop.into(),
            seed: 1,
            density: 0.01,
            spacing: 1.0,
            slope: [0.0, 30.0],
            level: [-10_000.0, 10_000.0],
            scale: [0.8, 1.2],
            variants: 3,
            lean: 0.0,
            area: [0.0; 3],
            avoid: Vec::new(),
        }
    }
}

/// One prop set down by hand; it stands on the ground.
#[derive(Clone, Debug, PartialEq)]
pub struct PropPlace {
    pub name: String,
    pub prop: String,
    pub variant: u32,
    pub at: [f32; 2],
    /// Above the ground.
    pub lift: f32,
    /// Degrees around the vertical axis.
    pub turn: f32,
    pub scale: f32,
    /// Bodies collide with its box.
    pub solid: bool,
}

impl PropPlace {
    pub fn new(name: impl Into<String>, prop: impl Into<String>, at: [f32; 2]) -> PropPlace {
        let (name, prop) = (name.into(), prop.into());
        PropPlace { name, prop, variant: 0, at, lift: 0.0, turn: 0.0, scale: 1.0, solid: false }
    }
}

/// Falling rain or snow around the camera. Only data: see `studio_world::weather`.
#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    pub preset: String,
    pub count: u32,
    /// Metres per second.
    pub fall: f32,
    pub wind: [f32; 2],
    /// Sideways wander of each piece in metres.
    pub sway: f32,
    /// Width and length of one piece in metres.
    pub size: [f32; 2],
    pub color: [f32; 3],
    /// Side and height of the box around the camera.
    pub area: [f32; 2],
    pub start: f32,
    /// 0 is until the end of the film.
    pub seconds: f32,
    pub seed: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyKind {
    /// Falls and is pushed.
    #[default]
    Free,
    /// Never moves.
    Fixed,
    /// Follows the clip of the simulation and pushes others.
    Moved,
}

pub const BODY_KINDS: [(&str, BodyKind); 3] =
    [("free", BodyKind::Free), ("fixed", BodyKind::Fixed), ("moved", BodyKind::Moved)];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Collider {
    /// By the shape of the node: a sphere for spheres, else a box or convex hull.
    #[default]
    Auto,
    Box,
    Sphere,
    Capsule,
    Convex,
}

pub const COLLIDERS: [(&str, Collider); 5] = [
    ("auto", Collider::Auto),
    ("box", Collider::Box),
    ("sphere", Collider::Sphere),
    ("capsule", Collider::Capsule),
    ("convex", Collider::Convex),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    pub kind: BodyKind,
    pub collider: Collider,
    /// Kilograms per cubic metre.
    pub density: f32,
    pub friction: f32,
    /// 0 does not bounce, 1 bounces back to the same height.
    pub bounce: f32,
    /// Resistance to rolling, for fruit on grass.
    pub rolling: f32,
    pub velocity: [f32; 3],
    /// Radians per second.
    pub spin: [f32; 3],
    /// Rests until something hits it.
    pub asleep: bool,
}

impl Default for Body {
    fn default() -> Self {
        Body {
            kind: BodyKind::Free,
            collider: Collider::Auto,
            density: 500.0,
            friction: 0.6,
            bounce: 0.1,
            rolling: 0.0,
            velocity: [0.0; 3],
            spin: [0.0; 3],
            asleep: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Constraint {
    pub name: String,
    pub first: u64,
    /// `None` is the world.
    pub second: Option<u64>,
    /// Place in the world when the simulation starts.
    pub at: [f32; 3],
    /// A hinge turns around this axis; `None` is a ball joint.
    pub axis: Option<[f32; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Simulation {
    pub seconds: f32,
    /// Steps per second.
    pub rate: u32,
    /// Solver steps inside each step.
    pub substeps: u32,
    pub gravity: f32,
    /// Clip that moves the `moved` bodies.
    pub follow: Option<String>,
}

impl Default for Simulation {
    fn default() -> Self {
        Simulation { seconds: 5.0, rate: 120, substeps: 4, gravity: 9.81, follow: None }
    }
}

impl Terrain {
    pub fn check(&self) -> Checked {
        let numbers = [self.size, self.height, self.base, self.scale, self.gain, self.lod];
        if !finite(&numbers) || self.size <= 0.0 || self.scale <= 0.0 || self.lod < 0.0 {
            return fail("terrain: size and scale must be more than 0, and all numbers finite");
        }
        if !(CHUNK..=4096).contains(&self.cells) || !self.cells.is_multiple_of(CHUNK) {
            return fail(format!("terrain: cells must be a multiple of {CHUNK} from {CHUNK} to 4096"));
        }
        if !(1..=12).contains(&self.octaves) || !(0.0..=1.0).contains(&self.gain) {
            return fail("terrain: octaves must be 1 to 12, gain 0 to 1");
        }
        if self.hills.iter().any(|h| !finite(&[h.at[0], h.at[1], h.radius, h.height]) || h.radius <= 0.0) {
            return fail("hill: radius must be more than 0");
        }
        let flat =
            |f: &Flat| finite(&[f.at[0], f.at[1], f.radius, f.blend, f.level]) && f.radius >= 0.0 && f.blend > 0.0;
        if !self.flats.iter().all(flat) {
            return fail("flat: blend must be more than 0");
        }
        for l in &self.layers {
            let all = [l.color[0], l.color[1], l.color[2], l.roughness, l.variation, l.wobble];
            if !finite(&all) || !finite(&l.slope) || !finite(&l.level) {
                return fail(format!("layer {:?}: a number is not finite", l.name));
            }
        }
        match self.water {
            Some(w) if !finite(&[w.level, w.roughness]) || !finite(&w.color) => fail("water: a number is not finite"),
            _ => Ok(()),
        }
    }
}

impl WorldDef {
    pub fn is_empty(&self) -> bool {
        *self == WorldDef::default()
    }

    /// Checks everything except whether nodes and clips exist.
    pub fn check(&self) -> Checked {
        self.terrain.as_ref().map_or(Ok(()), Terrain::check)?;
        if let Some(s) = &self.sky {
            let all = [s.sun[0], s.sun[1], s.haze, s.fog, s.fog_start, s.stars, s.power];
            if !finite(&all) || s.sun[0].abs() > 90.0 || s.fog < 0.0 || s.fog_start < 0.0 || s.power < 0.0 {
                return fail("sky: the sun's height must be -90 to 90 degrees, fog and power 0 or more");
            }
        }
        for s in &self.scatters {
            let bad = |m: &str| fail(format!("scatter {:?}: {m}", s.name));
            let lists = [s.slope, s.level, s.scale];
            let circles = s.avoid.iter().chain([&s.area]).flatten().all(|v| v.is_finite());
            if !finite(&[s.density, s.spacing, s.lean]) || !lists.iter().all(|l| finite(l)) || !circles {
                return bad("a number is not finite");
            }
            if s.density < 0.0 || s.spacing < 0.0 || s.scale[0] <= 0.0 || s.scale[1] < s.scale[0] {
                return bad("density and spacing must be 0 or more, scale [small, large]");
            }
            if !(1..=16).contains(&s.variants) {
                return bad("variants must be 1 to 16");
            }
        }
        for p in &self.props {
            if !finite(&[p.at[0], p.at[1], p.lift, p.turn, p.scale]) || p.scale <= 0.0 {
                return fail(format!("prop {:?}: scale must be more than 0, and all numbers finite", p.name));
            }
        }
        for w in &self.weather {
            let bad = |m: &str| fail(format!("weather {:?}: {m}", w.preset));
            let all = [w.fall, w.wind[0], w.wind[1], w.sway, w.size[0], w.size[1], w.area[0], w.area[1], w.start];
            if !finite(&all) || !finite(&w.color) || !w.seconds.is_finite() {
                return bad("a number is not finite");
            }
            if w.count > 20_000 || w.area[0] <= 0.0 || w.area[1] <= 0.0 || w.start < 0.0 || w.seconds < 0.0 {
                return bad("count is at most 20000, area more than 0, times 0 or more");
            }
        }
        for (id, b) in &self.bodies {
            let bad = |m: &str| fail(format!("body {id}: {m}"));
            if !finite(&[b.density, b.friction, b.bounce, b.rolling]) || !finite(&b.velocity) || !finite(&b.spin) {
                return bad("a number is not finite");
            }
            if b.density <= 0.0 || b.friction < 0.0 || !(0.0..=1.0).contains(&b.bounce) || b.rolling < 0.0 {
                return bad("density must be more than 0, friction and rolling 0 or more, bounce 0 to 1");
            }
        }
        for c in &self.constraints {
            let axis = c.axis.unwrap_or([0.0, 1.0, 0.0]);
            if !finite(&c.at) || !finite(&axis) || axis.iter().map(|v| v * v).sum::<f32>() < 1e-12 {
                return fail(format!("constraint {:?}: place and axis must be usable numbers", c.name));
            }
            if Some(c.first) == c.second {
                return fail(format!("constraint {:?}: a body cannot be tied to itself", c.name));
            }
            if let Some(id) = [Some(c.first), c.second].into_iter().flatten().find(|id| !self.bodies.contains_key(id)) {
                return fail(format!("constraint {:?}: node {id} has no body", c.name));
            }
        }
        for (name, s) in &self.simulations {
            if !(finite(&[s.seconds, s.gravity]) && s.seconds > 0.0 && s.seconds <= 600.0) {
                return fail(format!("simulate {name:?}: seconds must be more than 0 and at most 600"));
            }
            if !(30..=1000).contains(&s.rate) || !(1..=32).contains(&s.substeps) {
                return fail(format!("simulate {name:?}: rate must be 30 to 1000, substeps 1 to 32"));
            }
            if s.follow.as_ref() == Some(name) {
                return fail(format!("simulate {name:?}: it cannot follow its own clip"));
            }
        }
        Ok(())
    }

    /// Nodes the world names.
    pub fn nodes(&self) -> impl Iterator<Item = u64> + '_ {
        self.bodies.keys().copied()
    }

    /// Without the bodies of these nodes and what ties them.
    pub fn without_nodes(&self, gone: impl Fn(u64) -> bool) -> WorldDef {
        let mut w = self.clone();
        w.bodies.retain(|id, _| !gone(*id));
        w.constraints.retain(|c| !gone(c.first) && !c.second.is_some_and(&gone));
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_name_the_mistake() {
        let mut w = WorldDef::default();
        assert!(w.is_empty() && w.check().is_ok());
        w.terrain = Some(Terrain { cells: 100, ..Terrain::default() });
        assert!(w.check().unwrap_err().contains("multiple of 64"));
        w.terrain = None;
        let tie = Constraint { name: "c".into(), first: 1, second: Some(2), at: [0.0; 3], axis: None };
        w.constraints.push(tie);
        assert!(w.check().unwrap_err().contains("node 1 has no body"));
        w.bodies = BTreeMap::from([(1, Body::default()), (2, Body::default())]);
        assert!(w.check().is_ok());
        let less = w.without_nodes(|id| id == 2);
        assert!(less.constraints.is_empty() && less.bodies.len() == 1 && less.check().is_ok());
    }
}
