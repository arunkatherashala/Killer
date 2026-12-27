//! Particle VFX engine v1 (Killer 3.0): deterministic seeded
//! simulation — emitter, lifecycle (spawn/update/collide/expire),
//! velocity, gravity, turbulence, floor collision. Same seed +
//! preset + time always yields identical particles (visual
//! regression safe). Presets are `killer/studio/effects.killer`,
//! timeline-driven from Killer: hero.vfx("solar_sword", seed, t)
//! and studio.vfx("void_portal", x, y, z, seed, t).

use crate::math::{Quat, Vec3};
use crate::scene::{Color, Material, Mesh, Node};

#[derive(Clone, Debug, PartialEq)]
pub struct Particle {
    pub pos: Vec3,
    pub vel: Vec3,
    pub size: f32,
    pub life: f32,      // remaining 0..1 fraction
    pub color: Color,
}

/// Where particles are born.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start { Point, Ring, Shell, Ground }

/// How they leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion { Burst, Spiral, Outward }

/// Fixed geometry of an effect. `core` takes the core colour.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    /// The radius goes from `radius` to `radius + grow`; `spin` turns around Z.
    Ring { name: String, radius: f32, grow: f32, tube: f32, segments: u32, sides: u32, core: bool,
           at: Vec3, euler: Vec3, spin: f32, on_ground: bool },
    Beam { name: String, radius: f32, length: f32, core: bool, lift: f32, tilt: f32 },
    Bolt { name: String, parts: u32, radius: f32, top: f32, drop: f32, sway: f32, depth: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Emitter {
    pub preset: String,
    pub count: usize,
    pub speed: f32,
    pub spread: f32,
    pub gravity: f32,
    pub turbulence: f32,
    pub lifetime: f32,
    pub size: f32,
    pub color: Color,
    pub core_color: Color,
    pub direction: Vec3,
    pub start: Start,
    pub motion: Motion,
    pub looks: Vec<Look>,
}

/// Deterministic xorshift64* RNG (seeded; no system randomness).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        let mut x = self.0.max(1);
        x ^= x >> 12; x ^= x << 25; x ^= x >> 27;
        self.0 = x;
        ((x.wrapping_mul(0x2545F4914F6CDD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 { lo + self.next() * (hi - lo) }
}

/// Simulate the emitter at time `t` (seconds since effect start).
/// Fixed-step integration (1/120s) so results are frame-rate
/// independent and reproducible. Particles bounce on y=0 floor.
pub fn simulate(emitter: &Emitter, seed: u64, t: f32, origin: Vec3) -> Vec<Particle> {
    let mut rng = Rng(seed ^ 0x9E3779B97F4A7C15);
    let dir = emitter.direction.normalize();
    // Orthonormal basis around direction for spread cone.
    let helper = if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::new(1.0, 0.0, 0.0) };
    let u = dir.cross(helper).normalize();
    let v = dir.cross(u).normalize();
    struct P { pos: Vec3, vel: Vec3, age: f32, life: f32, size: f32, phase: f32, core: bool }
    let mut parts: Vec<P> = (0..emitter.count).map(|i| {
        let birth = (i as f32 / emitter.count as f32) * emitter.lifetime * 0.55;
        let life = emitter.lifetime * rng.range(0.55, 1.15);
        let spread = emitter.spread;
        let vel_dir = (dir + u * rng.range(-spread, spread) + v * rng.range(-spread, spread)).normalize();
        // Radial presets start on a ring/disc around the origin.
        let start = match emitter.start {
            Start::Ring => {
                let a = rng.range(0.0, std::f32::consts::TAU);
                let r = rng.range(0.75, 1.25);
                origin + Vec3::new(a.cos() * r, a.sin() * r, rng.range(-0.08, 0.08))
            }
            Start::Shell => {
                let a = rng.range(0.0, std::f32::consts::TAU);
                let b = rng.range(-0.9, 0.9);
                origin + Vec3::new(a.cos() * b.cos() * 1.25, b.sin() * 1.25, a.sin() * b.cos() * 0.55 + 0.45)
            }
            Start::Ground => {
                let a = rng.range(0.0, std::f32::consts::TAU);
                origin + Vec3::new(a.cos() * 0.25, 0.05, a.sin() * 0.25)
            }
            Start::Point => origin + u * rng.range(-0.08, 0.08) + v * rng.range(-0.08, 0.08),
        };
        let vel = if emitter.motion == Motion::Outward {
            let radial = Vec3::new(start.x - origin.x, 0.0, start.z - origin.z).normalize();
            radial * emitter.speed * rng.range(0.7, 1.25) + Vec3::new(0.0, rng.range(0.6, 2.0), 0.0)
        } else if emitter.motion == Motion::Spiral {
            // Spiral inward/upward around portal center.
            let rel = start - origin;
            Vec3::new(-rel.y, rel.x, 0.0).normalize() * emitter.speed + Vec3::new(0.0, 0.25, 0.35)
        } else {
            vel_dir * emitter.speed * rng.range(0.55, 1.3)
        };
        P { pos: start, vel, age: -birth, life,
            size: emitter.size * rng.range(0.6, 1.7),
            phase: rng.range(0.0, std::f32::consts::TAU), core: i % 3 == 0 }
    }).collect();

    let dt = 1.0 / 120.0;
    let steps = ((t.max(0.0)) / dt).round() as i32;
    for step in 0..steps {
        let now = step as f32 * dt;
        for p in &mut parts {
            p.age += dt;
            if p.age < 0.0 || p.age > p.life { continue; }
            // Turbulence: deterministic sinusoidal curl-ish field.
            let turb = Vec3::new(
                (now * 3.1 + p.phase).sin(),
                (now * 2.3 + p.phase * 1.7).cos() * 0.6,
                (now * 2.7 + p.phase * 0.6).sin(),
            ) * emitter.turbulence;
            p.vel = p.vel + (Vec3::new(0.0, emitter.gravity, 0.0) + turb) * dt;
            p.vel = p.vel * (1.0 - 0.55 * dt); // drag
            p.pos = p.pos + p.vel * dt;
            // Floor collision: bounce with energy loss.
            if p.pos.y < 0.03 {
                p.pos.y = 0.03;
                if p.vel.y < 0.0 { p.vel.y = -p.vel.y * 0.45; }
                p.vel.x *= 0.82; p.vel.z *= 0.82;
            }
        }
    }
    parts.iter().filter(|p| p.age >= 0.0 && p.age <= p.life).map(|p| {
        let frac = 1.0 - p.age / p.life;
        Particle { pos: p.pos, vel: p.vel,
            size: p.size * (0.35 + 0.65 * frac),
            life: frac,
            color: if p.core { emitter.core_color } else { emitter.color } }
    }).collect()
}

fn glow(color: Color) -> Material {
    let mut m = Material::shiny(color);
    m.emissive = color.scaled(0.95);
    m
}

/// Build a renderable VFX node: particles as emissive billboards
/// (low-poly spheres) + preset signature geometry (rings, beam
/// core, lightning bolts, shield shell rings).
pub fn build_vfx_node(emitter: &Emitter, seed: u64, t: f32, origin: Vec3) -> Node {
    let mut root = Node::new(&format!("VFX_{}", emitter.preset));
    let particles = simulate(emitter, seed, t, origin);
    for (i, p) in particles.iter().enumerate() {
        root.children.push(Node::new(&format!("Particle{i}"))
            .with_mesh(Mesh::sphere(p.size, 10, 7), glow(p.color)).at(p.pos));
    }
    let grown = (t / emitter.lifetime).clamp(0.15, 1.0);
    let paint = |core: bool| glow(if core { emitter.core_color } else { emitter.color });
    for look in &emitter.looks {
        match look {
            Look::Ring { name, radius, grow, tube, segments, sides, core, at, euler, spin, on_ground } => {
                let place = if *on_ground { Vec3::new(origin.x, at.y, origin.z) } else { origin + *at };
                root.children.push(Node::new(name)
                    .with_mesh(Mesh::torus(radius + grown * grow, *tube, *segments, *sides), paint(*core))
                    .at(place).rotated(Quat::from_euler(euler.x, euler.y, euler.z + t * spin)));
            }
            Look::Beam { name, radius, length, core, lift, tilt } => {
                let len = length * grown;
                root.children.push(Node::new(name)
                    .with_mesh(Mesh::cylinder(*radius, len, 18), paint(*core))
                    .at(origin + Vec3::new(len * 0.5, *lift, 0.0))
                    .rotated(Quat::from_euler(0.0, 0.0, -std::f32::consts::FRAC_PI_2 + tilt)));
            }
            Look::Bolt { name, parts, radius, top, drop, sway, depth } => {
                // Jagged bolt: deterministic segments from origin downward.
                let mut rng = Rng(seed ^ 0xABCDEF);
                let mut p = origin + Vec3::new(0.0, *top, 0.0);
                for i in 0..*parts {
                    let next = p + Vec3::new(rng.range(-sway, *sway), -drop, rng.range(-depth, *depth));
                    let mid = (p + next) * 0.5;
                    let len = (next - p).length();
                    let d = (next - p).normalize();
                    root.children.push(Node::new(&format!("{name}{i}"))
                        .with_mesh(Mesh::cylinder(*radius, len, 8), paint(true)).at(mid)
                        .rotated(Quat::from_euler(d.z.atan2(-d.y), 0.0, (-d.x).atan2(-d.y))));
                    p = next;
                }
            }
        }
    }
    root
}
