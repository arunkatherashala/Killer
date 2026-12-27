# killer-scene-vm: the scene / movie DSL

A separate small interpreter that reads movie and scene description scripts (`clip`, `shot`, `stage`, rigs, parts,
sound, emitters) and produces a scene plan. It is NOT the Killer language VM (`SOURCE/src/v2-rust/killer`, about 286K
lines). The name `killer-scene-vm` means "VM for Killer-style scene scripts", nothing more. It shares no code with
`killer-native`.

Provenance: copied as is from the U-Aru repo, `kore-studio` at commit 41acf7c, crate `killer-vm` (8,638 lines of
Rust in src and tests). Changes:

- The dependency on the scene layer is `killer-core = { path = "../killer-scene", package = "killer-scene" }`. The
  rename keeps `use killer_core::...` in the source unchanged so studio commits cherry-pick as is.
- Library name is `killer_vm` (via `[lib] name`) so source and tests need no edits.
- Content paths moved inside the crate: `content/killer` (studio libraries, characters, rigs, sets, cards, fonts) and
  `content/examples` (the six legacy movie plans and more used by `tests/compat_examples.rs`). Only the path strings in
  `src/content.rs`, `src/lib.rs` tests and `tests/*.rs` changed.

Compatibility gate tests (digests): `tests/compat_examples.rs`, `tests/content.rs`, `tests/library.rs`,
`tests/moved_content.rs`, `tests/rigs.rs`, `tests/audit_capabilities.rs`.

    cd crates && cargo test -p killer-scene-vm
