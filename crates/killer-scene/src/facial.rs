//! Facial blendshape engine (Killer 3.0 character engine).
//!
//! Two layers:
//! 1. `MorphMesh` — true per-vertex morph targets with weighted
//!    interpolation (geometry-level blendshapes for sculpted meshes).
//! 2. `FacialController` — named channels (blink/smile/frown/
//!    brow_raise/brow_angry/jaw_open/cheek_raise) + gaze, applied to
//!    a character's facial parts relative to rest pose. Channels
//!    blend linearly, so expressions interpolate smoothly and can be
//!    mixed (e.g. smile 0.6 + brow_raise 0.4) or animated over time.

use std::collections::HashMap;
use crate::math::{Quat, Vec3};
use crate::scene::Node;

pub const CHANNELS: [&str; 7] = [
    "blink", "smile", "frown", "brow_raise", "brow_angry", "jaw_open", "cheek_raise",
];
pub const EXPRESSIONS: [&str; 8] = [
    "happy", "determined", "surprised", "laugh", "sad", "angry", "shocked", "smirk",
];

/// Per-vertex morph targets over a base mesh.
#[derive(Clone, Debug, Default)]
pub struct MorphMesh {
    pub base: Vec<Vec3>,
    pub targets: Vec<(String, Vec<Vec3>)>, // name, per-vertex deltas
}
impl MorphMesh {
    pub fn new(base: Vec<Vec3>) -> Self { Self { base, targets: Vec::new() } }
    pub fn add_target(&mut self, name: &str, deltas: Vec<Vec3>) -> Result<(), String> {
        if deltas.len() != self.base.len() {
            return Err(format!("morph '{name}': {} deltas for {} vertices", deltas.len(), self.base.len()));
        }
        self.targets.push((name.into(), deltas));
        Ok(())
    }
    /// Weighted blend: base + sum(weight_i * delta_i).
    pub fn evaluate(&self, weights: &HashMap<String, f32>) -> Vec<Vec3> {
        let mut out = self.base.clone();
        for (name, deltas) in &self.targets {
            let w = weights.get(name).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
            if w == 0.0 { continue; }
            for (p, d) in out.iter_mut().zip(deltas) { *p = *p + *d * w; }
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FacialController {
    pub weights: HashMap<String, f32>,
    /// Gaze direction, -1..1 each axis (pupils/iris follow).
    pub gaze: (f32, f32),
}
impl FacialController {
    pub fn set(&mut self, channel: &str, weight: f32) -> Result<(), String> {
        if !CHANNELS.contains(&channel) {
            return Err(format!("unknown blendshape channel '{channel}' (have {})", CHANNELS.join(", ")));
        }
        self.weights.insert(channel.into(), weight.clamp(0.0, 1.0));
        Ok(())
    }
    pub fn get(&self, channel: &str) -> f32 { self.weights.get(channel).copied().unwrap_or(0.0) }
    pub fn set_gaze(&mut self, x: f32, y: f32) {
        self.gaze = (x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0));
    }
    /// Look at a world-space point from the head position.
    pub fn look_at(&mut self, head: Vec3, target: Vec3) {
        let d = target - head;
        let len = d.length().max(1e-6);
        self.set_gaze(d.x / len * 1.6, d.y / len * 1.6);
    }
    /// Eight expression presets as channel weights (identity kept:
    /// only facial parts move, body/grapes untouched).
    pub fn set_expression(&mut self, name: &str) -> Result<(), String> {
        let preset: &[(&str, f32)] = match name {
            "happy" => &[("smile", 0.85), ("cheek_raise", 0.6), ("blink", 0.15)],
            "determined" => &[("brow_angry", 0.75), ("frown", 0.25)],
            "surprised" => &[("brow_raise", 0.9), ("jaw_open", 0.55)],
            "laugh" => &[("smile", 1.0), ("jaw_open", 0.7), ("cheek_raise", 0.9), ("blink", 0.55)],
            "sad" => &[("frown", 0.9), ("brow_raise", 0.45), ("blink", 0.25)],
            "angry" => &[("brow_angry", 1.0), ("frown", 0.6), ("jaw_open", 0.2)],
            "shocked" => &[("brow_raise", 1.0), ("jaw_open", 1.0), ("blink", 0.0)],
            "smirk" => &[("smile", 0.45), ("brow_raise", 0.35), ("cheek_raise", 0.3)],
            "battle" => &[("brow_angry", 0.9), ("jaw_open", 0.35)],
            "neutral" => &[],
            other => return Err(format!("unknown expression '{other}'")),
        };
        self.weights.clear();
        for (ch, w) in preset { self.weights.insert(ch.to_string(), *w); }
        Ok(())
    }
    /// Interpolate toward another controller (expression transitions
    /// never pop: weights and gaze lerp).
    pub fn lerp(&self, other: &FacialController, t: f32) -> FacialController {
        let t = t.clamp(0.0, 1.0);
        let mut out = FacialController::default();
        for ch in CHANNELS {
            let w = self.get(ch) + (other.get(ch) - self.get(ch)) * t;
            if w > 0.001 { out.weights.insert(ch.into(), w); }
        }
        out.gaze = (self.gaze.0 + (other.gaze.0 - self.gaze.0) * t,
                    self.gaze.1 + (other.gaze.1 - self.gaze.1) * t);
        out
    }

    /// Apply to facial parts under `root`, from rest transforms.
    /// Missing parts are skipped (works for any fruit character that
    /// names its parts LeftLid/Mouth/... as Grape 2.0 does).
    pub fn apply(&self, root: &mut Node, rest: &[(String, Vec3, Quat, Vec3)]) {
        // (part, offset, scale multiplier, z-rotation) accumulated.
        let mut delta: HashMap<&str, (Vec3, Vec3, f32)> = HashMap::new();
        let mut add = |part: &'static str, off: Vec3, scale: Vec3, rz: f32| {
            let e = delta.entry(part).or_insert((Vec3::ZERO, Vec3::ONE, 0.0));
            e.0 = e.0 + off;
            e.1 = Vec3::new(e.1.x * scale.x, e.1.y * scale.y, e.1.z * scale.z);
            e.2 += rz;
        };
        let (blink, smile, frown) = (self.get("blink"), self.get("smile"), self.get("frown"));
        let (brow_up, brow_angry) = (self.get("brow_raise"), self.get("brow_angry"));
        let (jaw, cheek) = (self.get("jaw_open"), self.get("cheek_raise"));
        for side in ["Left", "Right"] {
            let lid: &'static str = if side == "Left" { "LeftLid" } else { "RightLid" };
            let brow: &'static str = if side == "Left" { "LeftBrow" } else { "RightBrow" };
            let cheek_part: &'static str = if side == "Left" { "LeftCheek" } else { "RightCheek" };
            let sign = if side == "Left" { 1.0 } else { -1.0 };
            // Blink: lid slides down and thickens to cover the eye.
            add(lid, Vec3::new(0.0, -0.20 * blink, 0.0), Vec3::new(1.0, 1.0 + 1.9 * blink, 1.0), 0.0);
            // Brows: raise lifts + tilts out; angry lowers + tilts in.
            add(brow, Vec3::new(0.0, 0.13 * brow_up - 0.07 * brow_angry, 0.0),
                Vec3::ONE, sign * (0.55 * brow_angry - 0.30 * brow_up));
            add(cheek_part, Vec3::new(0.0, 0.09 * cheek, 0.0),
                Vec3::new(1.0 + 0.25 * cheek, 1.0 + 0.25 * cheek, 1.0), 0.0);
            // Gaze: iris/pupil/shine follow, clamped inside the eye.
            let (gx, gy) = (self.gaze.0 * 0.075, self.gaze.1 * 0.09);
            for part in [if side == "Left" { "LeftIris" } else { "RightIris" },
                         if side == "Left" { "LeftPupil" } else { "RightPupil" },
                         if side == "Left" { "LeftEyeShine" } else { "RightEyeShine" }] {
                add(part, Vec3::new(gx, gy, 0.0), Vec3::ONE, 0.0);
            }
        }
        // Mouth: smile widens, frown narrows/drops, jaw opens.
        add("Mouth", Vec3::new(0.0, -0.05 * jaw - 0.04 * frown + 0.02 * smile, 0.0),
            Vec3::new(1.0 + 0.38 * smile - 0.28 * frown - 0.15 * jaw,
                      1.0 + 0.25 * smile - 0.30 * frown + 0.95 * jaw, 1.0), 0.0);
        add("UpperLip", Vec3::new(0.0, 0.05 * smile - 0.03 * frown + 0.04 * jaw, 0.0),
            Vec3::new(1.0 + 0.25 * smile - 0.15 * frown, 1.0, 1.0), 0.0);
        add("Teeth", Vec3::new(0.0, 0.05 * jaw, 0.0), Vec3::ONE, 0.0);
        add("Tongue", Vec3::new(0.0, -0.10 * jaw, 0.0),
            Vec3::new(1.0, 1.0 + 0.4 * jaw, 1.0), 0.0);
        for (part, (off, scale, rz)) in delta {
            if off == Vec3::ZERO && scale == Vec3::ONE && rz == 0.0 { continue; }
            let Some((_, rest_pos, rest_rot, rest_scale)) =
                rest.iter().find(|(n, _, _, _)| n == part) else { continue };
            if let Some(node) = root.find_mut(part) {
                node.transform.position = *rest_pos + off;
                node.transform.rotation = Quat::from_euler(0.0, 0.0, rz) * *rest_rot;
                node.transform.scale = Vec3::new(
                    rest_scale.x * scale.x, rest_scale.y * scale.y, rest_scale.z * scale.z);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::capture_rest;
    use crate::scene::{Color, Material, Mesh};

    fn face() -> Node {
        let mut root = Node::new("Hero");
        for (name, pos) in [("LeftLid", Vec3::new(-0.36, 0.20, 0.58)),
                            ("RightLid", Vec3::new(0.36, 0.20, 0.58)),
                            ("LeftBrow", Vec3::new(-0.36, 0.34, 0.66)),
                            ("RightBrow", Vec3::new(0.36, 0.34, 0.66)),
                            ("LeftPupil", Vec3::new(-0.36, 0.0, 0.90)),
                            ("RightPupil", Vec3::new(0.36, 0.0, 0.90)),
                            ("Mouth", Vec3::new(0.0, -0.72, 0.62)),
                            ("LeftCheek", Vec3::new(-0.63, -0.38, 0.52)),
                            ("RightCheek", Vec3::new(0.63, -0.38, 0.52))] {
            root.children.push(Node::new(name)
                .with_mesh(Mesh::sphere(0.15, 12, 8), Material::matte(Color::rgb(1.0,1.0,1.0)))
                .at(pos));
        }
        root
    }

    #[test]
    fn morph_targets_interpolate() {
        let mut m = MorphMesh::new(vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)]);
        m.add_target("smile", vec![Vec3::new(0.0, 0.5, 0.0), Vec3::ZERO]).unwrap();
        assert!(m.add_target("bad", vec![Vec3::ZERO]).is_err());
        let half = m.evaluate(&HashMap::from([("smile".into(), 0.5)]));
        assert!((half[0].y - 0.25).abs() < 1e-6);
        let full = m.evaluate(&HashMap::from([("smile".into(), 1.0)]));
        assert!((full[0].y - 0.5).abs() < 1e-6);
    }

    #[test]
    fn eight_expressions_and_channels() {
        for name in EXPRESSIONS {
            let mut f = FacialController::default();
            f.set_expression(name).unwrap();
            assert!(!f.weights.is_empty(), "{name}");
        }
        let mut f = FacialController::default();
        assert!(f.set("nope", 1.0).is_err());
        assert!(f.set_expression("nope").is_err());
        // Blink closes lids; smile widens mouth; gaze moves pupils.
        let mut hero = face(); let rest = capture_rest(&hero);
        f.set("blink", 1.0).unwrap(); f.set("smile", 1.0).unwrap(); f.set_gaze(1.0, 0.5);
        f.apply(&mut hero, &rest);
        assert!(hero.find("LeftLid").unwrap().transform.position.y < 0.05);
        assert!(hero.find("LeftLid").unwrap().transform.scale.y > 2.0);
        assert!(hero.find("Mouth").unwrap().transform.scale.x > 1.3);
        assert!(hero.find("LeftPupil").unwrap().transform.position.x > -0.30);
        // Re-applying from rest does not accumulate.
        f.apply(&mut hero, &rest);
        assert!(hero.find("LeftLid").unwrap().transform.position.y > -0.01);
        // Expression lerp is smooth (no pop at midpoint).
        let (mut a, mut b) = (FacialController::default(), FacialController::default());
        a.set_expression("happy").unwrap(); b.set_expression("angry").unwrap();
        let mid = a.lerp(&b, 0.5);
        assert!(mid.get("smile") > 0.3 && mid.get("brow_angry") > 0.3);
    }
}
