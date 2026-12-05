# Fuzzing killer-native

`fuzz/` is a separate [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) crate (its own
workspace; it needs `libfuzzer-sys` from crates.io). The main crate never builds it, so the offline
build and `cargo test` are unaffected.

Every target calls one entry point in `src/fuzz_targets.rs`. The deterministic, dependency-free
harness `tests/fuzz_smoke.rs` runs the same entry points in the normal test suite, so a crash found
here reproduces there and the other way round.

| target | entry point | what it decodes |
|---|---|---|
| `lexer` | `fuzz_targets::lexer` | `lexer::lex`, `lex_with_newlines` |
| `compiler` | `fuzz_targets::compiler` | the whole front end: imports, `@lang` blocks, sugar, parser, bytecode compiler (no run) |
| `json` | `fuzz_targets::json` | `json_parse` / `json_stringify` |
| `csv` | `fuzz_targets::csv` | `parse_csv`, `csv_columns`, `to_csv` |
| `http_request` | `fuzz_targets::http_request` | the server's request-head parser and the client's response parser |
| `websocket` | `fuzz_targets::websocket` | `net_sock::ws_parse_frame` over a byte stream (what `ws_recv` runs) |
| `sql` | `fuzz_targets::sql` | `sql_exec` / `sql_query` per line on an in-memory database, and the saved-file loader |
| `gguf` | `fuzz_targets::gguf` | `GgufFile::from_bytes`: header, metadata, tensor descriptors |
| `kore` | `fuzz_targets::kore` | `.kore` reader: open, every column, stats, info |
| `jwt` | `fuzz_targets::jwt` | `jwt_verify`, also with the input re-signed so the claim checks are reached |
| `polyglot` | `fuzz_targets::polyglot` | the `@lang { ... }` front-end pass and its body decoder |

`compiler` and `sql` run on a 128 MB thread (`fuzz_targets::SCRIPT_STACK`, the stack of a `spawn`
thread; scripts never run on less), every other target on libFuzzer's own thread.

## Running (Linux)

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
cd SOURCE/src/v2-rust/killer

# seed corpus: the seeds of every target, written by the smoke harness
KILLER_FUZZ_WRITE_CORPUS=fuzz/corpus cargo test --test fuzz_smoke write_seed_corpus_when_asked

cargo +nightly fuzz list
cargo +nightly fuzz run json -- -max_total_time=600
cargo +nightly fuzz run compiler -- -max_len=65536 -timeout=10 -rss_limit_mb=4096
```

Useful options after `--`: `-max_total_time=N` (seconds), `-jobs=N -workers=N` (parallel runs),
`-max_len=N`, `-timeout=N` (seconds per input; a slower input is reported as a hang),
`-rss_limit_mb=N`, `-dict=FILE`. `compiler` and `sql` reserve a 128 MB stack per input; give them
`-rss_limit_mb=4096`.

A crash is saved as `fuzz/artifacts/<target>/crash-<hash>`. Reproduce and minimize it:

```sh
cargo +nightly fuzz run json fuzz/artifacts/json/crash-<hash>
cargo +nightly fuzz tmin json fuzz/artifacts/json/crash-<hash>
cargo +nightly fuzz cmin json        # shrink the corpus
```

Then fix the root cause in the library and add a regression test with the minimized input to
`tests/fuzz_smoke.rs` (see the tests at the end of that file).

## In CI

The `fuzz` job of `.github/workflows/killer-native.yml` (ubuntu, nightly) runs on every push and
pull request that touches the crate: it installs `cargo-fuzz` (`cargo install cargo-fuzz --locked`),
writes the seed corpus as above, builds every target (`cargo +nightly fuzz build`), then runs each
target from `cargo fuzz list` for 60 seconds:

```sh
cargo +nightly fuzz run <target> -- -max_total_time=60 -timeout=10   # compiler, sql: also -rss_limit_mb=4096
```

The job is blocking (the first run, 2026-12-04, was clean on every target): a crash, hang or
out-of-memory input fails the job and the workflow (an `::error::` line names the target). Whatever libFuzzer saved
under `fuzz/artifacts/` is uploaded as the `fuzz-artifacts` artifact; download it and reproduce with
`cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>` as above. The corpus is rebuilt from
the seeds on each run (nothing is cached between runs).

## Without cargo-fuzz

```sh
cargo test --test fuzz_smoke                                  # about 300 mutations per target
KILLER_FUZZ_ITERS=100000 KILLER_FUZZ_SEED=7 KILLER_FUZZ_ONLY=json,csv cargo test --test fuzz_smoke fuzz_smoke_all -- --nocapture
KILLER_FUZZ_TRACE=/tmp/ft cargo test --test fuzz_smoke fuzz_smoke_all   # each input is written to /tmp/ft/last_<target>.bin first, to find one that aborts
```

Related harnesses: `tests/robustness.rs` (mutated Killer programs, compiled and run) and
`tests/no_panics_decoders.rs` (`.kore` through `fuzz_targets::kore`, msgpack, TOML, package archives).
