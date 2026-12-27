//! Rig blocks of the language: bones, IK, weights, poses and cycles.
//!
//! ```text
//! rig "Walker" {
//!   root hero                      // a group made before; without it the rig makes one
//!   bone "Hips", at = [0, 0.95, 0], tail = [0, 0.1, 0], radius = 0.12
//!   bone "Thigh.L", parent = "Hips", at = [0.1, 0, 0], tail = [0, -0.42, 0.01], radius = [0.08, 0.06]
//!   bone "Shin.L", parent = "Thigh.L", at = [0, -0.42, 0.01], limit = [[0, 0, 0], [150, 0, 0]]
//!   bone "Foot.L", parent = "Shin.L", at = [0, -0.42, -0.01], tail = [0, -0.04, 0.15]
//!   ik "Foot.L", bone = "Foot.L", solver = "two_bone", pole = knee, blend = 1, turn
//!   body "Skin", color = "orange"  // capsules around the bones, with automatic weights
//!   weights coat, falloff = 4      // or a block: weights coat { vertex "Hips", 0.5, "Thigh.L", 0.5 }
//!   pose "Bow" { turn "Hips", [30, 0, 0]  move "Hips", [0, -0.05, 0] }
//! }
//! cycle "Walk" { rig "Walker"  kind "walk"  stride 1.1  speed 1.2 }   // makes a clip
//! clip "Greet" {
//!   pose 0, "Walker", "Bow", ease_in_out
//!   pose 1, "Walker", "Rest"
//! }
//! ```
//!
//! A bone, an IK target and a pole are nodes of the scene: tracks can move them.
//! `studio.rig_node("Walker", "Foot.L")` gives the node of an IK target or a bone.
//! Turns and moves of poses are relative to the rest pose. Cycles are made by
//! `killer/animations/cycle_*.killer`.

use crate::stage::{
    list, number, quoted, rotation, Args, Builder, StageDef, StageKind, StageMesh, StageNode, StageShape,
};
use crate::timeline::{self, Word};
use crate::{content, suggest, Expr, Interpreter, Result, ScriptError, Stmt, Value};
use killer_core::skeleton::*;
use killer_core::timeline::{vector, Clip, Ease, Key, NodeType, Property, Target, TrackId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Name of the pose every rig has.
pub const REST: &str = "Rest";

const TOP: [&str; 2] = ["rig", "cycle"];

/// Rig blocks that are open while their lines run.
#[derive(Debug)]
enum Open {
    Rig(String, Rig),
    Weights(u64, Skin, Vec<Influence>),
    Pose(String, Pose),
    Cycle { name: String, rig: Option<String>, kind: Option<String>, settings: Vec<(String, f32)> },
}

#[derive(Debug)]
struct PoseKey {
    time: f32,
    rig: String,
    pose: String,
    ease: Ease,
}

#[derive(Debug, Default)]
pub(crate) struct State {
    open: Vec<Open>,
    /// Of the clip that is open.
    pose_keys: Vec<PoseKey>,
}

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(ScriptError(text.into()))
}

/// Whether a line belongs to this module and not to the timeline.
pub(crate) fn takes(i: &Interpreter, word: &str) -> bool {
    let s = &i.api.stage;
    match s.open.last() {
        _ if !s.rigging.open.is_empty() => true,
        None => TOP.contains(&word),
        Some(timeline::Open::Clip(_)) => word == "pose",
        Some(_) => false,
    }
}

pub(crate) fn run(i: &mut Interpreter, w: &Word) -> Result<()> {
    let word = w.word.as_str();
    let (place, allowed): (&str, &[&str]) = match i.api.stage.rigging.open.last() {
        None => return if word == "pose" { pose_key(i, w) } else { block(i, w) },
        Some(Open::Rig(..)) => ("a rig", &["root", "bone", "ik", "body", "weights", "pose"]),
        Some(Open::Weights(..)) => ("a weights block", &["vertex"]),
        Some(Open::Pose(..)) => ("a pose", &["turn", "move"]),
        Some(Open::Cycle { .. }) => return cycle_line(i, w),
    };
    if !allowed.contains(&word) {
        return fail(format!("'{word}' has no place in {place}{}", suggest(word, allowed.iter().copied())));
    }
    if w.body.is_some() && word != "ik" && word != "bone" {
        return block(i, w);
    }
    let values = values(i, &w.args)?;
    let mut a = Args::new(word, &values)?;
    let b = &mut i.api.stage;
    match word {
        "root" => root(b, &values)?,
        "bone" => bone(b, &mut a)?,
        "ik" => ik(b, &mut a)?,
        "body" => body(b, &mut a)?,
        "weights" => {
            let (node, skin) = weights(b, &mut a)?;
            put_skin(b, node, skin)?;
        }
        "pose" => return fail("pose: expected { ... }"),
        "vertex" => return vertex(b, &values),
        _ => return bend(b, word, &values),
    }
    if word == "root" {
        return Ok(());
    }
    a.finish()
}

/// `turn` and `dual` alone mean `= true`.
fn values(i: &mut Interpreter, args: &[Expr]) -> Result<Vec<Value>> {
    args.iter()
        .enumerate()
        .map(|(n, a)| match a {
            Expr::Var(v) if n > 0 && (v == "turn" || v == "dual") => {
                Ok(Value::Named(v.clone(), Box::new(Value::Num(1.0))))
            }
            a => i.expr(a),
        })
        .collect()
}

fn block(i: &mut Interpreter, w: &Word) -> Result<()> {
    let word = w.word.as_str();
    let Some(body) = &w.body else { return fail(format!("{word}: expected {{ ... }}")) };
    let values = values(i, &w.args)?;
    let named = || match values.as_slice() {
        [Value::Str(name)] => Ok(name.clone()),
        _ => fail(format!("{word}: expected a name in quotes")),
    };
    let b = &mut i.api.stage;
    let open = match word {
        "rig" => {
            let name = named()?;
            if b.stage.rigs.contains_key(&name) {
                return fail(format!("rig {name:?} is defined twice"));
            }
            Open::Rig(name, Rig { root: u64::MAX, ..Rig::default() })
        }
        "cycle" => {
            let name = named()?;
            if b.stage.timeline.clips.contains_key(&name) {
                return fail(format!("clip {name:?} is defined twice"));
            }
            Open::Cycle { name, rig: None, kind: None, settings: Vec::new() }
        }
        "pose" => {
            let name = named()?;
            if name == REST {
                return fail(format!("pose: {REST:?} is the rest pose; choose another name"));
            }
            if rig(b).1.poses.contains_key(&name) {
                return fail(format!("pose {name:?} is defined twice"));
            }
            Open::Pose(name, Pose::new())
        }
        "weights" => {
            let mut a = Args::new(word, &values)?;
            let (node, skin) = weights(b, &mut a)?;
            a.finish()?;
            Open::Weights(node, skin, Vec::new())
        }
        _ => return fail(format!("{word}: no block expected")),
    };
    b.rigging.open.push(open);
    run_body(i, body)
}

fn run_body(i: &mut Interpreter, body: &[Stmt]) -> Result<()> {
    i.run(body)?;
    let b = &mut i.api.stage;
    match b.rigging.open.pop().expect("pushed by the caller") {
        Open::Rig(name, r) => {
            r.check().map_err(|e| ScriptError(format!("rig {name:?}: {e}")))?;
            b.stage.rigs.insert(name, r);
        }
        Open::Weights(node, mut skin, all) => {
            if all.is_empty() {
                return fail("weights: the block holds no vertex");
            }
            skin.weights = Weights::Stored(all);
            put_skin(b, node, skin)?;
        }
        Open::Pose(name, p) => drop(rig(b).1.poses.insert(name, p)),
        Open::Cycle { name, rig, kind, settings } => {
            let (Some(r), Some(kind)) = (rig, kind) else {
                return fail("cycle: rig \"...\" and kind \"...\" are needed");
            };
            let clip = cycle(rig_named(&b.stage, "cycle", &r)?, &kind, &settings)?;
            b.stage.timeline.clips.insert(name, clip);
        }
    }
    Ok(())
}

/// The rig that is open.
fn rig(b: &mut Builder) -> (&str, &mut Rig) {
    match b.rigging.open.iter_mut().find(|o| matches!(o, Open::Rig(..))) {
        Some(Open::Rig(name, r)) => (name, r),
        _ => unreachable!("only used inside a rig block"),
    }
}

fn rig_named<'a>(stage: &'a StageDef, word: &str, name: &str) -> Result<&'a Rig> {
    stage.rigs.get(name).ok_or_else(|| {
        let hint = suggest(name, stage.rigs.keys().map(String::as_str));
        ScriptError(format!("{word}: rig {name:?} does not exist{hint}"))
    })
}

fn bone_named(r: &Rig, word: &str, name: &str) -> Result<usize> {
    r.bone(name).ok_or_else(|| {
        let hint = suggest(name, r.bones.iter().map(|b| b.name.as_str()));
        ScriptError(format!("{word}: there is no bone {name:?}{hint}"))
    })
}

// ------------------------------------------------------------ lines of a rig

fn root(b: &mut Builder, values: &[Value]) -> Result<()> {
    let [Value::Num(id)] = values else { return fail("root: expected a node made before") };
    if b.node_type(*id).is_none() {
        return fail(format!("root: {id} is not a node made before"));
    }
    let r = rig(b).1;
    if r.root != u64::MAX {
        return fail("root: it must be the first line of the rig");
    }
    r.root = *id as u64;
    Ok(())
}

/// The root node, made now when the rig does not name one.
fn root_of(b: &mut Builder) -> u64 {
    let (name, r) = rig(b);
    if r.root == u64::MAX {
        let name = name.to_string();
        let id = b.add_node(&name, None, &Place::default(), StageKind::Group);
        rig(b).1.root = id;
    }
    rig(b).1.root
}

fn place(a: &mut Args) -> Result<Place> {
    let at = a.vector("at")?.unwrap_or([0.0; 3]);
    Ok(Place { at, turn: rotation(a, at)?, scale: a.vector("scale")?.unwrap_or([1.0; 3]) })
}

/// A node named by its id, or `None`.
fn node(b: &Builder, a: &mut Args, name: &'static str) -> Result<Option<u64>> {
    let id = a.id(name)?;
    match id {
        Some(n) if b.node_type(n as f64).is_none() => {
            fail(format!("{}: {name} {n} is not a node made before", a.method))
        }
        id => Ok(id),
    }
}

fn bone(b: &mut Builder, a: &mut Args) -> Result<()> {
    let name = a.name()?;
    let root = root_of(b);
    let own = node(b, a, "node")?;
    let r = rig(b).1;
    let parent = a.text("parent")?.map(|p| bone_named(r, "bone: parent", p)).transpose()?;
    let rest = place(a)?;
    let above = parent.map_or(root, |p| r.bones[p].node);
    let radius = match a.get("radius") {
        None => [0.0; 2],
        Some(Value::Num(n)) => [*n as f32; 2],
        Some(v) => a.as_vector("radius", v)?,
    };
    let limit = match a.get("limit") {
        None => None,
        Some(Value::List(l)) if l.len() == 2 => Some([a.as_vector("limit", &l[0])?, a.as_vector("limit", &l[1])?]),
        Some(v) => return fail(format!("bone: 'limit' must be [[x, y, z], [x, y, z]] in degrees, got {v:?}")),
    };
    let tail = a.vector("tail")?.unwrap_or([0.0; 3]);
    let node = own.unwrap_or_else(|| b.add_node(&name, Some(above), &rest, StageKind::Group));
    let r = rig(b).1;
    r.bones.push(Bone { name, node, parent, rest, tail, radius, limit });
    // Here, so that the error names the line of the bone.
    Rig { iks: Vec::new(), skins: BTreeMap::new(), poses: BTreeMap::new(), ..r.clone() }.check().map_err(ScriptError)
}

fn ik(b: &mut Builder, a: &mut Args) -> Result<()> {
    let name = a.name()?;
    let root = root_of(b);
    let r = rig(b).1;
    let bone = a.text("bone")?.ok_or_else(|| ScriptError("ik: bone = \"...\" is missing".into()))?;
    let bone = bone_named(r, "ik", bone)?;
    let solver = match a.text("solver")? {
        None => Solver::TwoBone,
        Some(s) => match SOLVERS.iter().find(|(n, _)| *n == s) {
            Some((_, s)) => *s,
            None => {
                let hint = suggest(s, SOLVERS.iter().map(|(n, _)| *n));
                return fail(format!("ik: unknown solver {s:?}{hint}"));
            }
        },
    };
    let (target, pole) = (node(b, a, "target")?, node(b, a, "pole")?);
    let mut k = Ik {
        solver,
        bone,
        chain: a.count("chain", 2)? as usize,
        target: u64::MAX,
        pole,
        blend: a.number("blend", 1.0)?,
        turn: a.flag("turn", false)?,
        aim: a.vector("aim")?.unwrap_or(AIM),
        name,
    };
    k.target = target.unwrap_or_else(|| {
        let mut at = rig(b).1.rest_places()[bone];
        at.scale = [1.0; 3];
        if solver == Solver::LookAt {
            at = Place { at: at.then(&Place { at: k.aim, ..Place::default() }).at, ..Place::default() };
        }
        b.add_node(&format!("{} target", k.name), Some(root), &at, StageKind::Group)
    });
    let r = rig(b).1;
    r.iks.push(k);
    Rig { skins: BTreeMap::new(), poses: BTreeMap::new(), ..r.clone() }.check().map_err(ScriptError)
}

const AIM: [f32; 3] = [0.0, 0.0, 1.0];
const SEGMENTS: u32 = 20;

/// Makes the object, its mesh and its weights.
fn body(b: &mut Builder, a: &mut Args) -> Result<()> {
    let name = a.name()?;
    let root = root_of(b);
    let shape = Capsules { segments: a.count("segments", SEGMENTS)?, parts: rig(b).1.capsules() };
    if shape.parts.is_empty() {
        return fail("body: no bone made so far has a radius");
    }
    shape.check().map_err(|e| ScriptError(format!("body: {e}")))?;
    let mesh = b.add_capsules(&name, shape);
    let material = b.material_of(&name, "body", a)?;
    let object = b.add_node(&name, Some(root), &Place::default(), StageKind::Object { mesh, material });
    let skin = skin(a, Place::default())?;
    put_skin(b, object, skin)
}

fn skin(a: &mut Args, bind: Place) -> Result<Skin> {
    Ok(Skin { weights: Weights::Auto { falloff: a.number("falloff", FALLOFF)? }, dual: a.flag("dual", false)?, bind })
}

fn weights(b: &mut Builder, a: &mut Args) -> Result<(u64, Skin)> {
    let object = match a.positional.next() {
        Some(Value::Num(n)) if b.node_type(*n) == Some(NodeType::Object) => *n as u64,
        v => return fail(format!("weights: expected an object made before, got {v:?}")),
    };
    let root = root_of(b);
    let bind = place(a)?;
    let bind = if a.was_given("at") {
        bind
    } else {
        let Some(p) = below(&b.stage.nodes, object, root) else {
            return fail(format!(
                "weights: object {object} is not below the root of the rig; give its place with at = ..."
            ));
        };
        p
    };
    Ok((object, skin(a, bind)?))
}

/// Place of a node relative to a node above it.
fn below(nodes: &[StageNode], node: u64, root: u64) -> Option<Place> {
    let by_id: std::collections::HashMap<u64, &StageNode> = nodes.iter().map(|n| (n.id, n)).collect();
    let (mut at, mut out) = (node, Place::default());
    while at != root {
        let n = by_id.get(&at)?;
        out = Place { at: n.position, turn: n.rotation, scale: n.scale }.then(&out);
        at = n.parent?;
    }
    Some(out)
}

fn put_skin(b: &mut Builder, node: u64, skin: Skin) -> Result<()> {
    let r = rig(b).1;
    if r.skins.insert(node, skin).is_some() {
        return fail(format!("weights: object {node} already has weights"));
    }
    let r = Rig { iks: Vec::new(), poses: BTreeMap::new(), ..r.clone() };
    r.check().map_err(ScriptError)
}

/// `vertex "Hips", 0.5, "Spine", 0.5` with `count =` for equal ones in a row.
fn vertex(b: &mut Builder, values: &[Value]) -> Result<()> {
    let r = rig(b).1;
    let (mut v, mut n, mut count) = (Influence::default(), 0, 1);
    let mut rest = values.iter();
    while let Some(x) = rest.next() {
        match (x, rest.as_slice().first()) {
            (Value::Str(name), Some(Value::Num(w))) => {
                if n == INFLUENCES {
                    return fail(format!("vertex: at most {INFLUENCES} bones"));
                }
                (v.bones[n], v.weights[n]) = (bone_named(r, "vertex", name)? as u16, *w as f32);
                n += 1;
                rest.next();
            }
            (Value::Named(name, c), None) if name == "count" => match **c {
                Value::Num(c) if c.fract() == 0.0 && (1.0..=1e8).contains(&c) => count = c as usize,
                _ => return fail("vertex: count must be a whole number"),
            },
            _ => return fail("vertex: expected 'vertex \"Bone\", 0.5, \"Other\", 0.5, count = 8'"),
        }
    }
    check_influence(&v, r.bones.len()).map_err(|e| ScriptError(format!("vertex: {e}")))?;
    let Some(Open::Weights(_, _, all)) = b.rigging.open.last_mut() else { unreachable!("the word was checked") };
    if all.len() + count > 100_000_000 {
        return fail("vertex: too many vertices");
    }
    all.resize(all.len() + count, v);
    Ok(())
}

/// `turn "Bone", [degrees]` or `move "Bone", [x, y, z]`.
fn bend(b: &mut Builder, word: &str, values: &[Value]) -> Result<()> {
    let [Value::Str(name), v] = values else { return fail(format!("{word}: expected '{word} \"Bone\", [x, y, z]'")) };
    bone_named(rig(b).1, word, name)?;
    let property = if word == "turn" { Property::Rotation } else { Property::Position };
    let Some(v) = timeline::key_value(property, v) else {
        return fail(format!("{word}: needs {}, got {v:?}", timeline::wanted(property)));
    };
    let Some(Open::Pose(_, p)) = b.rigging.open.last_mut() else { unreachable!("the word was checked") };
    let bend = p.entry(name.clone()).or_default();
    if word == "turn" {
        bend.turn = v;
    } else {
        bend.shift = [v[0], v[1], v[2]];
    }
    Ok(())
}

// ------------------------------------------------------------ poses in clips

fn pose_key(i: &mut Interpreter, w: &Word) -> Result<()> {
    let usage = "pose: expected 'pose time, \"Rig\", \"Pose\"' and maybe a way to move";
    if !(3..=4).contains(&w.args.len()) || w.body.is_some() {
        return fail(usage);
    }
    let values: Vec<Value> = w.args[..3].iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
    let [Value::Num(time), Value::Str(rig), Value::Str(pose)] = values.as_slice() else { return fail(usage) };
    let ease = w.args.get(3).map_or(Ok(Ease::Linear), |e| timeline::ease(i, e))?;
    let r = rig_named(&i.api.stage.stage, "pose", rig)?;
    if pose != REST && !r.poses.contains_key(pose) {
        let hint = suggest(pose, r.poses.keys().map(String::as_str).chain([REST]));
        return fail(format!("pose: rig {rig:?} has no pose {pose:?}{hint}"));
    }
    if !(*time >= 0.0 && (*time as f32).is_finite()) {
        return fail(format!("pose: the time must be 0 or more seconds, got {time}"));
    }
    let k = PoseKey { time: *time as f32, rig: rig.clone(), pose: pose.clone(), ease };
    i.api.stage.rigging.pose_keys.push(k);
    Ok(())
}

/// Turns the poses of a clip into keys. A bone that one of them moves gets a key
/// at each of them, so that a pose always looks the same.
pub(crate) fn finish_clip(b: &mut Builder, clip: &mut Clip) -> Result<()> {
    let keys = std::mem::take(&mut b.rigging.pose_keys);
    let names: BTreeSet<&String> = keys.iter().map(|k| &k.rig).collect();
    for name in names {
        let r = rig_named(&b.stage, "pose", name)?;
        let mut own: Vec<&PoseKey> = keys.iter().filter(|k| k.rig == *name).collect();
        own.sort_by(|a, b| a.time.total_cmp(&b.time));
        if let Some(w) = own.windows(2).find(|w| w[0].time == w[1].time) {
            return fail(format!("pose: there are two poses at {} s", w[0].time));
        }
        let none = Pose::new();
        let shown: Vec<(&PoseKey, &Pose)> =
            own.into_iter().map(|k| (k, r.poses.get(&k.pose).unwrap_or(&none))).collect();
        for (track, keys) in pose_tracks(r, &shown.iter().map(|(k, p)| (k.time, *p, k.ease)).collect::<Vec<_>>()) {
            if clip.tracks.insert(track, keys).is_some() {
                return fail(format!(
                    "pose: a bone of {name:?} also has a track {} in this clip",
                    track.property.name()
                ));
            }
        }
    }
    Ok(())
}

/// Keys for a row of poses, in time order.
pub fn pose_tracks(r: &Rig, poses: &[(f32, &Pose, Ease)]) -> Vec<(TrackId, Vec<Key>)> {
    let mut out = Vec::new();
    for b in &r.bones {
        let bends: Vec<Option<&Bend>> = poses.iter().map(|(_, p, _)| p.get(&b.name)).collect();
        if bends.iter().all(Option::is_none) {
            continue;
        }
        let shifts = bends.iter().flatten().any(|b| b.shift != [0.0; 3]);
        let keys = |value: &dyn Fn(&Bend) -> [f32; 4]| -> Vec<Key> {
            let key = |((time, _, ease), bend): (&(f32, &Pose, Ease), &Option<&Bend>)| Key {
                time: *time,
                value: value(&bend.copied().unwrap_or_default()),
                ease: *ease,
            };
            poses.iter().zip(&bends).map(key).collect()
        };
        let track = |property| TrackId { target: Target::Node(b.node), property };
        out.push((track(Property::Rotation), keys(&|x| b.bent(x).turn)));
        if shifts {
            out.push((track(Property::Position), keys(&|x| vector(b.bent(x).at))));
        }
    }
    out
}

// ------------------------------------------------------------ cycles

/// What a cycle file is asked for and what it has made.
#[derive(Default)]
struct Making {
    given: Vec<(String, f32)>,
    known: Vec<String>,
    seconds: f32,
    /// Name of a bone or IK chain, whether it is a turn, and the key.
    keys: Vec<(String, bool, Key)>,
}

thread_local! {
    /// The cycle whose file runs now.
    static MAKING: RefCell<Option<Making>> = const { RefCell::new(None) };
}

fn cycle_line(i: &mut Interpreter, w: &Word) -> Result<()> {
    let word = w.word.as_str();
    let values: Vec<Value> = w.args.iter().map(|a| i.expr(a)).collect::<Result<_>>()?;
    if word == "rig" {
        if let [Value::Str(name)] = values.as_slice() {
            rig_named(&i.api.stage.stage, "cycle", name)?;
        }
    }
    let Some(Open::Cycle { rig, kind, settings, .. }) = i.api.stage.rigging.open.last_mut() else {
        unreachable!("only called for a cycle")
    };
    match (word, values.as_slice()) {
        ("rig", [Value::Str(name)]) => *rig = Some(name.clone()),
        ("kind", [Value::Str(name)]) => *kind = Some(name.clone()),
        ("rig" | "kind", _) => return fail(format!("{word}: expected a name in quotes")),
        (_, [Value::Num(n)]) if (*n as f32).is_finite() && w.body.is_none() => settings.push((word.into(), *n as f32)),
        _ => return fail(format!("{word}: expected a number")),
    }
    Ok(())
}

/// Kinds of cycles there are files for.
pub fn cycle_kinds() -> Vec<String> {
    content::names("animations", "cycle_")
}

/// Settings of a kind with their start values, in the order of its file.
pub fn cycle_settings(r: &Rig, kind: &str) -> Result<Vec<(String, f32)>> {
    make(r, kind, &[]).map(|(m, _)| m.given)
}

/// A clip for a biped with IK chains "Foot.L" and "Foot.R". The targets of the
/// chains must lie directly below the root of the rig.
pub fn cycle(r: &Rig, kind: &str, settings: &[(String, f32)]) -> Result<Clip> {
    make(r, kind, settings).map(|(_, clip)| clip)
}

fn make(r: &Rig, kind: &str, settings: &[(String, f32)]) -> Result<(Making, Clip)> {
    let kinds = cycle_kinds();
    if !kinds.iter().any(|k| k == kind) {
        let hint = suggest(kind, kinds.iter().map(String::as_str));
        return fail(format!("cycle: unknown kind {kind:?} ({}){hint}", kinds.join(", ")));
    }
    let places = r.rest_places();
    let (Some(left), Some(_)) = (r.ik("Foot.L"), r.ik("Foot.R")) else {
        return fail("cycle: the rig needs the IK chains \"Foot.L\" and \"Foot.R\"");
    };
    let chain = r.chain(left);
    let mut leg = 0.0f32;
    for w in chain.iter().chain([&left.bone]).collect::<Vec<_>>().windows(2) {
        let (a, b) = (places[*w[0]].at, places[*w[1]].at);
        leg += (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
    }
    let height = |bone: usize| Value::Num(places[bone].at[1].into());
    let vars = vec![("leg", Value::Num(leg.into())), ("hip", height(chain[0])), ("ankle", height(left.bone))];
    let making = Making { given: settings.to_vec(), ..Making::default() };
    let outer = MAKING.with(|m| m.replace(Some(making)));
    let ran = content::run(&format!("animations/cycle_{kind}.killer"), vars);
    let made = MAKING.with(|m| m.replace(outer)).expect("put there above");
    ran?;
    if let Some((name, _)) = settings.iter().find(|(n, _)| !made.known.contains(n)) {
        let hint = suggest(name, made.known.iter().map(String::as_str));
        return fail(format!("cycle: {kind:?} has no setting '{name}'{hint}"));
    }
    let mut clip = Clip { seconds: made.seconds, ..Clip::default() };
    for (name, turns, key) in &made.keys {
        let (node, rest) = match (r.bone(name), r.ik(name)) {
            // A foot has a bone and a chain of the same name: the chain moves it.
            (_, Some(k)) => (k.target, Bone { rest: places[k.bone], ..r.bones[k.bone].clone() }),
            (Some(b), None) => (r.bones[b].node, r.bones[b].clone()),
            (None, None) => return fail(format!("cycle: the rig has no bone or IK chain {name:?}")),
        };
        let v = key.value;
        let value = if *turns {
            rest.bent(&Bend { turn: v, ..Bend::default() }).turn
        } else {
            vector(rest.bent(&Bend { shift: [v[0], v[1], v[2]], ..Bend::default() }).at)
        };
        let property = if *turns { Property::Rotation } else { Property::Position };
        let keys = clip.tracks.entry(TrackId { target: Target::Node(node), property }).or_default();
        let at = keys.partition_point(|k| k.time < key.time);
        keys.insert(at, Key { value, ..*key });
    }
    killer_core::timeline::check_clip(&clip).map_err(|e| ScriptError(format!("cycle {kind:?}: {e}")))?;
    Ok((made, clip))
}

/// Methods of `studio` handled here.
pub(crate) const METHODS: [&str; 5] = ["rig_node", "setting", "cycle_seconds", "turn_key", "move_key"];

pub(crate) fn call(b: &Builder, method: &str, args: &[Value]) -> Result<Value> {
    if method == "rig_node" {
        let [Value::Str(rig), Value::Str(name)] = args else {
            return fail("rig_node: expected rig_node(\"Rig\", \"bone or IK chain\")");
        };
        let r = rig_named(&b.stage, "rig_node", rig)?;
        let node = match (r.ik(name), r.bone(name)) {
            _ if name == "root" => r.root,
            (Some(k), _) => k.target,
            (None, Some(i)) => r.bones[i].node,
            (None, None) => return bone_named(r, "rig_node", name).map(|_| Value::None),
        };
        return Ok(Value::Num(node as f64));
    }
    MAKING.with(|m| {
        let mut m = m.borrow_mut();
        let Some(m) = m.as_mut() else { return fail(format!("{method}: only cycle files can use this")) };
        match (method, args) {
            ("setting", [Value::Str(name), Value::Num(start)]) => {
                m.known.push(name.clone());
                let v = match m.given.iter().rev().find(|(n, _)| n == name) {
                    Some((_, v)) => *v,
                    None => {
                        m.given.push((name.clone(), *start as f32));
                        *start as f32
                    }
                };
                Ok(Value::Num(v.into()))
            }
            ("cycle_seconds", [Value::Num(n)]) => {
                m.seconds = *n as f32;
                Ok(Value::None)
            }
            ("turn_key" | "move_key", [Value::Str(name), Value::Num(t), v]) => {
                let turns = method == "turn_key";
                let property = if turns { Property::Rotation } else { Property::Position };
                let Some(value) = timeline::key_value(property, v) else {
                    return fail(format!("{method}: needs {}, got {v:?}", timeline::wanted(property)));
                };
                m.keys.push((name.clone(), turns, Key { time: *t as f32, value, ease: Ease::Linear }));
                Ok(Value::None)
            }
            _ => fail(format!("{method}: wrong values {args:?}")),
        }
    })
}

/// Capsules of a mesh with `shape = "capsules"`.
pub(crate) fn capsules(a: &mut Args) -> Result<Capsules> {
    let segments = a.count("segments", SEGMENTS)?;
    let Some(Value::List(rows)) = a.get("parts") else {
        return fail("mesh: capsules need parts = [[x, y, z, x, y, z, radius, radius], ...]");
    };
    let part = |v: &Value| -> Result<Capsule> {
        let [a, b, c, d, e, f, g, h] = a.as_vector::<8>("parts", v)?;
        Ok(Capsule { from: [a, b, c], to: [d, e, f], radius: [g, h] })
    };
    let shape = Capsules { segments, parts: rows.iter().map(part).collect::<Result<_>>()? };
    shape.check().map_err(|e| ScriptError(format!("mesh: {e}")))?;
    Ok(shape)
}

pub(crate) fn capsules_text(c: &Capsules) -> String {
    let row = |p: &Capsule| {
        let v = [p.from[0], p.from[1], p.from[2], p.to[0], p.to[1], p.to[2], p.radius[0], p.radius[1]];
        list(&v)
    };
    format!("[{}]", c.parts.iter().map(row).collect::<Vec<_>>().join(", "))
}

// ------------------------------------------------------------ rig -> Killer

fn place_text(o: &mut String, p: &Place, always_at: bool) {
    let mut set = |key: &str, v: &[f32], default: &[f32], always: bool| {
        if always || v.iter().zip(default).any(|(a, b)| a.to_bits() != b.to_bits()) {
            let _ = write!(o, ", {key} = {}", list(v));
        }
    };
    let d = Place::default();
    set("at", &p.at, &d.at, always_at);
    set("turn", &p.turn, &d.turn, false);
    set("scale", &p.scale, &d.scale, false);
}

/// Text that runs to equal rigs. Settings at their default are left out.
pub(crate) fn write(o: &mut String, rigs: &BTreeMap<String, Rig>) {
    crate::stage::section(o, "Rigs", rigs.is_empty());
    for (name, r) in rigs {
        let _ = writeln!(o, "rig {} {{\n  root {}", quoted(name), r.root);
        for b in &r.bones {
            let _ = write!(o, "  bone {}, node = {}", quoted(&b.name), b.node);
            if let Some(p) = b.parent {
                let _ = write!(o, ", parent = {}", quoted(&r.bones[p].name));
            }
            place_text(o, &b.rest, false);
            if b.tail != [0.0; 3] {
                let _ = write!(o, ", tail = {}", list(&b.tail));
            }
            if b.radius != [0.0; 2] {
                let _ = write!(o, ", radius = {}", list(&b.radius));
            }
            if let Some([lo, hi]) = &b.limit {
                let _ = write!(o, ", limit = [{}, {}]", list(lo), list(hi));
            }
            o.push('\n');
        }
        for k in &r.iks {
            let bone = quoted(&r.bones[k.bone].name);
            let _ = write!(o, "  ik {}, bone = {bone}, solver = {:?}", quoted(&k.name), k.solver.name());
            let _ = write!(o, ", chain = {}, target = {}", k.chain, k.target);
            if let Some(p) = k.pole {
                let _ = write!(o, ", pole = {p}");
            }
            if k.blend != 1.0 {
                let _ = write!(o, ", blend = {}", number(k.blend));
            }
            if k.aim != AIM {
                let _ = write!(o, ", aim = {}", list(&k.aim));
            }
            o.push_str(if k.turn { ", turn\n" } else { "\n" });
        }
        for (node, s) in &r.skins {
            let _ = write!(o, "  weights {node}");
            place_text(o, &s.bind, true);
            match &s.weights {
                Weights::Auto { falloff } => {
                    if *falloff != FALLOFF {
                        let _ = write!(o, ", falloff = {}", number(*falloff));
                    }
                    o.push_str(if s.dual { ", dual\n" } else { "\n" });
                }
                Weights::Stored(all) => {
                    o.push_str(if s.dual { ", dual {\n" } else { " {\n" });
                    write_vertices(o, r, all);
                    o.push_str("  }\n");
                }
            }
        }
        for (name, p) in &r.poses {
            let _ = writeln!(o, "  pose {} {{", quoted(name));
            for (bone, bend) in p {
                let shifted = bend.shift != [0.0; 3];
                if bend.turn != NO_TURN || !shifted {
                    let _ = writeln!(o, "    turn {}, {}", quoted(bone), list(&bend.turn));
                }
                if shifted {
                    let _ = writeln!(o, "    move {}, {}", quoted(bone), list(&bend.shift));
                }
            }
            o.push_str("  }\n");
        }
        o.push_str("}\n");
    }
}

fn write_vertices(o: &mut String, r: &Rig, all: &[Influence]) {
    let mut at = 0;
    while at < all.len() {
        let v = &all[at];
        let count = all[at..].iter().take_while(|x| *x == v).count();
        o.push_str("    vertex ");
        let used = v.bones.iter().zip(&v.weights).filter(|(_, w)| **w > 0.0);
        for (n, (b, w)) in used.enumerate() {
            let comma = if n > 0 { ", " } else { "" };
            let _ = write!(o, "{comma}{}, {}", quoted(&r.bones[usize::from(*b)].name), number(*w));
        }
        if count > 1 {
            let _ = write!(o, ", count = {count}");
        }
        o.push('\n');
        at += count;
    }
}

impl Builder {
    pub(crate) fn add_capsules(&mut self, name: &str, shape: Capsules) -> u64 {
        let id = self.next_asset();
        self.add_mesh(StageMesh { id, name: name.into(), shape: StageShape::Capsules });
        self.stage.capsules.insert(id, shape);
        id
    }
}
