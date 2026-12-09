# The Killer speed law: Fast x Less Work

Concept by Sai Arun Kumar Katherashala, creator of Killer.

## The idea

Most languages make code faster by making each step faster. The Killer idea is that speed should
**compound**: every stage multiplies the one before it instead of adding to it.

**Hypothesis, not yet demonstrated:**

```
1x -> 5x -> 25x -> 125x -> 625x -> 3125x
```

Making each instruction faster runs into a limit quickly. Compounding needs two separate levers:

| Lever | Question it answers | What Killer does |
|---|---|---|
| **Fast** | How quickly is each piece of work done? | JIT, SIMD, slots instead of names, cheaper objects |
| **Less work** | Does the work have to be done at all? | Memoization of pure functions, the AI content cache |

Time spent = (amount of work) x (cost of each unit of work). The two levers multiply because they
act on different factors. That is the "x" in **Fast x Less Work**.

## The rule that keeps it honest

Every claim comes from a measurement in **CPU cycles**, made with `bench/run.py`, which reads
QueryProcessCycleTime on Windows and getrusage elsewhere. On a loaded machine, wall-clock time
mostly measures process start-up and scheduling, not Killer.

1. **One number per program.** A speedup belongs to the program it was measured on.
2. **Never multiply speedups from different programs.** Memo gives about 23x on `fib(40)` and
   `parallel_map` about 6x on a numeric map. That does **not** make Killer 138x faster, because they
   were measured on different programs. Compounding is real only when the levers act on the **same**
   program, and then it has to be measured on that program.
3. **Noise bands.** CPython's own runs vary 10-20% between runs on this machine. A ratio inside that
   band is "about equal", not faster or slower.
4. **No gain, no ship.** A change that does not reduce cycles is reverted, even if it reduces wall
   time. Example: the automatic parallel map, OPEN_ITEMS #93.

## The plan, and what was measured

| Step | Lever | What it does | Measured (cycles) |
|---|---|---|---|
| A1 | Fast | Objects, dicts, closures: slot `this`, fixed dispatch, scope-free calls | 1.5-1.7x faster on those benchmarks |
| A2 | Fast | AVX2/FMA vector builtins, `parallel_map` | `parallel_map` about 6x faster than Python |
| A3 | Fast | Loop variables in frame slots, cheaper `%`, `*` and text | 0.79-0.97x of the old cycles on every target |
| B1 | Less work | Purity analysis + bounded automatic memo (`@memo`, `@nomemo`, `KILLER_MEMO=0`) | `fib(40)`: 5703 -> 243 Mcyc |
| B2 | Less work | Content-hash cache for embeddings and (opt-in) completions | warm RAG run 0.46x Python's cycles |
| Phase 2-3 | Both | A memo miss uses the JIT; `map`/`filter`/`reduce`/`sorted` callbacks use the JIT | `@memo` loop function 1294 -> 573 Mcyc; callbacks 0.34-0.69x |

Memo curve (Mcyc, process total including start-up):

| n | Killer memo | Killer `KILLER_MEMO=0` | Python naive | Python `lru_cache` |
|---:|---:|---:|---:|---:|
| 30 | 275 | 323 | 724 | 370 |
| 35 | 265 | 807 | 4353 | 326 |
| 40 | 243 | 5703 | 43297 | 327 |

Without memo the cost grows exponentially; with memo it stays flat. Killer's memo **matches**
Python's `functools.lru_cache`, it does not beat it. The difference is mostly start-up.

Overall, 24 benchmark pairs against CPython 3.12:

| Group | Count |
|---|---:|
| Faster | 10 |
| About equal | 11 |
| Slower (closures 1.29x, nested_data 1.49x, obj_methods 1.63x) | 3 |

The geometric mean of the Killer/Python cycle ratios is 0.66, or 0.85 without the two algorithmic
outliers. Source: [`bench/RESULTS.md`](../bench/RESULTS.md), "Final measurement after Phase 2-3".

After that table, #91 re-measured the three slower pairs (three sets each, "#91" in RESULTS.md): nested_data
1.15-1.20x and closures 1.14-1.20x are now about equal within Python's spread; obj_methods 1.37-1.48x is still slower.
So one pair is still clearly slower: obj_methods (next: #94).

## Where compounding really happens

The hypothesis is that the ladder appears when one program uses every lever at once. Before the ladder
experiment the best measured same-program combination was memo + JIT at about 2.3x (0.44x of the
cycles); the ladder program reaches 9.55x in cycles with one passing step (see "Measured: how far the ladder goes"). The levers a program would combine:

```
less work  : memo / cache skips repeated work           (B1, B2)
fast       : what is left runs JIT-compiled            (A1, A3, Phase 2-3)
fast       : independent work runs on all cores, SIMD  (A2)
```

Measured so far:

| Combination | Result |
|---|---|
| Memo + JIT (Phase 2-3) | 0.44x of the cycles (about 2.3x faster), same program before and after. |
| AI cache + RAG pipeline (B2, Phase 2-3) | Warm run uses 0.46x of Python's cycles (about 2.2x fewer); a Killer vs Python comparison, not a before/after. |
| Auto-parallel map of pure functions | 2.14 -> 0.38 s wall time, but more cycles. Not shipped (#93). |

## Measured: how far the ladder goes

One program, every lever: [`bench/ladder.killer`](../bench/ladder.killer) (objects read through fields and
methods, a pure numeric `work` with a memo-able `parts` recursion mapped over 2000 items, 1500 `vec_search`
queries over 3000 f32 vectors), run in cumulative steps by `bench/ladder_bench.py` (release dd63f62,
8 logical CPUs, 9 alternating rounds, median; criteria fixed before the run: pass >= 5x, partial 2-5x,
fail < 2x per step). Every variant printed the same result.

| Step | cycles | verdict | wall | verdict |
|---|---:|---|---:|---|
| S0 -> S1: fast engine (IC, slots, A3; the JIT has no off switch, so it is on everywhere) | 1.21x | fail | 1.21x | fail |
| S1 -> S2: + memo | 6.75x | pass | 6.74x | pass |
| S2 -> S3: + `parallel_map` | 0.90x | fail | 1.33x | fail |
| S3 -> S4: + SIMD `vec_search` | 1.30x | fail | 1.58x | fail |
| S0 -> S4 | **9.55x** | | **17.2x** | |

The ladder stops after one rung (9.5x in cycles, 17x in wall, against 625x for four 5x steps). Each lever
alone on S0: fast engine 1.21x, memo 1.05x, `parallel_map` 0.98x cycles / 4.8x wall, SIMD 1.06x. The
levers overlap: memo needs the fast engine's parameter slots (`KILLER_NO_PARAM_SLOTS` makes `parts`
ineligible, so memo alone does nothing); `parallel_map` workers each have their own memo cache, so after
memo it adds cycles; after memo removes the dominant phase, the rest of the time is spread over phases
that each lever touches only in part. Noise was high (41-77% spread per variant, mostly a slow load
drift; per-round paired ratios are tighter). Details: [`bench/RESULTS.md`](../bench/RESULTS.md),
"Speed ladder experiment".

**Run 2, with the JIT switched off in S0** (`KILLER_NO_JIT=1`, added for this; release ee0038a, same
program, criteria and printed lines). S1-S4 and "JIT alone" ran 9 alternating rounds; S0 and the other
JIT-off variants take 6-22 minutes per run, so S0 ran twice and the other three once (a documented
deviation; their ratios are single-run ratios).

| Step | run 1 cycles | run 1 wall | run 2 cycles | verdict | run 2 wall | verdict |
|---|---:|---:|---:|---|---:|---|
| S0 -> S1: fast engine (run 2: including the JIT) | 1.21x | 1.21x | 53.8x | pass | 63.9x | pass |
| S1 -> S2: + memo | 6.75x | 6.74x | 6.12x | pass | 5.01x | pass |
| S2 -> S3: + `parallel_map` | 0.90x | 1.33x | 1.01x | fail | 1.58x | fail |
| S3 -> S4: + SIMD `vec_search` | 1.30x | 1.58x | 1.30x | fail | 1.36x | fail |
| S0 -> S4 | 9.55x | 17.2x | **433x** | | **689x** | |

The JIT was the largest lever all along: alone on S0 it is 46x in cycles (56x wall), because it runs the
`parts` recursion natively when memo is off. Counted, the ladder climbs two rungs instead of one and then
stops at the same place: `parallel_map` adds no cycle gain after memo, SIMD 1.3x. Memo alone (0.94x),
`parallel_map` alone (0.57x cycles, 2.6x wall) and SIMD alone (0.99x) are, as in run 1, no rung on S0. The
two passing rungs remove the same cost two ways (the JIT makes `parts` calls cheap, memo removes them), so
this is one program's result and not a law of 5x per lever. A memo table shared by the `parallel_map`
workers was built and measured: no cycle change on this program, not shipped. A variant program that
builds its vectors on the function JIT (`bench/ladder_vec.killer`) saves 10% of the whole program's cycles
(28% of the retrieval phase) at S4; it is a different program, so that factor is not multiplied into the
ladder. Details: [`bench/RESULTS.md`](../bench/RESULTS.md), "Speed ladder experiment, run 2".

## Next steps

1. **#91:** make the three slower benchmarks faster: field access through a per-site slot index,
   cheaper `Rc` and allocation, closures.
2. Done for one program (above): run 1 9.55x cycles / 17x wall with the JIT always on; run 2, with the JIT-off
   switch, 433x / 689x and two passing rungs (JIT, memo). What it points to next: the loop in `work`, which stays
   interpreted because `work` calls a cached function (the function JIT refuses memo targets inside a unit).
3. Keep the rule: a new lever counts only when its cycles are measured on the program it claims to speed up.
