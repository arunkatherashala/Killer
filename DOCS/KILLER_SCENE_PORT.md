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

## How to continue the Killer work elsewhere

### What is done

- Steps 0-4 of the plan: exit tests pre-registered, baseline recorded, `crates/killer-scene` (scene graph, math, characters,
  animation) and `crates/killer-scene-vm` (movie/scene DSL, separate small interpreter, library name `killer_vm`) added in their own
  workspace `crates/` (own `Cargo.lock`, own target dir). `killer-native` (SOURCE/src/v2-rust/killer) is untouched.
- Wave 2 of the studio (world, terrain, body, constraint, simulate, props, rolling_fruit and fruit_wars_collapse examples) is
  brought over from the studio `kore-studio` branch 41acf7c..7e4a455 with the same layout (killer-core -> killer-scene,
  killer-vm -> killer-scene-vm, studio `killer/` and `examples/` -> `killer-scene-vm/content/`).
- The studio vendors both crates (copy, no git dependency, because the repo is private).

### What is next (effort in days and risk are the plan's estimates, unverified)

| Step | What | Effort | Risk |
|---|---|---|---|
| 5 | Host hook in `killer-native` behind a cargo feature `host`, off by default: `pub trait Host { call(name,args); tick() }`, `run_hosted(src, host)`; about 300-600 lines in `vm.rs`, `builtin_dispatch.rs`, `lib.rs` | 3-5 | MEDIUM (touches the VM core; all Killer gates must stay equal with the feature off) |
| 6 | Prove a hosted script with `fn` in the studio, old interpreter kept for movie files | 2 | MEDIUM |
| 7 | Structs and enums (`struct` as sugar over `class`, enum as named constants) in `stmt_parser.rs` and the compiler | 4-6 | MEDIUM (parser change; add parity probes 167+, tests in `language_additions.rs`) |
| 8 | Modules and namespaces for studio libraries (`import "studio/colors"`) | 3 | LOW-MEDIUM |
| 9 | Studio uses the Killer VM for non-movie scripts | 3 | MEDIUM |
| 10 | Optional f32 mode, floor-mod switch, bool-as-number switch (so movie digests could run on the Killer VM) | 5-10 | HIGH (14 execution modes must agree; stop if any gate moves) |
| 11 | Retire the studio fork parser, only after 9-10 | 1 | MEDIUM |

Full plan: KILLER_HOME_PLAN.md (studio-plan folder, outside this repo).

### How the studio vendoring works

- In the studio repo, `kore-studio/crates/killer-scene` and `killer-scene-vm` are copies of this repo's `crates/` folders. The studio
  Cargo.toml files use `killer-core = { path = "../killer-scene", package = "killer-scene" }` (and the same for `killer-vm`), so the
  studio source keeps its `use killer_core::...` lines.
- `kore-studio/killer-scene.rev` holds the Killer commit the copy was taken from. Studio-side `killer/` and `examples/` must equal
  `crates/killer-scene-vm/content/{killer,examples}`.
- `kore-studio/scripts/sync_killer.sh sync <killer-checkout>` copies the crates from `git archive HEAD` of the checkout (committed
  content only, dirty `crates/` is refused) and records the SHA. `... check <killer-checkout>` exits 1 if the vendored copy differs
  from the recorded rev (CR ignored).
- Workflow: change the language side here, commit, run `cargo test` in `crates/`, then `sync` in the studio and run the studio
  tests. Studio work that touches these crates is applied here by diffing the studio crates between two commits and applying the
  diff with `git apply -p4 --directory=crates/killer-scene` (and `-p4 --directory=crates/killer-scene-vm`, `-p2
  --directory=crates/killer-scene-vm/content` for `killer/` and `examples/`).

### Commands to run the gates

Scene workspace (repo root, own target dir):

    cd crates && cargo test

Killer gates (CI is `.github/workflows/ci.yml`), from `SOURCE/src/v2-rust/killer`:

    cargo test --locked --tests --no-fail-fast        # about 20 min in debug
    cargo build --bin killer_super
    KILLER_BIN=<target>/debug/killer_super python parity/run_parity.py     # 166 probes
    KILLER_BIN=<target>/debug/killer_super python docs/check_examples.py   # 78 examples
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo clippy --all-targets --locked --no-default-features -- -D warnings

### Gate results after wave 2 (Killer commit before this doc commit: c412718)

- `cargo test --locked --tests --no-fail-fast`: 4782 passed, 0 failed, 13 ignored (same as the baseline).
- parity: 166/166. docs/check_examples.py: 78 examples, 0 failed.
- `cargo fmt --check`: pass. clippy `-D warnings` default features and `--no-default-features`: pass.
- Note: the test run rewrites the generated file `SOURCE/src/v2-rust/killer/docs/api.html` (shows as modified); restore it with
  `git checkout` before committing.
