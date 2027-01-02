<!-- Thanks for contributing to Killer! Keep PRs focused. -->

## What this changes

<!-- A short description of the change and why. -->

## Verification

<!-- Tick what you ran (from SOURCE/src/v2-rust/killer). All must pass before merge. -->

- [ ] `cargo test --tests` passes
- [ ] `python parity/run_parity.py` — 166/166
- [ ] `python docs/check_examples.py` and `python docs/check_links.py` pass
- [ ] `cargo fmt --all --check` clean
- [ ] `cargo clippy --all-targets -- -D warnings` clean (default + `--no-default-features`)
- [ ] Added/updated tests for the behavior change
- [ ] For perf changes: measured with `bench/run.py` (CPU cycles), no slowdown to `fib(32)` / 5M loop

## Notes

<!-- Anything reviewers should know: trade-offs, follow-ups, screenshots, etc. -->
