# Contributing to Killer

Thanks for your interest in Killer! Killer is created and owned by
**Sai Arun Kumar Katherashala** ([@arunkatherashala](https://github.com/arunkatherashala)),
who directs the project and reviews every change. Contributions are welcome under that direction.

## Where the code lives

The language implementation is a single Rust crate at
`SOURCE/src/v2-rust/killer` (crate name `killer-native`). Most work happens there.

## Getting set up

```sh
cd SOURCE/src/v2-rust/killer
cargo build --release            # builds killer_super, killer_repl, kie, and more
cargo run --bin killer_super -- your_program.killer
```

You need a recent stable Rust toolchain. No external services are required to build or test.

## The quality gate (run before every PR)

A change is only merged when all of these pass locally and in CI:

```sh
cd SOURCE/src/v2-rust/killer
cargo test --tests                 # full integration + unit suite (4800+ tests)
python parity/run_parity.py        # 166 language-parity probes vs the reference
python docs/check_examples.py      # every code block in the docs runs and matches
python docs/check_links.py         # no broken relative doc links
cargo fmt --all --check            # formatting
cargo clippy --all-targets -- -D warnings                 # lints (default features)
cargo clippy --all-targets --no-default-features -- -D warnings
```

CI also runs on Linux, Windows and macOS, and a clippy pass with a newer Rust than you may have
locally — so a green local run can still surface a lint in CI. That's expected; fix and push again.

Performance-sensitive changes must be measured, not asserted: use `python bench/run.py` and report the
**CPU-cycle** numbers (see `bench/RESULTS.md`). Speedups from different programs are never multiplied,
and a change must not slow down `fib(32)` or the 5M-iteration loop.

## Style and commits

- Keep changes focused. New functionality generally goes in new files, registered the way the existing
  builtins are (a `call` fallback in `src/builtin.rs` plus the name in `BUILTINS` in `src/compiler.rs`).
- Write a clear commit message: a one-line summary, then what changed and why, then the verification you ran.
- Don't commit build artifacts, secrets, or large generated files.
- Add tests for every behavior change; put integration tests in `tests/` using the `run()` helper pattern.

## Reporting bugs and proposing features

Open an issue using the templates. For security issues, **do not** open a public issue — see
[SECURITY.md](SECURITY.md).

## Honesty

Killer values honest engineering: measure before claiming performance, say plainly when something is a
stub or unverified, and never overstate status. The docs call out what is and isn't there on purpose.
