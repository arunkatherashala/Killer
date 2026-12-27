//! Rig model: bones, limits, IK chains, skins and poses. Plain data; `killer-vm`
//! reads and writes it as Killer text, `studio-rig` does the maths.
//!
//! A bone is a node of the scene. The rig keeps what the node does not have:
//! the rest pose, the length, the limits and what hangs on the bone.

use crate::math::{Quat, Vec3};
use std::collections::BTreeMap;

/// Place, turn (quaternion x, y, z, w) and size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: [f32; 3],
    pub turn: [f32; 4],
    pub scale: [f32; 3],
}

pub const NO_TURN: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

impl Default for Place {
    fn default() -> Self {
        Place { at: [0.0; 3], turn: NO_TURN, scale: [1.0; 3] }
    }
}

impl Place {
    /// `child` seen from where this place is seen from.
    pub fn then(&self, child: &Place) -> Place {
        let q = |t: [f32; 4]| Quat { x: t[0], y: t[1], z: t[2], w: t[3] };
        let at: [f32; 3] = std::array::from_fn(|i| child.at[i] * self.scale[i]);
        let at = q(self.turn).rotate(Vec3::new(at[0], at[1], at[2]));
        let turn = (q(self.turn) * q(child.turn)).normalize();
        Place {
            at: [self.at[0] + at.x, self.at[1] + at.y, self.at[2] + at.z],
            turn: [turn.x, turn.y, turn.z, turn.w],
            scale: std::array::from_fn(|i| self.scale[i] * child.scale[i]),
        }
    }

    fn is_usable(&self) -> bool {
        self.at.iter().chain(&self.scale).all(|v| v.is_finite()) && is_turn(&self.turn)
    }
}

fn is_turn(q: &[f32; 4]) -> bool {
    let l: f32 = q.iter().map(|v| v * v).sum();
    l.is_finite() && (l - 1.0).abs() < 1e-3
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    pub node: u64,
    /// Index of the bone above; it comes earlier in the list.
    pub parent: Option<usize>,
    /// Rest place, relative to the bone above or to the root of the rig.
    pub rest: Place,
    /// Other end of the bone, in its own space.
    pub tail: [f32; 3],
    /// Thickness at both ends; for generated bodies and automatic weights.
    pub radius: [f32; 2],
    /// Smallest and largest turn away from rest, in degrees around X, Y and Z.
    pub limit: Option<[[f32; 3]; 2]>,
}

impl Bone {
    /// The place of the node when the bone is bent from rest.
    pub fn bent(&self, b: &Bend) -> Place {
        let at = std::array::from_fn(|i| self.rest.at[i] + b.shift[i]);
        let turn = if b.turn == NO_TURN { self.rest.turn } else { times(self.rest.turn, b.turn) };
        Place { at, turn, scale: self.rest.scale }
    }

    /// How far a place of the node is away from rest.
    pub fn bend_of(&self, at: [f32; 3], turn: [f32; 4]) -> Bend {
        let [x, y, z, w] = self.rest.turn;
        let shift = std::array::from_fn(|i| at[i] - self.rest.at[i]);
        Bend { turn: if turn == self.rest.turn { NO_TURN } else { times([-x, -y, -z, w], turn) }, shift }
    }
}

fn times(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let q = |t: [f32; 4]| Quat { x: t[0], y: t[1], z: t[2], w: t[3] };
    let r = (q(a) * q(b)).normalize();
    [r.x, r.y, r.z, r.w]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Solver {
    /// Exact; for arms and legs.
    TwoBone,
    Fabrik,
    Ccd,
    /// Turns one bone towards the target.
    LookAt,
}

pub const SOLVERS: [(&str, Solver); 4] =
    [("two_bone", Solver::TwoBone), ("fabrik", Solver::Fabrik), ("ccd", Solver::Ccd), ("look_at", Solver::LookAt)];

impl Solver {
    pub fn name(self) -> &'static str {
        SOLVERS.iter().find(|(_, s)| *s == self).map_or("?", |(n, _)| n)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ik {
    pub name: String,
    pub solver: Solver,
    /// Index of the bone whose start is brought to the target (`LookAt`: that turns).
    pub bone: usize,
    /// How many bones above it move.
    pub chain: usize,
    pub target: u64,
    /// The chain bends towards this node.
    pub pole: Option<u64>,
    /// 0: the pose as keyed, 1: the target is met.
    pub blend: f32,
    /// The end bone also takes the turn of the target.
    pub turn: bool,
    /// `LookAt`: the axis of the bone that points at the target.
    pub aim: [f32; 3],
}

/// Most influences on one vertex.
pub const INFLUENCES: usize = 4;

/// Bones and weights of one vertex; unused places have weight 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Influence {
    pub bones: [u16; INFLUENCES],
    pub weights: [f32; INFLUENCES],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Weights {
    /// Worked out from the distance to the bones. Higher falloff: sharper joints.
    Auto { falloff: f32 },
    /// One entry per vertex.
    Stored(Vec<Influence>),
}

pub const FALLOFF: f32 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Skin {
    pub weights: Weights,
    /// Dual quaternions keep the thickness of twisted and bent joints.
    pub dual: bool,
    /// The mesh in the space of the rig's root when the rig is at rest.
    pub bind: Place,
}

impl Default for Skin {
    fn default() -> Self {
        Skin { weights: Weights::Auto { falloff: FALLOFF }, dual: false, bind: Place::default() }
    }
}

/// How far a bone is away from its rest place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bend {
    pub turn: [f32; 4],
    pub shift: [f32; 3],
}

impl Default for Bend {
    fn default() -> Self {
        Bend { turn: NO_TURN, shift: [0.0; 3] }
    }
}

/// Bones that are not named stay at rest.
pub type Pose = BTreeMap<String, Bend>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rig {
    /// Node of the character; bones, targets and poses are relative to it.
    pub root: u64,
    pub bones: Vec<Bone>,
    pub iks: Vec<Ik>,
    /// By object node.
    pub skins: BTreeMap<u64, Skin>,
    pub poses: BTreeMap<String, Pose>,
}

/// A thick line; bodies are generated from them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Capsule {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub radius: [f32; 2],
}

/// A generated body: one closed shape per capsule.
#[derive(Clone, Debug, PartialEq)]
pub struct Capsules {
    /// Corners around each capsule.
    pub segments: u32,
    pub parts: Vec<Capsule>,
}

impl Capsules {
    pub fn check(&self) -> Result<(), String> {
        let good = |c: &Capsule| {
            c.from.iter().chain(&c.to).all(|v| v.is_finite()) && c.radius.iter().all(|r| r.is_finite() && *r > 0.0)
        };
        if !(3..=512).contains(&self.segments) {
            return Err(format!("segments must be within 3 and 512, not {}", self.segments));
        }
        if self.parts.is_empty() || self.parts.len() > MAX_BONES || !self.parts.iter().all(good) {
            return Err(format!("parts needs 1 to {MAX_BONES} capsules with a thickness of more than 0"));
        }
        Ok(())
    }
}

/// Most bones in a rig.
pub const MAX_BONES: usize = 1024;

impl Rig {
    pub fn bone(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    pub fn ik(&self, name: &str) -> Option<&Ik> {
        self.iks.iter().find(|k| k.name == name)
    }

    /// Rest places of all bones, relative to the root.
    pub fn rest_places(&self) -> Vec<Place> {
        let mut out: Vec<Place> = Vec::with_capacity(self.bones.len());
        for b in &self.bones {
            out.push(b.parent.and_then(|p| out.get(p)).map_or(b.rest, |p| p.then(&b.rest)));
        }
        out
    }

    /// The bones with a thickness as capsules, at rest.
    pub fn capsules(&self) -> Vec<Capsule> {
        let places = self.rest_places();
        let thick = self.bones.iter().zip(places).filter(|(b, _)| b.radius.iter().all(|r| *r > 0.0));
        thick
            .map(|(b, p)| {
                let to = p.then(&Place { at: b.tail, ..Place::default() }).at;
                Capsule { from: p.at, to, radius: b.radius }
            })
            .collect()
    }

    /// The bones a chain moves, from the top down.
    pub fn chain(&self, k: &Ik) -> Vec<usize> {
        if k.solver == Solver::LookAt {
            return vec![k.bone];
        }
        let mut out = Vec::new();
        let mut at = self.bones.get(k.bone).and_then(|b| b.parent);
        while let Some(i) = at.filter(|_| out.len() < k.chain) {
            out.push(i);
            at = self.bones[i].parent;
        }
        out.reverse();
        out
    }

    /// Every node the rig refers to.
    pub fn nodes(&self) -> impl Iterator<Item = u64> + '_ {
        let ik = self.iks.iter().flat_map(|k| [Some(k.target), k.pole]).flatten();
        [self.root].into_iter().chain(self.bones.iter().map(|b| b.node)).chain(ik).chain(self.skins.keys().copied())
    }

    /// Everything that can be checked without the scene.
    pub fn check(&self) -> Result<(), String> {
        if self.bones.is_empty() {
            return Err("a rig needs a bone".into());
        }
        if self.bones.len() > MAX_BONES {
            return Err(format!("a rig may have {MAX_BONES} bones, not {}", self.bones.len()));
        }
        for (i, b) in self.bones.iter().enumerate() {
            let fail = |m: &str| Err(format!("bone {:?}: {m}", b.name));
            if b.name.is_empty() {
                return Err("a bone needs a name".into());
            }
            if self.bones[..i].iter().any(|o| o.name == b.name) {
                return fail("there are two bones with this name");
            }
            if b.node == self.root || self.bones[..i].iter().any(|o| o.node == b.node) {
                return fail("its node already belongs to this rig");
            }
            if b.parent.is_some_and(|p| p >= i) {
                return fail("the bone above must come before it");
            }
            let sizes = b.tail.iter().chain(&b.radius).all(|v| v.is_finite()) && b.radius.iter().all(|r| *r >= 0.0);
            if !b.rest.is_usable() || !sizes {
                return fail("its rest place holds an unusable number");
            }
            if let Some([lo, hi]) = &b.limit {
                if !lo.iter().zip(hi).all(|(a, b)| a <= b && *a >= -180.0 && *b <= 180.0) {
                    return fail("limit needs smallest <= largest, within -180 and 180 degrees");
                }
            }
        }
        for (i, k) in self.iks.iter().enumerate() {
            let fail = |m: String| Err(format!("ik {:?}: {m}", k.name));
            if self.iks[..i].iter().any(|o| o.name == k.name) {
                return fail("there are two chains with this name".into());
            }
            if k.bone >= self.bones.len() {
                return fail("its bone does not exist".into());
            }
            let above = self.chain(k).len();
            if k.solver == Solver::TwoBone && k.chain != 2 {
                return fail("two_bone moves exactly 2 bones".into());
            }
            if k.solver != Solver::LookAt && (k.chain == 0 || above < k.chain) {
                return fail(format!("its chain needs {} bones above the end, there are {above}", k.chain.max(1)));
            }
            if !(0.0..=1.0).contains(&k.blend) {
                return fail("blend must be within 0 and 1".into());
            }
            let aim: f32 = k.aim.iter().map(|v| v * v).sum();
            if !(aim.is_finite() && aim > 1e-6) {
                return fail("aim must be a direction".into());
            }
            let mut own = self.bones.iter().map(|b| b.node).chain([self.root]);
            if own.any(|n| n == k.target || Some(n) == k.pole) {
                return fail("a target or pole cannot be a bone or the root of the same rig".into());
            }
        }
        for (node, s) in &self.skins {
            let fail = |m: String| Err(format!("weights of {node}: {m}"));
            if !s.bind.is_usable() {
                return fail("the bind place holds an unusable number".into());
            }
            match &s.weights {
                Weights::Auto { falloff } if !(0.5..=32.0).contains(falloff) => {
                    return fail("falloff must be within 0.5 and 32".into())
                }
                Weights::Auto { .. } => {}
                Weights::Stored(all) => {
                    for (i, v) in all.iter().enumerate() {
                        check_influence(v, self.bones.len()).or_else(|m| fail(format!("vertex {i}: {m}")))?;
                    }
                }
            }
        }
        for (name, pose) in &self.poses {
            for (bone, bend) in pose {
                if self.bone(bone).is_none() {
                    return Err(format!("pose {name:?}: there is no bone {bone:?}"));
                }
                if !is_turn(&bend.turn) || !bend.shift.iter().all(|v| v.is_finite()) {
                    return Err(format!("pose {name:?}: bone {bone:?} has an unusable number"));
                }
            }
        }
        Ok(())
    }
}

pub fn check_influence(v: &Influence, bones: usize) -> Result<(), String> {
    let sum: f32 = v.weights.iter().sum();
    if v.weights.iter().any(|w| !(0.0..=1.001).contains(w)) || (sum - 1.0).abs() > 1e-3 {
        return Err(format!("weights must be 0 or more and add up to 1, not {sum}"));
    }
    // One way to write each set of weights, so that text gives back equal ones.
    let used = v.weights.iter().take_while(|w| **w > 0.0).count();
    if v.weights[used..].iter().any(|w| *w != 0.0) || v.bones[used..].iter().any(|b| *b != 0) {
        return Err("unused places must come last and be 0".into());
    }
    match v.bones.iter().zip(&v.weights).find(|(b, w)| **w > 0.0 && usize::from(**b) >= bones) {
        Some((b, _)) => Err(format!("bone {b} does not exist")),
        None => Ok(()),
    }
}

impl Influence {
    /// The strongest four of any number of weights, made to add up to 1.
    /// Without any weight the vertex follows `fallback`.
    pub fn from_any(all: impl IntoIterator<Item = (u16, f32)>, fallback: u16) -> Influence {
        let mut sum: BTreeMap<u16, f32> = BTreeMap::new();
        for (b, w) in all.into_iter().filter(|(_, w)| w.is_finite() && *w > 0.0) {
            *sum.entry(b).or_default() += w;
        }
        let mut list: Vec<(u16, f32)> = sum.into_iter().collect();
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        list.truncate(INFLUENCES);
        let total: f32 = list.iter().map(|(_, w)| w).sum();
        let mut out = Influence::default();
        if !(total.is_finite() && total > 0.0) {
            (out.bones[0], out.weights[0]) = (fallback, 1.0);
            return out;
        }
        for (i, (b, w)) in list.iter().enumerate() {
            (out.bones[i], out.weights[i]) = (*b, w / total);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bone(name: &str, node: u64, parent: Option<usize>) -> Bone {
        let rest = Place { at: [0.0, 1.0, 0.0], ..Place::default() };
        Bone { name: name.into(), node, parent, rest, tail: [0.0, 1.0, 0.0], radius: [0.1; 2], limit: None }
    }

    fn arm() -> Rig {
        let bones = vec![bone("a", 2, None), bone("b", 3, Some(0)), bone("c", 4, Some(1))];
        let ik = Ik {
            name: "hand".into(),
            solver: Solver::TwoBone,
            bone: 2,
            chain: 2,
            target: 9,
            pole: None,
            blend: 1.0,
            turn: false,
            aim: [0.0, 0.0, 1.0],
        };
        Rig { root: 1, bones, iks: vec![ik], ..Rig::default() }
    }

    #[test]
    fn a_good_rig_passes_and_mistakes_are_named() {
        let good = arm();
        good.check().unwrap();
        assert_eq!(good.chain(&good.iks[0]), [0, 1]);
        let bad = |change: &dyn Fn(&mut Rig), text: &str| {
            let mut r = arm();
            change(&mut r);
            let e = r.check().unwrap_err();
            assert!(e.contains(text), "{e}");
        };
        bad(&|r| r.bones.clear(), "needs a bone");
        bad(&|r| r.bones[1].name = "a".into(), "two bones with this name");
        bad(&|r| r.bones[1].node = 2, "already belongs");
        bad(&|r| r.bones[1].parent = Some(1), "must come before");
        bad(&|r| r.bones[1].rest.turn = [0.0; 4], "unusable");
        bad(&|r| r.bones[1].limit = Some([[1.0; 3], [0.0; 3]]), "smallest <= largest");
        bad(&|r| r.iks[0].bone = 1, "needs 2 bones above");
        bad(&|r| r.iks[0].blend = 2.0, "within 0 and 1");
        bad(&|r| r.iks[0].target = 3, "cannot be a bone");
        bad(&|r| drop(r.poses.insert("p".into(), Pose::from([("x".into(), Bend::default())]))), "no bone \"x\"");
        let stored = |weights| Skin { weights: Weights::Stored(vec![weights]), ..Skin::default() };
        let half = Influence { bones: [0; 4], weights: [0.5, 0.0, 0.0, 0.0] };
        bad(&|r| drop(r.skins.insert(5, stored(half))), "add up to 1");
        let far = Influence { bones: [7, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] };
        bad(&|r| drop(r.skins.insert(5, stored(far))), "bone 7 does not exist");
    }

    #[test]
    fn any_weights_become_four_that_add_up_to_one() {
        let v = Influence::from_any([(0, 1.0), (1, 3.0), (2, 0.5), (3, 2.0), (4, 0.1), (1, 1.0), (9, f32::NAN)], 0);
        assert_eq!(v.bones, [1, 3, 0, 2]);
        assert!((v.weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert_eq!(
            Influence::from_any([(3, 0.0)], 2),
            Influence { bones: [2, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] }
        );
    }
}
