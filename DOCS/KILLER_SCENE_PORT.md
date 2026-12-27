# Killer scene port: pre-registered exit tests

Branch: feature/killer-home-studio (from origin/main e9f0bcf). Written and committed BEFORE any change or measurement.

Goal: move the studio's scene/movie code into this repo as separate crates, without changing the Killer language
crate (SOURCE/src/v2-rust/killer) or any of its gates. The scene crates are a separate small interpreter for scene
description. They are NOT the Killer language VM.

## Exit tests (fixed; never edited after this commit)

- X1 No Killer file changes: `git diff --stat e9f0bcf..HEAD -- SOURCE .github config _TOOLS` is empty.
- X2 Killer gates equal baseline (measured on e9f0bcf before changes, recorded in the Baseline section below):
  `cargo test --tests` totals (default features), parity run_parity.py passed/total, docs/check_examples.py
  passed/failed. Gates are only re-run after the change if X1 cannot prove them unaffected; if re-run, numbers must be equal.
- X3 `cargo test` in the scene workspace (crates/): all tests pass; killer-scene test count equals the studio killer-core
  count and killer-scene-vm equals the studio killer-vm count at U-Aru kore-studio 41acf7c (counts recorded below).
- X4 Scene workspace is its own workspace (own Cargo.lock, own target dir); building it does not touch the
  killer-native build.
- X5 Studio (separate worktree, same task): 346 tests pass as at 41acf7c; compat_examples digests unchanged; the 300-frame
  battle film hashes identical; `sync_killer.sh --check` fails when a vendored file is altered and passes when equal.
- X6 No push, `main` untouched.

## Baseline (measured on e9f0bcf before the scene crates; appended after pre-registration, tests above unchanged)

- `cargo test --tests --no-fail-fast` (default features, debug): 4782 passed, 0 failed, 13 ignored (4795 counted).
- parity `run_parity.py`: 166/166 probes pass.
- `docs/check_examples.py`: 78 examples, 0 failed.
- fmt and clippy (default and --no-default-features): not run (the scene change touches no file under SOURCE; see X1).
