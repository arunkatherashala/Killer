# Killer Language Improvements — from ClickNMix Studio

Killer language/runtime improvements discovered while building
ClickNMix Studio (Fruit Wars production). Per Sai's rule, Killer
language changes live in the Killer repo; Studio app code lives in
U-Aru/clicknmix-studio.

## New Killer API surface

- `hero.config(key, value)` — validated character configuration
  (body, skin_preset, crown, weapon, ...). Character = configuration
  only; geometry/materials/face/rig/animation are shared engines.
- `hero.build()` — build character from config.
- `hero.framework_walk()` — shared framework walk clip with IK foot plants.
- `hero.vfx(preset, seed, start, duration[, x, y, z])` — timeline VFX.
- `studio.vfx(preset, x, y, z, seed, start, duration)` — scene VFX.
- `studio.lod(3)` — higher-tessellation reference for silhouette checks.
- Earlier: `hero.expression(...)`, `hero.blendshape(name, weight)`,
  `hero.gaze(x, y)`, `hero.ik(...)`, `hero.state(...)`,
  `hero.bone/bind/material/pbr/visible`, `studio.also/focus/poster`,
  for-range loops, arithmetic, string building, sin/cos/abs/sqrt, lists.

## Runtime/stdlib semantics

- Config validation with clear errors (unknown key/value rejected).
- Deterministic seeded particle simulation: fixed-step 1/120s,
  frame-rate independent, sim/render state separated.
  Presets: solar_sword, void_portal, lightning, energy_shield,
  shockwave, energy_beam.
- Timeline VFX instances in MoviePlan (start/duration per frame).
- Animation state machine: idle/walk/run/jump/fall/land/attack/defend
  with validated transitions + crossfade, no pops.
- Facial blendshape channels: blink/smile/frown/brow_raise/brow_angry/
  jaw_open/cheek_raise, 8 expression presets, gaze/look-at.

## To port into real Killer VM

These semantics currently run in Studio's host runtime as Killer
runtime internals. Next: register the same native API in the real
Killer VM (embeddable VM library, module system, Vec3/Quat/Color
types, async parallel rendering, LSP autocomplete for studio.* API).

## Verified

- Studio tests 39/39 pass. Grape silhouette SSIM 0.998+ across
  5 angles production vs high tessellation. Foot planted drift
  ~0.06 u/s. Apple/Dark King 2.0: 0 degenerate/non-manifold/UV errors.

## Update: physics/camera/compositor API

- `studio.physics(g)`, `studio.debris(x,y,z,count,seed,power,start,color)`,
  `hero.cloth(wind_x, wind_z, color)` — rigid bodies, cloth cape,
  destruction debris; fixed-step 1/120s deterministic.
- `studio.lens(mm)` 24/35/50/85, `studio.aperture(...)` DOF focus,
  `studio.camera_key(...)` cinematic paths, `studio.shake(...)`.
- `studio.composite(...)` — bloom/glare/depth fog/color grade/grain.
- GGX PBR + SSS + area-light approx + env reflections in renderer.
- Tests 52/52. 10s Fruit Wars battle rendered (120 frames).
