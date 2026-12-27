//! ClickNMix Studio core engine.
//!
//! Scene graph, math, procedural characters and animation clips.
//! Scripted from the owner's own language, Killer (see `studio-script`).

pub mod animation;
pub mod audio;
pub mod camera;
pub mod physics;
pub mod facial;
pub mod framework;
pub mod vfx;
pub mod math;
pub mod optics;
pub mod particles;
pub mod rig;
pub mod skeleton;
pub mod timeline;
pub mod scene;
pub mod validate;
pub mod world;

pub use animation::{capture_rest, foot_slide_metric, world_position, AnimState, Clip, StateMachine};
pub use framework::CharacterConfig;
pub use vfx::{build_vfx_node, simulate as simulate_vfx, Emitter, Particle};
pub use facial::{FacialController, MorphMesh, CHANNELS, EXPRESSIONS};
pub use math::{Mat4, Quat, Vec3};
pub use rig::{ik_pose, limb_fk, two_bone_ik, Bone, Rig, SkinBinding};
pub use validate::{validate_mesh, validate_scene, MeshReport};
pub use scene::{Camera, Color, Light, Material, Mesh, Node, Scene, Transform};
pub use camera::{handheld_offset, lens_fov_degrees, shake_offset, CameraKey, CameraPath, LENS_PRESETS};
pub use physics::{debris_at, debris_node, spawn_debris, Cloth, Constraint, RigidBody, Shape, World, FIXED_DT};
