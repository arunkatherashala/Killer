# killer-scene

Scene graph, math, characters, rigs, animation, particles, optics, audio data and timeline model for the
ClickNMix Studio. No dependencies.

This is the scene layer only. It is NOT the Killer language and does not use `killer-native`.

Provenance: copied as is from the U-Aru repo, `kore-studio` at commit 41acf7c, crate `killer-core` (5,476 lines,
16 files). It is a separate lineage from the Killer language crate. File names are kept so later studio commits can
be cherry-picked. Only the package name changed (`killer-core` to `killer-scene`).

Build and test (own workspace, see `../Cargo.toml`):

    cd crates && cargo test -p killer-scene
