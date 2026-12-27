//! Particle recipes and where their particles are at one moment.
//!
//! Nothing is stepped: every particle is a formula of its number, the seed and
//! the time, so any moment of the film can be asked for alone and always gives
//! the same bits. Gravity, wind and drag are solved exactly, the way after a
//! bounce starts anew at the plane, and turbulence is a smooth offset.

use std::f32::consts::{PI, TAU};

/// Where particles are born.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum From {
    #[default]
    Point,
    /// Anywhere in a box of size `area`.
    Box,
    /// On a disc of radius `area[0]`; the outer ones leave more to the side.
    Cone,
    /// In a ball of radius `area[0]`.
    Ball,
    /// On the triangles of the node the effect follows.
    Surface,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// A round glow.
    #[default]
    Soft,
    /// A puff with a torn edge.
    Smoke,
    /// A thin bright line along the way.
    Spark,
    /// A hard piece with corners.
    Chip,
}

pub const FROM_NAMES: [(&str, From); 5] = [
    ("point", From::Point),
    ("box", From::Box),
    ("cone", From::Cone),
    ("ball", From::Ball),
    ("surface", From::Surface),
];

pub const LOOK_NAMES: [(&str, Look); 4] =
    [("soft", Look::Soft), ("smoke", Look::Smoke), ("spark", Look::Spark), ("chip", Look::Chip)];

/// One kind of particle in a recipe. Lengths in metres, times in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    pub from: From,
    pub area: [f32; 3],
    /// Particles born at once, and per second after that.
    pub burst: u32,
    pub rate: f32,
    pub delay: f32,
    /// How long new ones are born; 0 = as long as the effect runs.
    pub stream: f32,
    /// Shortest and longest life.
    pub life: [f32; 2],
    pub speed: [f32; 2],
    pub direction: [f32; 3],
    /// Largest angle to `direction` in degrees; 180 = every way.
    pub spread: f32,
    /// Downwards; negative rises.
    pub gravity: f32,
    pub wind: [f32; 3],
    /// How fast a particle takes on the speed of the wind, per second.
    pub drag: f32,
    /// Largest sideways offset at the end of a life, and the size of the swirls.
    pub turbulence: f32,
    pub swirl: f32,
    /// Height of a plane in the world the particles fall on.
    pub floor: Option<f32>,
    /// Part of the speed kept after a hit.
    pub bounce: f32,
    /// Radius over the life, evenly spread values.
    pub size: Vec<f32>,
    /// Part of the size that differs between particles.
    pub vary: f32,
    pub color: Vec<[f32; 3]>,
    pub alpha: Vec<f32>,
    /// Brightness of the colour in scene values.
    pub glow: f32,
    /// Light is added; otherwise the particle covers what is behind it.
    pub add: bool,
    pub look: Look,
    /// Length along the way: seconds of movement.
    pub stretch: f32,
    /// Degrees per second.
    pub spin: f32,
    /// How much the lamps light the particle; 0 = `glow` alone.
    pub lit: f32,
}

/// Most particles of one layer that may live at once.
pub const MAX_ALIVE: f32 = 200_000.0;
/// Most values in a curve over the life.
pub const MAX_CURVE: usize = 16;

impl Default for Layer {
    fn default() -> Self {
        Layer {
            name: String::new(),
            from: From::Point,
            area: [0.5; 3],
            burst: 0,
            rate: 0.0,
            delay: 0.0,
            stream: 0.0,
            life: [1.0, 1.0],
            speed: [1.0, 1.0],
            direction: [0.0, 1.0, 0.0],
            spread: 20.0,
            gravity: 0.0,
            wind: [0.0; 3],
            drag: 0.0,
            turbulence: 0.0,
            swirl: 1.0,
            floor: None,
            bounce: 0.4,
            size: vec![0.1],
            vary: 0.3,
            color: vec![[1.0; 3]],
            alpha: vec![1.0],
            glow: 1.0,
            add: false,
            look: Look::Soft,
            stretch: 0.0,
            spin: 0.0,
            lit: 0.0,
        }
    }
}

impl Layer {
    pub fn check(&self) -> Result<(), String> {
        let zero_up = |v: &[f32]| v.iter().all(|v| v.is_finite() && *v >= 0.0);
        let finite = |v: &[f32]| v.iter().all(|v| v.is_finite());
        let curve = |n: usize| (1..=MAX_CURVE).contains(&n);
        let rules = [
            (self.burst > 0 || self.rate > 0.0, "give burst = count or rate = count per second"),
            (zero_up(&[self.rate, self.delay, self.stream]), "rate, delay and stream must be 0 or more"),
            (self.life[0] > 0.0 && self.life[1] >= self.life[0] && self.life[1] <= 1000.0, "life must be more than 0, the shortest first"),
            (zero_up(&self.area), "area must hold lengths of 0 or more"),
            (finite(&self.speed) && finite(&self.direction) && finite(&self.wind) && self.gravity.is_finite(), "numbers must be finite"),
            (self.direction.iter().any(|v| *v != 0.0), "direction must not be [0, 0, 0]"),
            ((0.0..=180.0).contains(&self.spread), "spread must be 0 to 180 degrees"),
            (zero_up(&[self.drag, self.turbulence, self.stretch, self.glow]), "drag, turbulence, stretch and glow must be 0 or more"),
            (self.swirl > 0.0 && self.swirl.is_finite() && self.spin.is_finite(), "swirl must be more than 0"),
            (self.floor.is_none_or(f32::is_finite), "floor must be a height"),
            ([self.bounce, self.vary, self.lit].iter().all(|v| (0.0..=1.0).contains(v)), "bounce, vary and lit must be 0 to 1"),
            (curve(self.size.len()) && curve(self.color.len()) && curve(self.alpha.len()), "size, color and alpha take 1 to 16 values"),
            (zero_up(&self.size), "size must be 0 or more"),
            (self.alpha.iter().all(|v| (0.0..=1.0).contains(v)), "alpha must be 0 to 1"),
            (self.color.iter().all(|c| zero_up(c)), "a colour must not be negative"),
            (self.burst as f32 + self.rate * self.life[1] <= MAX_ALIVE, "more than 200000 particles would live at once"),
        ];
        rules.iter().find(|(ok, _)| !ok).map_or(Ok(()), |(_, m)| Err(format!("{:?}: {m}", self.name)))
    }
}

/// How long a recipe is seen after its last particle is born.
pub fn tail(layers: &[Layer]) -> f32 {
    layers.iter().map(|l| l.life[1]).fold(0.0, f32::max)
}

/// Triangles that particles are born on, in world space.
#[derive(Clone, Debug, Default)]
pub struct Surface {
    corners: Vec<[[f32; 3]; 3]>,
    /// Sum of the areas up to and including each triangle.
    areas: Vec<f32>,
}

impl Surface {
    pub fn new(corners: Vec<[[f32; 3]; 3]>) -> Surface {
        let mut sum = 0.0;
        let area = |t: &[[f32; 3]; 3]| length(cross(sub(t[1], t[0]), sub(t[2], t[0]))) * 0.5;
        let areas = corners.iter().map(|t| {
            sum += area(t);
            sum
        });
        Surface { areas: areas.collect(), corners }
    }

    fn at(&self, which: f32, a: f32, b: f32) -> Option<[f32; 3]> {
        let want = which * self.areas.last()?;
        let i = self.areas.partition_point(|s| *s <= want).min(self.corners.len() - 1);
        let t = &self.corners[i];
        let (a, b) = if a + b > 1.0 { (1.0 - a, 1.0 - b) } else { (a, b) };
        Some(add(t[0], add(scaled(sub(t[1], t[0]), a), scaled(sub(t[2], t[0]), b))))
    }
}

/// Where and how large an effect is.
#[derive(Clone, Copy, Debug)]
pub struct Place<'a> {
    pub at: [f32; 3],
    /// Times all lengths.
    pub scale: f32,
    /// Times the number of particles.
    pub strength: f32,
    pub surface: Option<&'a Surface>,
}

/// What is drawn for one particle, ready for the graphics card:
/// place and radius; linear colour (brightness included) and alpha; half the
/// stretched length as a world vector and the turn in radians; look, 1 for
/// added light, lit and a random number.
pub type Sprite = [[f32; 4]; 4];

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scaled(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|v| v * s)
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn length(a: [f32; 3]) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// Random numbers of one particle.
struct Dice(u64);

impl Dice {
    fn new(seed: u64, layer: usize, particle: u64) -> Dice {
        Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((layer as u64 + 1) << 48) ^ particle.wrapping_mul(0xD6E8_FEB8_6659_FD93))
    }
    /// 0 up to but not including 1.
    fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
    fn between(&mut self, [lo, hi]: [f32; 2]) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// Value of evenly spread points at `u` within 0 and 1.
fn curve<T: Copy>(points: &[T], u: f32, mix: impl Fn(T, T, f32) -> T) -> T {
    let x = u.clamp(0.0, 1.0) * (points.len() - 1) as f32;
    let i = (x as usize).min(points.len().saturating_sub(2));
    match points.get(i + 1) {
        Some(next) => mix(points[i], *next, x - i as f32),
        None => points[i],
    }
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Smooth noise from -1 to 1.
fn noise(p: [f32; 3], salt: u32) -> f32 {
    let base = p.map(f32::floor);
    let f: [f32; 3] = std::array::from_fn(|i| p[i] - base[i]);
    let s = f.map(|f| f * f * (3.0 - 2.0 * f));
    let b = base.map(|v| v as i32 as u32);
    let corner = |x: u32, y: u32, z: u32| {
        let mut h = b[0].wrapping_add(x).wrapping_mul(0x9E37_79B1)
            ^ b[1].wrapping_add(y).wrapping_mul(0x85EB_CA77)
            ^ b[2].wrapping_add(z).wrapping_mul(0xC2B2_AE3D)
            ^ salt.wrapping_mul(0x27D4_EB2F);
        h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
        h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
        ((h ^ (h >> 15)) >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    };
    let mix = |a: f32, b: f32, u: f32| a + (b - a) * u;
    let x = |y, z| mix(corner(0, y, z), corner(1, y, z), s[0]);
    mix(mix(x(0, 0), x(1, 0), s[1]), mix(x(0, 1), x(1, 1), s[1]), s[2])
}

/// Movement under gravity, wind and drag, per axis: `v' = pull - drag (v - wind)`.
struct Flight {
    drag: f64,
    pull: [f64; 3],
    wind: [f64; 3],
}

impl Flight {
    /// Factors of the start speed, the pull and the wind on the way, and the
    /// part of the start speed that is left.
    fn factors(&self, t: f64) -> (f64, f64, f64, f64) {
        let kt = self.drag * t;
        if kt < 1e-3 {
            // Series: the exact form loses its digits here.
            let e = t * (1.0 - kt / 2.0 + kt * kt / 6.0);
            return (e, t * t * (0.5 - kt / 6.0 + kt * kt / 24.0), t - e, (-kt).exp());
        }
        let left = (-kt).exp();
        let e = (1.0 - left) / self.drag;
        (e, (t - e) / self.drag, t - e, left)
    }

    fn way(&self, axis: usize, v: f64, t: f64) -> f64 {
        let (e, g, w, _) = self.factors(t);
        v * e + self.pull[axis] * g + self.wind[axis] * w
    }

    fn speed(&self, axis: usize, v: f64, t: f64) -> f64 {
        let (e, _, _, left) = self.factors(t);
        v * left + self.pull[axis] * e + self.wind[axis] * (1.0 - left)
    }

    /// When the height `h` above the plane is used up, within `t`.
    fn hit(&self, h: f64, v: f64, t: f64) -> Option<f64> {
        let height = |t: f64| h + self.way(1, v, t);
        // The speed only ever rises or only ever falls, so the lowest place is
        // at the end or where the speed is 0.
        let mut end = t;
        if height(end) >= 0.0 {
            if !(v < 0.0 && self.speed(1, v, t) > 0.0) {
                return None;
            }
            let (mut lo, mut hi) = (0.0, t);
            for _ in 0..40 {
                let mid = (lo + hi) * 0.5;
                if self.speed(1, v, mid) < 0.0 { lo = mid } else { hi = mid }
            }
            end = hi;
            if height(end) >= 0.0 {
                return None;
            }
        }
        let (mut lo, mut hi) = (0.0, end);
        let mut at = end * 0.5;
        for _ in 0..60 {
            let y = height(at);
            if y >= 0.0 { lo = at } else { hi = at }
            if y.abs() < 1e-9 || hi - lo < 1e-9 {
                break;
            }
            let next = at - y / self.speed(1, v, at);
            at = if next > lo && next < hi { next } else { (lo + hi) * 0.5 };
        }
        Some(at)
    }

    /// Place and speed after `t` seconds.
    fn fly(&self, mut p: [f64; 3], mut v: [f64; 3], mut t: f64, floor: Option<f64>, bounce: f64) -> ([f64; 3], [f64; 3]) {
        const BOUNCES: usize = 5;
        if let Some(floor) = floor {
            p[1] = p[1].max(floor);
            for n in 0..=BOUNCES {
                let Some(hit) = self.hit(p[1] - floor, v[1], t) else { break };
                let at: [f64; 3] = std::array::from_fn(|i| p[i] + self.way(i, v[i], hit));
                let speed: [f64; 3] = std::array::from_fn(|i| self.speed(i, v[i], hit));
                p = [at[0], floor, at[2]];
                t -= hit;
                let up = -speed[1] * bounce;
                if n == BOUNCES || up < 0.05 {
                    return (p, [0.0; 3]);
                }
                let along = 0.5 + 0.5 * bounce;
                v = [speed[0] * along, up, speed[2] * along];
            }
        }
        // The factors are the same for all axes.
        let (e, g, w, left) = self.factors(t);
        let end = std::array::from_fn(|i| p[i] + v[i] * e + self.pull[i] * g + self.wind[i] * w);
        (end, std::array::from_fn(|i| v[i] * left + self.pull[i] * e + self.wind[i] * (1.0 - left)))
    }
}

/// Direction within `spread` degrees of `axis`, evenly over the sphere.
fn direction(axis: [f32; 3], spread: f32, d: &mut Dice) -> [f32; 3] {
    let axis = scaled(axis, 1.0 / length(axis));
    let cos = 1.0 - d.unit() * (1.0 - spread.to_radians().cos());
    let sin = (1.0 - cos * cos).max(0.0).sqrt();
    let turn = d.unit() * TAU;
    let side = if axis[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = cross(side, axis);
    let u = scaled(u, 1.0 / length(u));
    let w = cross(axis, u);
    add(scaled(axis, cos), add(scaled(u, sin * turn.cos()), scaled(w, sin * turn.sin())))
}

/// The numbers of the particles of a layer that can live at `t`.
fn alive(l: &Layer, t: f32, seconds: f32, strength: f32) -> (u64, std::ops::Range<u64>) {
    let t = t - l.delay;
    if t < 0.0 {
        return (0, 0..0);
    }
    let burst = if t <= l.life[1] { (l.burst as f32 * strength).round() as u64 } else { 0 };
    let rate = f64::from(l.rate * strength);
    if rate <= 0.0 {
        return (burst, 0..0);
    }
    let until = if l.stream > 0.0 { l.stream } else { (seconds - l.delay).max(0.0) };
    let last = (f64::from(t.min(until)) * rate).floor() as u64 + 1;
    let first = (f64::from(t - l.life[1]) * rate).ceil().max(0.0) as u64;
    (burst, first.min(last)..last)
}

/// `colors`: the layer's colours, linear.
fn particle(l: &Layer, colors: &[[f32; 3]], birth: f32, mut d: Dice, t: f32, place: &Place) -> Option<Sprite> {
    let age = t - l.delay - birth;
    let life = d.between(l.life);
    if !(0.0..life).contains(&age) {
        return None;
    }
    let u = age / life;
    let s = place.scale;
    let mut out = direction(l.direction, l.spread, &mut d);
    let (a, b, c) = (d.unit(), d.unit(), d.unit());
    let start = match l.from {
        From::Point => place.at,
        From::Box => add(place.at, scaled([(a - 0.5) * l.area[0], (b - 0.5) * l.area[1], (c - 0.5) * l.area[2]], s)),
        From::Cone => {
            let r = a.sqrt();
            // Outer particles lean outwards, up to `spread`.
            let side = [(b * TAU).cos() * r, 0.0, (b * TAU).sin() * r];
            let axis = scaled(l.direction, 1.0 / length(l.direction));
            out = add(axis, scaled(side, l.spread.min(80.0).to_radians().tan()));
            out = scaled(out, 1.0 / length(out));
            add(place.at, scaled(side, l.area[0] * s))
        }
        From::Ball => {
            let r = a.cbrt();
            let (y, turn) = (2.0 * b - 1.0, c * TAU);
            let flat = (1.0 - y * y).max(0.0).sqrt();
            add(place.at, scaled([turn.cos() * flat, y, turn.sin() * flat], r * l.area[0] * s))
        }
        From::Surface => place.surface.and_then(|f| f.at(a, b, c)).unwrap_or(place.at),
    };
    let speed = d.between(l.speed) * s;
    let flight = Flight {
        drag: l.drag.into(),
        pull: [0.0, f64::from(-l.gravity * s), 0.0],
        wind: l.wind.map(|w| f64::from(w * s)),
    };
    let (p, v) = flight.fly(start.map(f64::from), out.map(|o| f64::from(o * speed)), age.into(), l.floor.map(f64::from), l.bounce.into());
    let (mut p, v) = (p.map(|p| p as f32), v.map(|v| v as f32));
    if l.turbulence > 0.0 {
        let at = std::array::from_fn(|i| p[i] / (l.swirl * s) + [0.0, -0.35, 0.21][i] * age + birth * 0.13);
        let push = l.turbulence * s * u;
        (0..3).for_each(|i| p[i] += noise(at, i as u32 + 1) * push);
        if let Some(floor) = l.floor {
            p[1] = p[1].max(floor);
        }
    }
    let line = |a: f32, b: f32, u: f32| a + (b - a) * u;
    let size = curve(&l.size, u, line) * (1.0 + (d.unit() * 2.0 - 1.0) * l.vary) * s;
    let alpha = curve(&l.alpha, u, line);
    let color = curve(colors, u, |a, b, u| std::array::from_fn(|i| line(a[i], b[i], u))).map(|c| c * l.glow);
    let turn = d.unit() * TAU + l.spin.to_radians() * age * if d.unit() < 0.5 { -1.0 } else { 1.0 };
    let half = scaled(v, l.stretch * 0.5);
    let look = LOOK_NAMES.iter().position(|(_, k)| *k == l.look).unwrap_or(0) as f32;
    (size > 0.0 && alpha > 0.0).then_some([
        [p[0], p[1], p[2], size],
        [color[0], color[1], color[2], alpha],
        [half[0], half[1], half[2], turn % (2.0 * PI)],
        [look, l.add as u8 as f32, l.lit, d.unit()],
    ])
}

/// Adds the particles of a recipe `t` seconds after its start. `seconds` is how
/// long the effect runs.
pub fn emit(layers: &[Layer], seed: u64, t: f32, seconds: f32, place: &Place, out: &mut Vec<Sprite>) {
    for (n, l) in layers.iter().enumerate() {
        let (burst, stream) = alive(l, t, seconds, place.strength);
        let rate = f64::from(l.rate * place.strength);
        let colors: Vec<[f32; 3]> = l.color.iter().map(|c| c.map(to_linear)).collect();
        let one = |i: u64| {
            if i < burst {
                // Streamed particles have even numbers, those of a burst odd ones.
                particle(l, &colors, 0.0, Dice::new(seed, n, i * 2 + 1), t, place)
            } else {
                let k = stream.start + (i - burst);
                particle(l, &colors, (k as f64 / rate) as f32, Dice::new(seed, n, k * 2), t, place)
            }
        };
        let count = burst + (stream.end - stream.start);
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) as u64;
        if count < 4096 || workers < 2 {
            out.extend((0..count).filter_map(one));
            continue;
        }
        // Joined in order, so the number of workers changes nothing.
        let part = count.div_ceil(workers);
        let one = &one;
        std::thread::scope(|s| {
            let jobs: Vec<_> = (0..workers)
                .map(|w| (w * part)..((w + 1) * part).min(count))
                .map(|r| s.spawn(move || r.filter_map(one).collect::<Vec<_>>()))
                .collect();
            jobs.into_iter().for_each(|j| out.extend(j.join().expect("particle maths does not panic")));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(scale: f32) -> Place<'static> {
        Place { at: [0.0, 2.0, 0.0], scale, strength: 1.0, surface: None }
    }

    fn at(l: &Layer, seed: u64, t: f32) -> Vec<Sprite> {
        let mut out = Vec::new();
        l.check().unwrap();
        emit(std::slice::from_ref(l), seed, t, 10.0, &place(1.0), &mut out);
        out
    }

    fn unit(x: &mut u64) -> f64 {
        *x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*x >> 40) as f64 / (1u64 << 24) as f64
    }

    #[test]
    fn p2_flight_equals_the_formula_and_small_steps() {
        let mut x = 5;
        for n in 0..200 {
            let mut r = |a: f64, b: f64| a + (b - a) * unit(&mut x);
            // Very small drag needs the series.
            let drag = if n % 4 == 0 { 0.0 } else { r(-4.0, 1.0).exp2() * if n % 4 == 1 { 1e-3 } else { 1.0 } };
            let f = Flight { drag, pull: [0.0, -r(-3.0, 10.0), 0.0], wind: [r(-4.0, 4.0), r(-1.0, 1.0), r(-4.0, 4.0)] };
            let (v, t) = ([r(-5.0, 5.0), r(-5.0, 5.0), r(-5.0, 5.0)], r(0.1, 3.0));
            let (p, speed) = f.fly([0.0; 3], v, t, None, 0.0);
            let steps = 40_000;
            let dt = t / steps as f64;
            for i in 0..3 {
                // Midpoint steps.
                let (mut y, mut s) = (0.0, v[i]);
                for _ in 0..steps {
                    let push = |s: f64| f.pull[i] - f.drag * (s - f.wind[i]);
                    let mid = s + push(s) * dt * 0.5;
                    y += mid * dt;
                    s += push(mid) * dt;
                }
                assert!((p[i] - y).abs() <= 1e-2 * y.abs() + 1e-6 && (speed[i] - s).abs() <= 1e-2 * s.abs() + 1e-6);
                if drag > 0.01 {
                    let end = f.wind[i] + f.pull[i] / drag;
                    let want = end * t + (v[i] - end) * (1.0 - (-drag * t).exp()) / drag;
                    assert!((p[i] - want).abs() <= 1e-4 * want.abs() + 1e-9, "{} {want}", p[i]);
                } else if drag == 0.0 {
                    let want = v[i] * t + 0.5 * f.pull[i] * t * t;
                    assert!((p[i] - want).abs() <= 1e-4 * want.abs() + 1e-9);
                }
            }
        }
    }

    #[test]
    fn p2_bounces_get_lower_and_nothing_is_below_the_plane() {
        let f = Flight { drag: 0.1, pull: [0.0, -9.8, 0.0], wind: [1.0, 0.0, 0.0] };
        let height = |t: f64| f.fly([0.0, 2.0, 0.0], [1.0, 0.0, 0.0], t, Some(0.5), 0.6).0[1];
        let ys: Vec<f64> = (0..8000).map(|i| height(i as f64 * 1e-3)).collect();
        assert!(ys.iter().all(|y| *y >= 0.5));
        let tops: Vec<f64> = ys.windows(3).filter(|w| w[1] > w[0] && w[1] >= w[2]).map(|w| w[1]).collect();
        assert!(tops.len() >= 3 && tops.windows(2).all(|w| w[1] < w[0]), "{tops:?}");
        assert_eq!(*ys.last().unwrap(), 0.5, "at rest");
        // No jumps in between.
        assert!(ys.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
        for gravity in [9.0, -2.0, 0.0] {
            let l = Layer {
                burst: 400, rate: 300.0, life: [0.5, 4.0], speed: [0.0, 8.0], spread: 180.0, gravity, drag: 0.4,
                turbulence: 1.0, floor: Some(1.0), wind: [2.0, 0.4, 0.0], ..Layer::default()
            };
            for i in 0..60 {
                assert!(at(&l, 3, i as f32 * 0.1).iter().all(|s| s[0][1] >= 1.0));
            }
        }
    }

    #[test]
    fn p1_the_same_seed_gives_the_same_particles_in_any_order() {
        let l = Layer { rate: 9000.0, burst: 5000, life: [0.4, 2.0], turbulence: 0.5, drag: 1.0, gravity: 3.0, ..Layer::default() };
        let times = [0.0, 1.7, 0.3, 9.5, 11.0];
        let first: Vec<_> = times.iter().map(|t| at(&l, 1, *t)).collect();
        for (t, want) in times.iter().zip(&first).rev() {
            assert_eq!(at(&l, 1, *t), *want);
        }
        assert!(first[1].len() > 5000 && first[1] != at(&l, 2, 1.7));
        // The way of one particle is smooth: births do not renumber the others.
        let slow = Layer { rate: 5.0, vary: 0.0, life: [4.0, 4.0], ..Layer::default() };
        let (a, b) = (at(&slow, 1, 1.01), at(&slow, 1, 1.02));
        assert_eq!((a.len(), b.len()), (6, 6));
        assert!(a.iter().zip(&b).all(|(a, b)| length(sub([a[0][0], a[0][1], a[0][2]], [b[0][0], b[0][1], b[0][2]])) < 0.02));
    }

    #[test]
    fn p3_curves_have_their_values_at_start_middle_and_end() {
        let l = Layer {
            burst: 1, vary: 0.0, life: [2.0, 2.0], size: vec![0.1, 0.5, 0.2], alpha: vec![1.0, 0.5, 0.25],
            color: vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], glow: 3.0, ..Layer::default()
        };
        for (t, size, alpha, color) in
            [(0.0, 0.1, 1.0, [3.0, 0.0, 0.0]), (1.0, 0.5, 0.5, [0.0, 3.0, 0.0]), (1.99999, 0.2, 0.25, [0.0, 0.0, 3.0])]
        {
            let s = at(&l, 1, t)[0];
            assert!((s[0][3] - size).abs() < 1e-3 && (s[1][3] - alpha).abs() < 1e-3, "{s:?}");
            assert!((0..3).all(|i| (s[1][i] - color[i]).abs() < 1e-3), "{s:?}");
        }
        assert!(at(&l, 1, 2.0).is_empty());
    }

    #[test]
    fn births_fill_their_shape_and_scale_with_the_effect() {
        let base = Layer { burst: 3000, speed: [0.0, 0.0], area: [2.0, 1.0, 4.0], ..Layer::default() };
        let around = |from, scale: f32, inside: &dyn Fn([f32; 3]) -> bool| {
            let mut out = Vec::new();
            emit(&[Layer { from, ..base.clone() }], 1, 0.1, 1.0, &place(scale), &mut out);
            assert_eq!(out.len(), 3000);
            assert!(out.iter().all(|s| inside([s[0][0] / scale, (s[0][1] - 2.0) / scale, s[0][2] / scale])), "{from:?}");
        };
        for scale in [1.0, 2.5] {
            around(From::Point, scale, &|p| length(p) < 1e-5);
            around(From::Box, scale, &|p| p[0].abs() <= 1.0 && p[1].abs() <= 0.5 && p[2].abs() <= 2.0);
            around(From::Ball, scale, &|p| length(p) <= 2.001);
            around(From::Cone, scale, &|p| length(p) <= 2.001 && p[1].abs() < 1e-5);
        }
        // Three times the area gets three times the particles.
        let tri = |x: f32, w: f32| [[x, 0.0, 0.0], [x + w, 0.0, 0.0], [x, 1.0, 0.0]];
        let surface = Surface::new(vec![tri(0.0, 1.0), tri(10.0, 3.0)]);
        let mut out = Vec::new();
        let on = Place { surface: Some(&surface), ..place(1.0) };
        emit(&[Layer { from: From::Surface, ..base }], 1, 0.1, 1.0, &on, &mut out);
        let far = out.iter().filter(|s| s[0][0] >= 10.0).count() as f32 / 3000.0;
        assert!((far - 0.75).abs() < 0.03 && out.iter().all(|s| s[0][2] == 0.0), "{far}");
    }
}
