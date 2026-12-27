//! Killer 2.0 skeletal rig foundation.
//!
//! Bone hierarchy (root/pelvis/spine/chest/neck/head, arms, legs),
//! FK posing through the scene-graph node hierarchy (bones are nodes,
//! parts parented to bones follow them — weapons stay in hands), and
//! skinning-weight records (part -> bone, weight) as the foundation
//! for smooth skinning in the GPU renderer. IK is the next step.

use crate::math::Vec3;

#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    pub parent: Option<String>,
    pub offset: Vec3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SkinBinding {
    pub part: String,
    pub bone: String,
    pub weight: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rig {
    pub bones: Vec<Bone>,
    pub bindings: Vec<SkinBinding>,
}

impl Rig {
    pub fn add_bone(&mut self, name: &str, parent: Option<&str>, offset: Vec3) -> Result<(), String> {
        if self.bones.iter().any(|b| b.name == name) {
            return Err(format!("duplicate bone '{name}'"));
        }
        if let Some(p) = parent {
            if !self.bones.iter().any(|b| b.name == p) {
                return Err(format!("bone '{name}' parent '{p}' must be declared first"));
            }
        }
        self.bones.push(Bone { name: name.into(), parent: parent.map(|p| p.into()), offset });
        Ok(())
    }
    pub fn bind(&mut self, part: &str, bone: &str, weight: f32) -> Result<(), String> {
        if !self.bones.iter().any(|b| b.name == bone) {
            return Err(format!("bind to unknown bone '{bone}'"));
        }
        self.bindings.push(SkinBinding { part: part.into(), bone: bone.into(), weight: weight.clamp(0.0, 1.0) });
        Ok(())
    }
    pub fn has(&self, name: &str) -> bool { self.bones.iter().any(|b| b.name == name) }
    /// Standard humanoid hierarchy the owner specified.
    pub fn is_humanoid(&self) -> bool {
        ["Root","Pelvis","Spine","Chest","Neck","Head",
         "LeftUpperArm","LeftForearm","LeftHand","RightUpperArm","RightForearm","RightHand",
         "LeftThigh","LeftShin","LeftFoot","RightThigh","RightShin","RightFoot"]
            .iter().all(|n| self.has(n))
    }
    /// Total skin weight per part (should be ~1.0 for smooth skinning).
    pub fn weight_of(&self, part: &str) -> f32 {
        self.bindings.iter().filter(|b| b.part == part).map(|b| b.weight).sum()
    }
}

/// Two-bone IK (law of cosines): returns (shoulder_angle, elbow_angle)
/// in radians for limb lengths l1/l2 reaching `distance` (clamped to
/// reachable range — stable, no NaN at full extension).
pub fn two_bone_ik(l1: f32, l2: f32, distance: f32) -> (f32, f32) {
    let d = distance.clamp((l1 - l2).abs() + 1e-4, l1 + l2 - 1e-4);
    let cos_elbow = ((l1*l1 + l2*l2 - d*d) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
    let elbow = std::f32::consts::PI - cos_elbow.acos();
    let cos_shoulder = ((l1*l1 + d*d - l2*l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
    (cos_shoulder.acos(), elbow)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rig_hierarchy_and_bindings() {
        let mut rig = Rig::default();
        rig.add_bone("Root", None, Vec3::ZERO).unwrap();
        rig.add_bone("Pelvis", Some("Root"), Vec3::new(0.0, 0.9, 0.0)).unwrap();
        assert!(rig.add_bone("Head", Some("Neck"), Vec3::ZERO).is_err());
        rig.bind("Body", "Pelvis", 0.7).unwrap();
        rig.bind("Body", "Root", 0.3).unwrap();
        assert!((rig.weight_of("Body") - 1.0).abs() < 1e-4);
        assert!(rig.bind("X", "Nope", 1.0).is_err());
    }
    #[test]
    fn ik_pose_reaches_target() {
        for (reach, dir) in [(1.2, 0.0), (1.4, 0.35), (0.9, -0.2), (1.79, 0.1)] {
            let (u, l) = ik_pose(1.0, 0.85, reach, dir);
            let end = limb_fk(1.0, 0.85, u, l);
            let target = Vec3::new(0.0, -reach * dir.cos(), reach * dir.sin());
            assert!((end - target).length() < 0.02, "reach {reach} dir {dir}: {end:?} vs {target:?}");
        }
    }
    #[test]
    fn two_bone_ik_stable() {
        let (s, e) = two_bone_ik(1.0, 1.0, 1.414);
        assert!((e - std::f32::consts::FRAC_PI_2).abs() < 0.01, "{s} {e}");
        for d in [0.0, 0.5, 2.0, 10.0] {
            let (s, e) = two_bone_ik(1.0, 0.8, d);
            assert!(s.is_finite() && e.is_finite());
        }
    }
}

/// Forward kinematics for a two-bone limb in the sagittal plane.
/// Rotation-x convention matches scene nodes: positive rot.x swings
/// the limb backward (-z), negative forward (+z); limb points -y at rest.
pub fn limb_fk(l1: f32, l2: f32, upper_rx: f32, lower_rx: f32) -> Vec3 {
    let seg = |len: f32, rx: f32| Vec3::new(0.0, -len * rx.cos(), -len * rx.sin());
    seg(l1, upper_rx) + seg(l2, upper_rx + lower_rx)
}

/// IK pose (upper_rx, lower_rx) reaching `reach` at `direction`
/// radians from straight-down toward forward (+z), knee/elbow
/// bending backward. End effector lands on the target (see tests).
pub fn ik_pose(l1: f32, l2: f32, reach: f32, direction: f32) -> (f32, f32) {
    let (shoulder, elbow) = two_bone_ik(l1, l2, reach);
    (-(direction + shoulder), elbow)
}
