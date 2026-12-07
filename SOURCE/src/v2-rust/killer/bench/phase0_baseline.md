# Phase 0 baseline: Killer vs CPython (2026-12-06)

These are the "before" numbers for the speed plan. Later phases are measured against them:
A1 (JIT for methods / dict access / closures), A2 (SIMD vector builtins + `parallel_map`),
B1 (purity analysis + automatic memoization), B2 (disk cache for `llm_embed` / `llm` + incremental RAG).

## How it was measured

```
CARGO_TARGET_DIR=<dir> CARGO_INCREMENTAL=0 cargo build --release --offline --bin killer_super
python bench/run.py -n 11 --warmup 1 --alternate --bin <dir>/release/killer_super.exe
```

- 1 untimed warm-up run of each side, then 11 timed rounds; on odd rounds Python runs first.
  The figure is the median wall time of the 11 runs, including process start-up for both sides.
- The whole suite was run twice, back to back (pass 1 09:45-09:49, pass 2 09:49-09:53). The table
  gives the mean of the two medians and then each pass separately, so the spread is visible.
- Both sides printed identical output on every benchmark in both passes (no MISMATCH / FAIL).
- Process start-up alone: `println(1)` in Killer 0.09-0.10 s, `print(1)` in CPython 0.105 s. Benchmarks
  near 0.1 s total are start-up bound and say little about execution speed.

Machine and build:

- Windows 11 Enterprise 10.0.26100, Intel64 Family 6 Model 189 (8 logical CPUs).
- CPython 3.12.10. rustc 1.96.0. Killer release profile: opt-level 3, fat LTO, codegen-units 1.
- Commit: `bf32c70` on branch `wt-phase0` (feature/assistant-ki `ac4d9d1` plus the new benchmarks,
  the purity tests and the `--warmup` / `--alternate` options of `bench/run.py`; no `src/` changes).

Conditions: the machine was NOT quiet. No other rustc / cargo / python processes were running, but
total CPU load sat at 25-55 percent (sampled every ~37 s for 7 minutes before measuring; mostly
`svchost`, `System`, `WmiPrvSE` and VS Code, which did not settle). Waiting did not help, so the
numbers were taken under that load. Pass-to-pass differences reach 30 percent for single
benchmarks (see the two columns); treat ratio differences under about 20 percent as noise and
re-run both sides on the same machine state when comparing a later phase against this table.

## New benchmarks (Phase 0)

| Benchmark | Killer (s) | Python (s) | Killer/Python | Killer pass 1 / 2 | Python pass 1 / 2 |
|-----------|-----------:|-----------:|--------------:|------------------:|------------------:|
| recursion_pure | 0.131 | 0.308 | 0.42 | 0.142 / 0.119 | 0.300 / 0.317 |
| vector_math | 0.345 | 0.591 | 0.58 | 0.315 / 0.375 | 0.559 / 0.623 |
| parallel_work | 0.291 | 0.455 | 0.64 | 0.330 / 0.252 | 0.474 / 0.435 |
| parallel_spawn | 0.295 | 0.503 | 0.59 | 0.355 / 0.236 | 0.553 / 0.452 |
| rag_pipeline | 0.258 | 0.426 | 0.60 | 0.261 / 0.254 | 0.440 / 0.413 |
| **geometric mean** | | | **0.56** | | |

What each one does and which phase it is the baseline for:

- `recursion_pure` (B1): naive `fib(29)`, grid-path count `paths(11, 11)` (705k leaves) and
  `ack(2, 300)`. Pure functions with heavy recomputation. Killer is already ahead here because
  the numeric JIT compiles these functions; most of the Killer time is start-up.
- `vector_math` (A2): 400 vectors x 256 dims against 10 queries. Section 1 uses the `dot`,
  `cosine`, `norm` and `top_k` builtins, section 2 does the same with interpreted loops. Python is
  plain Python (no numpy; numpy would be much faster and is out of scope). Measured separately
  (11-run medians, setup subtracted): builtin section Killer about 0.07 s vs Python 0.32 s;
  loop section Killer about 0.09 s vs Python 0.12 s. Building the 100k-element input lists
  costs about as much as either section on both sides.
- `parallel_work` (A2 `parallel_map`): 8 independent integer tasks of 300k iterations each, run
  one after another.
- `parallel_spawn` (A2): the same 8 tasks with `async_spawn` / `async_await` (Python: an 8-worker
  `ThreadPoolExecutor`, GIL-bound). Output was identical in 15 out of 15 repeated runs. Killer
  gains nothing from the threads today: see "Findings".
- `rag_pipeline` (B2): 120 generated documents, `chunk_text(doc, 160, 32)` into 600 chunks,
  `count_tokens`, a hashed bag-of-words embedder (64 dims) written in the language, then 50
  queries answered by `cosine` + `top_k(scores, 3)`. Python ports `chunk_text`, `count_tokens`,
  `cosine` and `top_k` exactly. No model and no network.

## Existing suite (same runs)

| Benchmark | Killer (s) | Python (s) | Killer/Python | Killer pass 1 / 2 | Python pass 1 / 2 |
|-----------|-----------:|-----------:|--------------:|------------------:|------------------:|
| obj_methods | 0.671 | 0.283 | 2.37 | 0.684 / 0.659 | 0.282 / 0.285 |
| recursion_objects | 0.629 | 0.290 | 2.17 | 0.679 / 0.579 | 0.305 / 0.275 |
| nested_data | 0.500 | 0.258 | 1.94 | 0.534 / 0.465 | 0.268 / 0.248 |
| dict_ops | 0.617 | 0.352 | 1.75 | 0.632 / 0.603 | 0.351 / 0.354 |
| closures | 0.417 | 0.254 | 1.64 | 0.454 / 0.380 | 0.282 / 0.225 |
| list_comp | 0.443 | 0.300 | 1.47 | 0.464 / 0.422 | 0.313 / 0.288 |
| word_freq | 0.457 | 0.319 | 1.43 | 0.481 / 0.433 | 0.345 / 0.292 |
| split_join | 0.284 | 0.205 | 1.38 | 0.307 / 0.261 | 0.207 / 0.204 |
| sorted_key | 0.271 | 0.203 | 1.33 | 0.297 / 0.245 | 0.215 / 0.191 |
| try_catch | 0.210 | 0.177 | 1.19 | 0.211 / 0.210 | 0.187 / 0.168 |
| str_index | 0.131 | 0.116 | 1.12 | 0.131 / 0.131 | 0.123 / 0.110 |
| recursion_global | 0.110 | 0.102 | 1.07 | 0.109 / 0.110 | 0.102 / 0.102 |
| json_bench | 0.292 | 0.275 | 1.06 | 0.304 / 0.280 | 0.283 / 0.268 |
| str_index_long | 0.132 | 0.131 | 1.01 | 0.136 / 0.128 | 0.138 / 0.124 |
| str_index_unicode | 0.109 | 0.110 | 1.00 | 0.114 / 0.104 | 0.105 / 0.114 |
| list_ops | 0.379 | 0.481 | 0.79 | 0.409 / 0.349 | 0.498 / 0.464 |
| str_concat | 0.143 | 3.751 | 0.04 | 0.152 / 0.134 | 4.065 / 3.436 |
| **geometric mean** | | | **1.10** | | |

Geometric mean over all 22 benchmarks: 0.94. Ratio above 1 means Killer is slower.

(Superseded: these are wall-clock ratios; the current cycles-based table is "Final measurement after Phase 2-3"
in [RESULTS.md](RESULTS.md).)

The A1 targets are the top of this table: `obj_methods`, `recursion_objects`, `nested_data`,
`dict_ops` and `closures` are 1.6-2.4x slower than CPython.

## Findings

1. **`async_spawn` tasks do not get the JIT.** One task of `parallel_work` costs about 0.02 s when
   called directly but about 0.13 s when run through `async_spawn` + `async_await` (start-up
   subtracted, 7-run medians: 0.116-0.124 s vs 0.224-0.241 s). The 8 threads do run in parallel
   (8 interpreted tasks finish in about 0.15-0.25 s, not 8 x 0.13 s), but that only wins back
   what the JIT loses, so `parallel_spawn` is no faster than `parallel_work`. `parallel_map` (A2)
   should run JIT-compiled code on its workers, otherwise it cannot beat the sequential baseline.
2. The vector builtins convert every Killer array to a `Vec<f32>` (and back to f64) on every call
   (`floats()` in `src/vec_builtins.rs`), so results are f32-rounded. The benchmarks use values
   that are exact in f32 so both languages agree; A2 should keep (or document) this behaviour.
