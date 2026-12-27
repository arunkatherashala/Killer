//! Camera engine (Killer 3.0): lens presets (24/35/50/85mm),
//! cinematic keyframe paths with smooth interpolation, deterministic
//! handheld/impact shake, and focus tracking for depth of field.
//! Scripted from Killer: studio.lens(50), studio.camera_path(...),
//! studio.shake(...), studio.focus_track(hero).

use crate::math::Vec3;
use crate::scene::Camera;

/// Full-frame vertical FOV for a focal length (24mm sensor height).
pub fn lens_fov_degrees(mm: f32) -> f32 {
    let mm = mm.clamp(8.0, 300.0);
    2.0 * (12.0 / mm).atan().to_degrees()
}

pub const LENS_PRESETS: [f32; 4] = [24.0, 35.0, 50.0, 85.0];

impl Camera {
    pub fn set_lens(&mut self, mm: f32) {
        self.lens_mm = mm.clamp(8.0, 300.0);
        self.fov_degrees = lens_fov_degrees(self.lens_mm);
    }
    /// Focus distance for DOF: distance to the tracked target.
    pub fn focus_distance(&self) -> f32 {
        if self.focus_distance > 0.0 {
            self.focus_distance
        } else {
            (self.target - self.position).length()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraKey {
    pub time: f32,
    pub position: Vec3,
    pub target: Vec3,
    pub lens_mm: f32,
}

/// Cinematic camera path: keyframed position/target/lens with
/// smootherstep easing between keys (no velocity pops at keys).
#[derive(Clone, Debug, Default)]
pub struct CameraPath {
    pub keys: Vec<CameraKey>,
}

fn smootherstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

impl CameraPath {
    pub fn new(mut keys: Vec<CameraKey>) -> CameraPath {
        keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
        CameraPath { keys }
    }
    pub fn duration(&self) -> f32 {
        self.keys.last().map(|k| k.time).unwrap_or(0.0)
    }
    pub fn sample(&self, t: f32) -> Option<Camera> {
        let first = self.keys.first()?;
        let last = self.keys.last()?;
        let to_cam = |k: &CameraKey| {
            let mut cam = Camera { position: k.position, target: k.target,
                                   fov_degrees: 42.0, lens_mm: k.lens_mm,
                                   focus_distance: 0.0, aperture: 0.0 };
            cam.set_lens(k.lens_mm);
            cam
        };
        if t <= first.time { return Some(to_cam(first)); }
        if t >= last.time { return Some(to_cam(last)); }
        for pair in self.keys.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if t >= a.time && t <= b.time {
                let span = (b.time - a.time).max(1e-6);
                let u = smootherstep((t - a.time) / span);
                // Catmull-Rom-ish arc: lift midpoint slightly for
                // crane feel when the move is long.
                let mut pos = a.position.lerp(b.position, u);
                let travel = (b.position - a.position).length();
                if travel > 3.0 {
                    pos.y += (u * std::f32::consts::PI).sin() * travel * 0.045;
                }
                let lens = a.lens_mm + (b.lens_mm - a.lens_mm) * u;
                let mut cam = Camera { position: pos,
                                       target: a.target.lerp(b.target, u),
                                       fov_degrees: 42.0, lens_mm: lens,
                                       focus_distance: 0.0, aperture: 0.0 };
                cam.set_lens(lens);
                return Some(cam);
            }
        }
        Some(to_cam(last))
    }
}

/// Deterministic camera shake: layered sinusoids, amplitude decays
/// after an impact time. Same (t, seed) = same offset (regression
/// safe), unlike random shake.
pub fn shake_offset(t: f32, impact_time: f32, amplitude: f32, seed: u64) -> Vec3 {
    let age = t - impact_time;
    if age < 0.0 || amplitude <= 0.0 { return Vec3::ZERO; }
    let decay = (-age * 3.2).exp();
    let s = seed as f32 * 0.618;
    let a = amplitude * decay;
    Vec3::new(
        a * ((t * 39.0 + s).sin() + 0.6 * (t * 61.0 + s * 2.0).sin()),
        a * ((t * 47.0 + s * 1.3).cos() + 0.6 * (t * 71.0 + s).sin()),
        a * 0.5 * (t * 53.0 + s * 0.7).sin(),
    )
}

/// Handheld drift: gentle low-frequency wander for cinematic shots.
pub fn handheld_offset(t: f32, amplitude: f32, seed: u64) -> Vec3 {
    let s = seed as f32 * 1.618;
    Vec3::new(
        amplitude * (t * 0.9 + s).sin(),
        amplitude * 0.7 * (t * 1.3 + s * 2.0).sin(),
        amplitude * 0.4 * (t * 0.7 + s).cos(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lens_presets_fov() {
        // 24mm wide, 85mm portrait telephoto: monotonic, sane values.
        let fovs: Vec<f32> = LENS_PRESETS.iter().map(|mm| lens_fov_degrees(*mm)).collect();
        assert!(fovs.windows(2).all(|w| w[0] > w[1]), "{fovs:?}");
        assert!((fovs[0] - 53.1).abs() < 1.5, "24mm vertical fov {}", fovs[0]);
        assert!((fovs[3] - 16.1).abs() < 1.5, "85mm vertical fov {}", fovs[3]);
        let mut cam = Camera::default();
        cam.set_lens(50.0);
        assert!((cam.lens_mm - 50.0).abs() < 1e-6);
        assert!((cam.fov_degrees - lens_fov_degrees(50.0)).abs() < 1e-4);
    }

    #[test]
    fn camera_path_smooth_and_clamped() {
        let path = CameraPath::new(vec![
            CameraKey { time: 0.0, position: Vec3::new(0.0, 6.0, 16.0),
                        target: Vec3::new(0.0, 2.0, -4.0), lens_mm: 24.0 },
            CameraKey { time: 2.0, position: Vec3::new(-5.0, 2.2, 8.0),
                        target: Vec3::new(-1.5, 1.9, 0.0), lens_mm: 35.0 },
            CameraKey { time: 4.0, position: Vec3::new(0.0, 1.9, 6.2),
                        target: Vec3::new(0.0, 1.9, 0.0), lens_mm: 85.0 },
        ]);
        assert_eq!(path.duration(), 4.0);
        let start = path.sample(-1.0).unwrap();
        assert_eq!(start.position, Vec3::new(0.0, 6.0, 16.0));
        let end = path.sample(99.0).unwrap();
        assert!((end.lens_mm - 85.0).abs() < 1e-4);
        // Continuity: small time steps move the camera only a little.
        let mut prev = path.sample(0.0).unwrap().position;
        for i in 1..=80 {
            let pos = path.sample(i as f32 * 0.05).unwrap().position;
            assert!((pos - prev).length() < 0.85, "pop at step {i}");
            prev = pos;
        }
        // Mid-move lens interpolates between presets.
        let mid = path.sample(3.0).unwrap();
        assert!(mid.lens_mm > 35.0 && mid.lens_mm < 85.0);
    }

    #[test]
    fn shake_deterministic_and_decays() {
        assert_eq!(shake_offset(1.0, 2.0, 0.2, 7), Vec3::ZERO, "before impact");
        let a = shake_offset(2.05, 2.0, 0.2, 7);
        assert_eq!(a, shake_offset(2.05, 2.0, 0.2, 7), "deterministic");
        assert!(a.length() > 0.02, "impact shake visible: {a:?}");
        let late = shake_offset(4.0, 2.0, 0.2, 7);
        assert!(late.length() < a.length() * 0.1, "decays: {late:?}");
        assert_ne!(handheld_offset(1.0, 0.05, 3), handheld_offset(2.0, 0.05, 3));
        assert_eq!(handheld_offset(1.0, 0.05, 3), handheld_offset(1.0, 0.05, 3));
    }
}
