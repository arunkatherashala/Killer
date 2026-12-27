# crates/: scene workspace

Own Cargo workspace (own `Cargo.lock`, own target dir), separate from the Killer language crate. Adding or building
these crates cannot change the Killer language gates.

- `killer-scene`: scene layer (see its README).
- `killer-scene-vm`: scene/movie DSL, a separate small interpreter, not the Killer language VM.

Origin: U-Aru kore-studio 41acf7c. See `DOCS/KILLER_SCENE_PORT.md` for the exit tests.
