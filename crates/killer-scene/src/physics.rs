//! Physics engine v1 (Killer 3.0): rigid bodies with sphere /
//! capsule / bounding-box collision, distance + spring constraints,
//! cloth cape simulation (verlet, wind, self-collision approx) and
//! destruction debris. Fixed timestep (1/120 s) + seeded debris so
//! the same inputs always produce the same result — visual
//! regression safe, frame-rate independent. Scripted from Killer:
//! studio.physics(...), hero.cloth(...), studio.debris(...).

use crate::math::{Quat, Vec3};
use crate::scene::{Color, Material, Mesh, Node};

pub const FIXED_DT: f32 = 1.0 / 120.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Sphere { radius: f32 },
    /// Vertical capsule: segment from -half_height..+half_height.
    Capsule { radius: f32, half_height: f32 },
    /// Axis-aligned bounding box, half extents.
    BBox { half: Vec3 },
}

impl Shape {
    pub fn bounding_radius(&self) -> f32 {
        match *self {
            Shape::Sphere { radius } => radius,
            Shape::Capsule { radius, half_height } => radius + half_height,
            Shape::BBox { half } => half.length(),
        }
    }
    /// Lowest point relative to body center (ground contact).
    fn bottom(&self) -> f32 {
        match *self {
            Shape::Sphere { radius } => radius,
            Shape::Capsule { radius, half_height } => radius + half_height,
            Shape::BBox { half } => half.y,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RigidBody {
    pub name: String,
    pub shape: Shape,
    pub position: Vec3,
    pub velocity: Vec3,
    pub angular_velocity: Vec3,
    pub rotation: Quat,
    pub mass: f32,
    pub restitution: f32,
    pub friction: f32,
    pub is_static: bool,
    pub sleeping: bool,
}

impl RigidBody {
    pub fn new(name: &str, shape: Shape, position: Vec3, mass: f32) -> Self {
        Self { name: name.into(), shape, position, velocity: Vec3::ZERO,
               angular_velocity: Vec3::ZERO, rotation: Quat::IDENTITY,
               mass: mass.max(0.01), restitution: 0.45, friction: 0.6,
               is_static: false, sleeping: false }
    }
    pub fn static_body(name: &str, shape: Shape, position: Vec3) -> Self {
        let mut b = Self::new(name, shape, position, 1.0);
        b.is_static = true;
        b
    }
    fn inv_mass(&self) -> f32 { if self.is_static { 0.0 } else { 1.0 / self.mass } }
    pub fn kinetic_energy(&self) -> f32 {
        0.5 * self.mass * self.velocity.dot(self.velocity)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Constraint {
    /// Keep two bodies at a fixed distance (rope / joint).
    Distance { a: usize, b: usize, rest: f32 },
    /// Spring toward rest length with stiffness 0..1 per step.
    Spring { a: usize, b: usize, rest: f32, stiffness: f32 },
    /// Pin a body to a world anchor (hanging / hinge approx).
    Anchor { a: usize, point: Vec3, rest: f32 },
}

#[derive(Clone, Debug)]
pub struct World {
    pub bodies: Vec<RigidBody>,
    pub constraints: Vec<Constraint>,
    pub gravity: Vec3,
    pub ground_y: f32,
    pub time: f32,
    accumulator: f32,
    pub steps_taken: u64,
}

impl Default for World {
    fn default() -> Self {
        Self { bodies: Vec::new(), constraints: Vec::new(),
               gravity: Vec3::new(0.0, -9.8, 0.0), ground_y: 0.0,
               time: 0.0, accumulator: 0.0, steps_taken: 0 }
    }
}

impl World {
    pub fn new() -> Self { Self::default() }
    pub fn add(&mut self, body: RigidBody) -> usize {
        self.bodies.push(body);
        self.bodies.len() - 1
    }

    /// Advance by `dt` seconds of wall time using fixed substeps.
    /// Returns substeps run. Deterministic for a given dt sequence
    /// split into FIXED_DT quanta.
    pub fn advance(&mut self, dt: f32) -> u64 {
        self.accumulator += dt.max(0.0);
        let mut n = 0;
        while self.accumulator >= FIXED_DT {
            self.step(FIXED_DT);
            self.accumulator -= FIXED_DT;
            n += 1;
        }
        n
    }

    pub fn step(&mut self, dt: f32) {
        self.time += dt;
        self.steps_taken += 1;
        for body in &mut self.bodies {
            if body.is_static || body.sleeping { continue; }
            body.velocity = body.velocity + self.gravity * dt;
            body.velocity = body.velocity * (1.0 - 0.08 * dt); // air drag
            body.position = body.position + body.velocity * dt;
            let w = body.angular_velocity;
            if w.length() > 1e-6 {
                let dq = Quat::from_axis_angle(w, w.length() * dt);
                body.rotation = (dq * body.rotation).normalize();
                body.angular_velocity = w * (1.0 - 0.4 * dt);
            }
            // Ground plane collision.
            let floor = self.ground_y + body.shape.bottom();
            if body.position.y < floor {
                body.position.y = floor;
                if body.velocity.y < 0.0 {
                    body.velocity.y = -body.velocity.y * body.restitution;
                    if body.velocity.y.abs() < 0.35 { body.velocity.y = 0.0; }
                }
                let f = (1.0 - body.friction * dt * 6.0).clamp(0.0, 1.0);
                body.velocity.x *= f;
                body.velocity.z *= f;
                // Rolling spin from ground friction.
                body.angular_velocity = Vec3::new(body.velocity.z, 0.0, -body.velocity.x)
                    * (0.6 / body.shape.bounding_radius().max(0.05));
            }
        }
        // Pairwise collision (broad phase: bounding radius).
        let n = self.bodies.len();
        for i in 0..n {
            for j in (i + 1)..n {
                self.collide_pair(i, j);
            }
        }
        // Constraints: a few relaxation iterations (stable joints).
        for _ in 0..4 {
            for c in self.constraints.clone() {
                self.solve_constraint(c);
            }
        }
        // Sleep: nearly-still resting bodies stop jittering.
        for body in &mut self.bodies {
            if !body.is_static
                && body.velocity.length() < 0.05
                && (body.position.y - (self.ground_y + body.shape.bottom())).abs() < 0.02
            {
                body.sleeping = true;
                body.velocity = Vec3::ZERO;
            }
        }
    }

    fn collide_pair(&mut self, i: usize, j: usize) {
        let (a, b) = (&self.bodies[i], &self.bodies[j]);
        let delta = b.position - a.position;
        let dist = delta.length();
        let reach = a.shape.bounding_radius() + b.shape.bounding_radius();
        if dist > reach || dist < 1e-6 { return; }
        // Precise narrow phase per shape pair: penetration + normal.
        let (normal, penetration) = match (a.shape, b.shape) {
            (Shape::Sphere { radius: ra }, Shape::Sphere { radius: rb }) => {
                let pen = ra + rb - dist;
                if pen <= 0.0 { return; }
                (delta * (1.0 / dist), pen)
            }
            (Shape::Capsule { radius: ra, half_height: ha },
             Shape::Capsule { radius: rb, half_height: hb }) => {
                // Closest points between vertical segments.
                let ya = a.position.y.clamp(b.position.y - hb, b.position.y + hb)
                    .clamp(a.position.y - ha, a.position.y + ha);
                let yb = b.position.y.clamp(a.position.y - ha, a.position.y + ha)
                    .clamp(b.position.y - hb, b.position.y + hb);
                let pa = Vec3::new(a.position.x, ya, a.position.z);
                let pb = Vec3::new(b.position.x, yb, b.position.z);
                let d = pb - pa;
                let pen = ra + rb - d.length();
                if pen <= 0.0 { return; }
                (if d.length() > 1e-6 { d.normalize() } else { Vec3::new(1.0, 0.0, 0.0) }, pen)
            }
            (Shape::BBox { half: ha }, Shape::BBox { half: hb }) => {
                let overlap = Vec3::new(
                    ha.x + hb.x - delta.x.abs(),
                    ha.y + hb.y - delta.y.abs(),
                    ha.z + hb.z - delta.z.abs());
                if overlap.x <= 0.0 || overlap.y <= 0.0 || overlap.z <= 0.0 { return; }
                // Push out along the smallest-overlap axis.
                if overlap.x < overlap.y && overlap.x < overlap.z {
                    (Vec3::new(delta.x.signum(), 0.0, 0.0), overlap.x)
                } else if overlap.y < overlap.z {
                    (Vec3::new(0.0, delta.y.signum(), 0.0), overlap.y)
                } else {
                    (Vec3::new(0.0, 0.0, delta.z.signum()), overlap.z)
                }
            }
            (Shape::Sphere { radius }, Shape::BBox { half }) => {
                match sphere_bbox(a.position, radius, b.position, half) {
                    Some((n, pen)) => (n * -1.0, pen), // normal from a toward b
                    None => return,
                }
            }
            (Shape::BBox { half }, Shape::Sphere { radius }) => {
                match sphere_bbox(b.position, radius, a.position, half) {
                    Some((n, pen)) => (n, pen),
                    None => return,
                }
            }
            (Shape::Capsule { radius, half_height }, Shape::Sphere { radius: rs }) => {
                let closest_y = a.position.y.clamp(
                    b.position.y - 0.0, b.position.y).clamp(
                    a.position.y - half_height, a.position.y + half_height);
                let pa = Vec3::new(a.position.x, closest_y, a.position.z);
                let d = b.position - pa;
                let pen = radius + rs - d.length();
                if pen <= 0.0 { return; }
                (d.normalize(), pen)
            }
            (Shape::Sphere { radius: rs }, Shape::Capsule { radius, half_height }) => {
                let closest_y = b.position.y.clamp(
                    a.position.y, a.position.y).clamp(
                    b.position.y - half_height, b.position.y + half_height);
                let pb = Vec3::new(b.position.x, closest_y, b.position.z);
                let d = b.position - a.position;
                let dd = pb - a.position;
                let pen = radius + rs - dd.length();
                if pen <= 0.0 { return; }
                let _ = d;
                (dd.normalize(), pen)
            }
            _ => {
                // Capsule vs bbox: bounding-sphere approximation.
                let pen = reach - dist;
                if pen <= 0.0 { return; }
                (delta * (1.0 / dist), pen * 0.5)
            }
        };
        let (ima, imb) = (self.bodies[i].inv_mass(), self.bodies[j].inv_mass());
        let total = ima + imb;
        if total <= 0.0 { return; }
        // Positional correction split by inverse mass.
        self.bodies[i].position = self.bodies[i].position - normal * (penetration * ima / total);
        self.bodies[j].position = self.bodies[j].position + normal * (penetration * imb / total);
        // Impulse with restitution along the normal.
        let rel = self.bodies[j].velocity - self.bodies[i].velocity;
        let vn = rel.dot(normal);
        if vn < 0.0 {
            let e = (self.bodies[i].restitution + self.bodies[j].restitution) * 0.5;
            let impulse = -(1.0 + e) * vn / total;
            self.bodies[i].velocity = self.bodies[i].velocity - normal * (impulse * ima);
            self.bodies[j].velocity = self.bodies[j].velocity + normal * (impulse * imb);
            self.bodies[i].sleeping = false;
            self.bodies[j].sleeping = false;
        }
    }

    fn solve_constraint(&mut self, c: Constraint) {
        match c {
            Constraint::Distance { a, b, rest } => {
                let delta = self.bodies[b].position - self.bodies[a].position;
                let dist = delta.length().max(1e-6);
                let diff = (dist - rest) / dist;
                let (ima, imb) = (self.bodies[a].inv_mass(), self.bodies[b].inv_mass());
                let total = ima + imb;
                if total <= 0.0 { return; }
                self.bodies[a].position = self.bodies[a].position + delta * (diff * ima / total);
                self.bodies[b].position = self.bodies[b].position - delta * (diff * imb / total);
            }
            Constraint::Spring { a, b, rest, stiffness } => {
                let delta = self.bodies[b].position - self.bodies[a].position;
                let dist = delta.length().max(1e-6);
                let diff = (dist - rest) / dist * stiffness.clamp(0.0, 1.0);
                let (ima, imb) = (self.bodies[a].inv_mass(), self.bodies[b].inv_mass());
                let total = ima + imb;
                if total <= 0.0 { return; }
                self.bodies[a].position = self.bodies[a].position + delta * (diff * ima / total);
                self.bodies[b].position = self.bodies[b].position - delta * (diff * imb / total);
            }
            Constraint::Anchor { a, point, rest } => {
                if self.bodies[a].is_static { return; }
                let delta = self.bodies[a].position - point;
                let dist = delta.length().max(1e-6);
                self.bodies[a].position = point + delta * (rest / dist);
            }
        }
    }

    pub fn total_energy(&self) -> f32 {
        self.bodies.iter().map(|b| {
            b.kinetic_energy() + b.mass * 9.8 * (b.position.y - self.ground_y).max(0.0)
        }).sum()
    }
}

/// Sphere vs AABB: returns (normal from box toward sphere, depth).
fn sphere_bbox(center: Vec3, radius: f32, box_pos: Vec3, half: Vec3) -> Option<(Vec3, f32)> {
    let closest = Vec3::new(
        center.x.clamp(box_pos.x - half.x, box_pos.x + half.x),
        center.y.clamp(box_pos.y - half.y, box_pos.y + half.y),
        center.z.clamp(box_pos.z - half.z, box_pos.z + half.z),
    );
    let d = center - closest;
    let dist = d.length();
    if dist > radius { return None; }
    if dist > 1e-6 {
        Some((d * (1.0 / dist), radius - dist))
    } else {
        // Center inside box: push out the nearest face.
        let rel = center - box_pos;
        let px = half.x - rel.x.abs();
        let py = half.y - rel.y.abs();
        let pz = half.z - rel.z.abs();
        if px < py && px < pz {
            Some((Vec3::new(rel.x.signum(), 0.0, 0.0), px + radius))
        } else if py < pz {
            Some((Vec3::new(0.0, rel.y.signum(), 0.0), py + radius))
        } else {
            Some((Vec3::new(0.0, 0.0, rel.z.signum()), pz + radius))
        }
    }
}

// ---------------------------------------------------------------- cloth

/// Cloth cape: verlet particle grid, structural + shear constraints,
/// wind force, ground collision, self-collision approximation
/// (minimum-distance relaxation between non-neighbor particles).
/// Top row pinned to the hero's shoulders; anchor follows the hero.
#[derive(Clone, Debug)]
pub struct Cloth {
    pub cols: usize,
    pub rows: usize,
    pub positions: Vec<Vec3>,
    prev: Vec<Vec3>,
    pub wind: Vec3,
    pub stiffness: f32,
    pub damping: f32,
    rest_x: f32,
    rest_y: f32,
    time: f32,
}

impl Cloth {
    /// Cape hanging from `anchor` (shoulder line center), width x
    /// height in world units, hanging toward -z (behind hero).
    pub fn cape(anchor: Vec3, width: f32, height: f32, cols: usize, rows: usize) -> Cloth {
        let (cols, rows) = (cols.max(2), rows.max(2));
        let rest_x = width / (cols - 1) as f32;
        let rest_y = height / (rows - 1) as f32;
        let mut positions = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let x = anchor.x + (c as f32 / (cols - 1) as f32 - 0.5) * width;
                let y = anchor.y - r as f32 * rest_y;
                // Slight backward bow so the cape reads in 3D at rest.
                let z = anchor.z - 0.12 - (r as f32 / (rows - 1) as f32).powi(2) * 0.35;
                positions.push(Vec3::new(x, y, z));
            }
        }
        Cloth { cols, rows, prev: positions.clone(), positions,
                wind: Vec3::new(0.6, 0.0, -2.2), stiffness: 0.92,
                damping: 0.985, rest_x, rest_y, time: 0.0 }
    }

    fn idx(&self, c: usize, r: usize) -> usize { r * self.cols + c }

    /// Simulate to absolute time `t` from rest, anchor moving with
    /// `anchor_at(time)`. Deterministic: fixed steps from t=0.
    pub fn simulate_to(&mut self, t: f32, anchor_at: impl Fn(f32) -> Vec3) {
        let steps = (t.max(0.0) / FIXED_DT).round() as u64;
        let start = (self.time / FIXED_DT).round() as u64;
        for s in start..steps {
            let now = s as f32 * FIXED_DT;
            self.step(FIXED_DT, anchor_at(now), now);
            self.time = now + FIXED_DT;
        }
    }

    pub fn step(&mut self, dt: f32, anchor: Vec3, now: f32) {
        // Pin top row to the shoulder line.
        let width = self.rest_x * (self.cols - 1) as f32;
        for c in 0..self.cols {
            let i = self.idx(c, 0);
            let x = anchor.x + (c as f32 / (self.cols - 1) as f32 - 0.5) * width;
            self.positions[i] = Vec3::new(x, anchor.y, anchor.z - 0.12);
            self.prev[i] = self.positions[i];
        }
        // Gusting wind (deterministic).
        let gust = 1.0 + 0.45 * (now * 2.1).sin() + 0.25 * (now * 5.3).sin();
        let wind = self.wind * gust;
        for r in 1..self.rows {
            for c in 0..self.cols {
                let i = self.idx(c, r);
                let p = self.positions[i];
                let vel = (p - self.prev[i]) * self.damping;
                self.prev[i] = p;
                let accel = Vec3::new(wind.x, -9.8 + wind.y, wind.z);
                self.positions[i] = p + vel + accel * (dt * dt);
            }
        }
        // Constraint relaxation: structural + shear.
        for _ in 0..5 {
            for r in 0..self.rows {
                for c in 0..self.cols {
                    if c + 1 < self.cols {
                        self.constrain(self.idx(c, r), self.idx(c + 1, r), self.rest_x);
                    }
                    if r + 1 < self.rows {
                        self.constrain(self.idx(c, r), self.idx(c, r + 1), self.rest_y);
                    }
                    if c + 1 < self.cols && r + 1 < self.rows {
                        let diag = (self.rest_x * self.rest_x + self.rest_y * self.rest_y).sqrt();
                        self.constrain(self.idx(c, r), self.idx(c + 1, r + 1), diag);
                        self.constrain(self.idx(c + 1, r), self.idx(c, r + 1), diag);
                    }
                }
            }
            // Re-pin top row after relaxation.
            for c in 0..self.cols {
                let i = self.idx(c, 0);
                let x = anchor.x + (c as f32 / (self.cols - 1) as f32 - 0.5) * width;
                self.positions[i] = Vec3::new(x, anchor.y, anchor.z - 0.12);
            }
        }
        // Self-collision approx + ground.
        let min_d = self.rest_x.min(self.rest_y) * 0.55;
        for i in 0..self.positions.len() {
            for j in (i + 1)..self.positions.len() {
                let (ci, ri) = (i % self.cols, i / self.cols);
                let (cj, rj) = (j % self.cols, j / self.cols);
                if ci.abs_diff(cj) <= 1 && ri.abs_diff(rj) <= 1 { continue; }
                let delta = self.positions[j] - self.positions[i];
                let d = delta.length();
                if d > 1e-6 && d < min_d {
                    let push = delta * ((min_d - d) / d * 0.5);
                    if ri > 0 { self.positions[i] = self.positions[i] - push; }
                    if rj > 0 { self.positions[j] = self.positions[j] + push; }
                }
            }
            if self.positions[i].y < 0.04 { self.positions[i].y = 0.04; }
        }
    }

    fn constrain(&mut self, a: usize, b: usize, rest: f32) {
        let delta = self.positions[b] - self.positions[a];
        let dist = delta.length().max(1e-6);
        let diff = (dist - rest) / dist * self.stiffness;
        let a_pinned = a < self.cols;
        let b_pinned = b < self.cols;
        match (a_pinned, b_pinned) {
            (true, true) => {}
            (true, false) => { self.positions[b] = self.positions[b] - delta * diff; }
            (false, true) => { self.positions[a] = self.positions[a] + delta * diff; }
            (false, false) => {
                self.positions[a] = self.positions[a] + delta * (diff * 0.5);
                self.positions[b] = self.positions[b] - delta * (diff * 0.5);
            }
        }
    }

    /// Max structural edge stretch ratio (1.0 = rest). Quality metric.
    pub fn max_stretch(&self) -> f32 {
        let mut worst = 0.0f32;
        for r in 0..self.rows {
            for c in 0..self.cols {
                if c + 1 < self.cols {
                    let d = (self.positions[self.idx(c + 1, r)] - self.positions[self.idx(c, r)]).length();
                    worst = worst.max(d / self.rest_x);
                }
                if r + 1 < self.rows {
                    let d = (self.positions[self.idx(c, r + 1)] - self.positions[self.idx(c, r)]).length();
                    worst = worst.max(d / self.rest_y);
                }
            }
        }
        worst
    }

    /// Renderable cape mesh (double-sided via two windings).
    pub fn to_node(&self, name: &str, surface: Material) -> Node {
        let mut mesh = Mesh::default();
        for r in 0..self.rows {
            for c in 0..self.cols {
                mesh.positions.push(self.positions[self.idx(c, r)]);
                mesh.normals.push(Vec3::new(0.0, 0.0, 1.0));
                mesh.uvs.push([c as f32 / (self.cols - 1) as f32,
                               r as f32 / (self.rows - 1) as f32]);
            }
        }
        for r in 0..self.rows - 1 {
            for c in 0..self.cols - 1 {
                let a = self.idx(c, r) as u32;
                let b = self.idx(c + 1, r) as u32;
                let d = self.idx(c, r + 1) as u32;
                let e = self.idx(c + 1, r + 1) as u32;
                mesh.indices.push([a, d, b]);
                mesh.indices.push([b, d, e]);
                // Back face (cape visible from behind too).
                mesh.indices.push([a, b, d]);
                mesh.indices.push([b, e, d]);
            }
        }
        mesh.recompute_smooth_normals();
        Node::new(name).with_mesh(mesh, surface)
    }
}

// ------------------------------------------------------------- debris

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

/// Destruction debris: seeded rigid-body chunks blasted from an
/// origin (shockwave / impact). Simulate with World; render with
/// debris_node. Same seed = same explosion (regression safe).
pub fn spawn_debris(origin: Vec3, count: usize, seed: u64, power: f32) -> Vec<RigidBody> {
    let mut rng = Rng(seed ^ 0xD1B54A32D192ED03);
    (0..count).map(|i| {
        let angle = rng.range(0.0, std::f32::consts::TAU);
        let radius = rng.range(0.05, 0.16);
        let mut body = RigidBody::new(
            &format!("Debris{i}"),
            Shape::BBox { half: Vec3::new(radius, radius * rng.range(0.5, 1.0), radius) },
            origin + Vec3::new(angle.cos() * rng.range(0.0, 0.5),
                               rng.range(0.0, 0.4),
                               angle.sin() * rng.range(0.0, 0.5)),
            radius * 8.0,
        );
        body.velocity = Vec3::new(
            angle.cos() * power * rng.range(0.5, 1.4),
            power * rng.range(0.8, 1.9),
            angle.sin() * power * rng.range(0.5, 1.4));
        body.angular_velocity = Vec3::new(
            rng.range(-6.0, 6.0), rng.range(-6.0, 6.0), rng.range(-6.0, 6.0));
        body.restitution = 0.38;
        body
    }).collect()
}

pub fn debris_node(bodies: &[RigidBody], color: Color) -> Node {
    let mut root = Node::new("PhysicsDebris");
    for body in bodies {
        let size = match body.shape {
            Shape::BBox { half } => half * 2.0,
            Shape::Sphere { radius } => Vec3::new(radius, radius, radius) * 2.0,
            Shape::Capsule { radius, half_height } =>
                Vec3::new(radius * 2.0, (radius + half_height) * 2.0, radius * 2.0),
        };
        let mut node = Node::new(&body.name)
            .with_mesh(Mesh::box_mesh(size), Material::matte(color))
            .at(body.position);
        node.transform.rotation = body.rotation;
        root.children.push(node);
    }
    root
}

/// Convenience: debris world simulated to time `t` (deterministic).
pub fn debris_at(origin: Vec3, count: usize, seed: u64, power: f32, t: f32) -> Vec<RigidBody> {
    let mut world = World::new();
    for body in spawn_debris(origin, count, seed, power) { world.add(body); }
    world.advance(t);
    world.bodies
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gravity_bounce_and_sleep() {
        let mut world = World::new();
        let i = world.add(RigidBody::new("Ball", Shape::Sphere { radius: 0.5 },
                                         Vec3::new(0.0, 3.0, 0.0), 1.0));
        world.advance(0.5);
        assert!(world.bodies[i].position.y < 3.0, "falls under gravity");
        world.advance(6.0);
        let b = &world.bodies[i];
        assert!((b.position.y - 0.5).abs() < 0.02, "rests on ground: {}", b.position.y);
        assert!(b.sleeping, "sleeps when settled");
    }

    #[test]
    fn deterministic_fixed_timestep() {
        let run = || {
            let mut world = World::new();
            for body in spawn_debris(Vec3::new(0.0, 0.5, 0.0), 24, 7, 3.0) { world.add(body); }
            world.advance(1.7);
            world.bodies.iter().map(|b| b.position).collect::<Vec<_>>()
        };
        assert_eq!(run(), run(), "same seed/inputs = same result");
        // Split advances in FIXED_DT quanta agree with one advance.
        let mut a = World::new();
        let mut b = World::new();
        for w in [&mut a, &mut b] {
            w.add(RigidBody::new("Ball", Shape::Sphere { radius: 0.4 },
                                 Vec3::new(0.0, 2.0, 0.0), 1.0));
        }
        a.advance(1.0);
        for _ in 0..120 { b.advance(FIXED_DT); }
        assert_eq!(a.bodies[0].position, b.bodies[0].position);
        assert_eq!(a.steps_taken, 120);
    }

    #[test]
    fn sphere_sphere_and_bbox_collision() {
        let mut world = World::new();
        world.gravity = Vec3::ZERO;
        let a = world.add(RigidBody::new("A", Shape::Sphere { radius: 0.5 },
                                         Vec3::new(-1.0, 1.0, 0.0), 1.0));
        let b = world.add(RigidBody::new("B", Shape::Sphere { radius: 0.5 },
                                         Vec3::new(1.0, 1.0, 0.0), 1.0));
        world.bodies[a].velocity = Vec3::new(2.0, 0.0, 0.0);
        world.advance(1.0);
        assert!(world.bodies[b].velocity.x > 0.5, "momentum transfer: {:?}",
                world.bodies[b].velocity);
        let d = (world.bodies[b].position - world.bodies[a].position).length();
        assert!(d >= 0.95, "no interpenetration: {d}");
        // Sphere lands on a static bbox platform.
        let mut world = World::new();
        world.add(RigidBody::static_body("Platform",
            Shape::BBox { half: Vec3::new(2.0, 0.25, 2.0) }, Vec3::new(0.0, 0.25, 0.0)));
        let s = world.add(RigidBody::new("Ball", Shape::Sphere { radius: 0.4 },
                                         Vec3::new(0.0, 2.5, 0.0), 1.0));
        world.advance(4.0);
        assert!((world.bodies[s].position.y - 0.9).abs() < 0.05,
                "rests on platform top: {}", world.bodies[s].position.y);
        // Capsule character vs sphere: pushed apart, no overlap.
        let mut world = World::new();
        world.gravity = Vec3::ZERO;
        let cap = world.add(RigidBody::new("Hero",
            Shape::Capsule { radius: 0.45, half_height: 0.7 },
            Vec3::new(0.0, 1.15, 0.0), 3.0));
        let ball = world.add(RigidBody::new("Ball", Shape::Sphere { radius: 0.4 },
                                            Vec3::new(0.7, 1.2, 0.0), 1.0));
        world.advance(0.5);
        let d = (world.bodies[ball].position - world.bodies[cap].position).length();
        assert!(d > 0.8, "capsule pushes sphere out: {d}");
    }

    #[test]
    fn constraints_hold() {
        // Distance constraint: pendulum keeps its length.
        let mut world = World::new();
        let anchor = world.add(RigidBody::static_body("Anchor",
            Shape::Sphere { radius: 0.1 }, Vec3::new(0.0, 4.0, 0.0)));
        let bob = world.add(RigidBody::new("Bob", Shape::Sphere { radius: 0.3 },
                                           Vec3::new(1.8, 4.0, 0.0), 1.0));
        world.constraints.push(Constraint::Distance { a: anchor, b: bob, rest: 1.8 });
        world.advance(2.0);
        let d = (world.bodies[bob].position - world.bodies[anchor].position).length();
        assert!((d - 1.8).abs() < 0.08, "pendulum length held: {d}");
        assert!(world.bodies[bob].position.y < 3.6, "bob swung down");
        // Spring settles near rest length under gravity.
        let mut world = World::new();
        let top = world.add(RigidBody::static_body("Top",
            Shape::Sphere { radius: 0.1 }, Vec3::new(0.0, 5.0, 0.0)));
        let mass = world.add(RigidBody::new("Mass", Shape::Sphere { radius: 0.3 },
                                            Vec3::new(0.0, 3.0, 0.0), 0.5));
        world.constraints.push(Constraint::Spring { a: top, b: mass, rest: 1.5, stiffness: 0.25 });
        world.advance(3.0);
        let d = (world.bodies[mass].position - world.bodies[top].position).length();
        assert!(d > 1.4 && d < 2.3, "spring stretched but bounded: {d}");
    }

    #[test]
    fn cloth_cape_wind_and_stretch() {
        let anchor = Vec3::new(0.0, 2.6, 0.0);
        let mut cloth = Cloth::cape(anchor, 1.7, 2.3, 9, 11);
        cloth.simulate_to(2.0, |_| anchor);
        // Top row pinned, hem blown backward by wind, cloth intact.
        assert!((cloth.positions[4].y - 2.6).abs() < 1e-4);
        let hem = cloth.positions[cloth.positions.len() - 5];
        assert!(hem.z < -0.7, "wind blows cape back: z={}", hem.z);
        assert!(cloth.max_stretch() < 1.25, "stretch bounded: {}", cloth.max_stretch());
        assert!(cloth.positions.iter().all(|p| p.y >= 0.03), "above ground");
        // Deterministic.
        let mut again = Cloth::cape(anchor, 1.7, 2.3, 9, 11);
        again.simulate_to(2.0, |_| anchor);
        assert_eq!(cloth.positions, again.positions);
        // Moving anchor (hero lunges): cape follows, still intact.
        let mut moving = Cloth::cape(anchor, 1.7, 2.3, 9, 11);
        moving.simulate_to(1.5, |t| anchor + Vec3::new(t * 1.2, (t * 3.0).sin() * 0.2, 0.0));
        assert!(moving.max_stretch() < 1.35, "moving stretch: {}", moving.max_stretch());
        let node = cloth.to_node("CapeCloth", Material::matte(Color::rgb(0.72, 0.05, 0.16)));
        assert!(node.mesh.as_ref().unwrap().indices.len() > 200);
    }


    #[test]
    fn debris_blast_and_settle() {
        let early = debris_at(Vec3::new(0.0, 0.3, 0.0), 30, 11, 3.2, 0.4);
        let late = debris_at(Vec3::new(0.0, 0.3, 0.0), 30, 11, 3.2, 3.5);
        let spread = |bs: &[RigidBody]| bs.iter()
            .map(|b| (b.position.x * b.position.x + b.position.z * b.position.z).sqrt())
            .fold(0.0f32, f32::max);
        assert!(spread(&late) > spread(&early), "debris spreads");
        assert!(late.iter().all(|b| b.position.y >= 0.02), "debris above ground");
        assert_eq!(debris_at(Vec3::ZERO, 10, 5, 2.0, 1.0)[3].position,
                   debris_at(Vec3::ZERO, 10, 5, 2.0, 1.0)[3].position,
                   "seeded debris deterministic");
        let node = debris_node(&late, Color::rgb(0.36, 0.36, 0.46));
        assert_eq!(node.children.len(), 30);
    }
}
