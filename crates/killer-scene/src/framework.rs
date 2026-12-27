//! Shared character framework (Killer 3.0): the settings of a character and
//! the walk solver. Bodies, faces, crowns, weapons and clips themselves are
//! Killer files (`killer/bodies`, `killer/animations`), built by `killer-vm`.

use crate::animation::{Key, Track};
use crate::rig::ik_pose;
use crate::scene::Color;

#[derive(Clone, Debug)]
pub struct CharacterConfig {
    pub name: String,
    pub body: String,          // "apple" | "dragon" | "cluster" (override)
    pub skin: Color,
    pub skin_dark: Color,
    pub skin_light: Color,
    pub skin_preset: String,
    pub armor: Color,
    pub armor_preset: String,
    pub trim: Color,
    pub cape: Color,
    pub iris: Color,
    pub energy: Color,
    pub energy_core: Color,
    pub crown: String,         // "gold" | "horned" | "none"
    pub weapon: String,        // "solar_blade" | "void_staff" | "none"
    pub scale_color: Color,    // dragon scales / apple leaf
    pub brow_tilt: f32,
    pub body_width: f32,
}

impl Default for CharacterConfig {
    fn default() -> Self {
        Self { name: "Hero".into(), body: "apple".into(),
            skin: Color::rgb(0.92,0.10,0.16), skin_dark: Color::rgb(0.68,0.05,0.12),
            skin_light: Color::rgb(1.0,0.32,0.30), skin_preset: "apple_skin".into(),
            armor: Color::rgb(0.78,0.08,0.14), armor_preset: "metal".into(),
            trim: Color::rgb(1.0,0.72,0.18), cape: Color::rgb(0.72,0.05,0.16),
            iris: Color::rgb(0.95,0.55,0.08), energy: Color::rgb(1.0,0.82,0.25),
            energy_core: Color::rgb(1.0,0.96,0.72), crown: "gold".into(),
            weapon: "solar_blade".into(), scale_color: Color::rgb(0.35,0.85,0.20),
            brow_tilt: 0.34, body_width: 1.04 }
    }
}

impl CharacterConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(0.6..=1.6).contains(&self.body_width) {
            return Err("body_width out of range 0.6..1.6".into());
        }
        Ok(())
    }
}

/// Segments for a round part of this size.
pub fn seg(size: f32) -> u32 {
    if size >= 1.0 { 48 } else if size >= 0.65 { 40 } else if size >= 0.42 { 34 }
    else if size >= 0.28 { 28 } else if size >= 0.18 { 22 } else if size >= 0.10 { 16 } else { 12 }
}
/// Measures of a walk cycle.
#[derive(Clone, Copy, Debug)]
pub struct Gait {
    pub seconds: f32,
    pub travel: f32,
    /// 0: the left foot stands first.
    pub phase: f32,
    /// Height of hip and foot at rest.
    pub hip: f32,
    pub foot: f32,
    pub foot_forward: f32,
    pub thigh: f32,
    pub shin: f32,
    pub lift: f32,
    /// Longest distance from hip to foot.
    pub reach: f32,
    /// Seconds between keys.
    pub step: f32,
}

/// IK foot-plant keys: planted foot stays world-fixed while the
/// pelvis travels at constant speed. Dense keys (every 0.025s) keep
/// interpolation slide near zero. `phase` 0 = left stance first.
pub fn ik_leg_keys(upper: &str, lower: &str, gait: &Gait) -> (Track, Track) {
    let Gait { seconds: duration, travel, phase, hip: hip_y, foot: foot_y, foot_forward, thigh, shin, lift: height, reach: longest, step } = *gait;
    let (mut up, mut low) = (Vec::new(), Vec::new());
    let steps = (duration / step).round() as i32;
    for i in 0..=steps {
        let t = duration * i as f32 / steps as f32;
        let u = (t / duration + phase) % 1.0;      // gait cycle position
        let hip_z = travel * t / duration;
        // Stance u in [0,0.5): plant fixed at cycle start + travel/2.
        // Swing u in [0.5,1): foot arcs to next plant.
        let cycle = (t / duration + phase).floor();
        let plant0 = (cycle - phase) * travel + travel * 0.25;
        let (foot_z, lift) = if u < 0.5 {
            (plant0, 0.0)
        } else {
            let s = (u - 0.5) * 2.0;
            // Smootherstep: zero velocity/acceleration at plant and
            // liftoff; fast-rising lift leaves ground contact quickly.
            let e = s * s * s * (10.0 - 15.0 * s + 6.0 * s * s);
            (plant0 + travel * e,
             (s * std::f32::consts::PI).sin().powf(0.55) * height)
        };
        let dz = foot_z - hip_z;
        let dy = hip_y - (foot_y + lift);
        // Compensate the foot bone's +z offset (rotated by shin):
        // iterate IK twice so the foot bone itself lands on plant.
        let (mut urx, mut lrx) = (0.0f32, 0.0f32);
        for _ in 0..2 {
            let total = urx + lrx;
            let dz2 = dz - foot_forward * total.cos();
            let dy2 = dy - foot_forward * total.sin();
            let reach = (dy2 * dy2 + dz2 * dz2).sqrt().min(longest);
            let dir = dz2.atan2(dy2);
            let pose = ik_pose(thigh, shin, reach, dir);
            urx = pose.0; lrx = pose.1;
        }
        up.push(Key::rot(t, urx, 0.0, 0.0));
        low.push(Key::rot(t, lrx, 0.0, 0.0));
    }
    (Track { node: upper.into(), keys: up }, Track { node: lower.into(), keys: low })
}
