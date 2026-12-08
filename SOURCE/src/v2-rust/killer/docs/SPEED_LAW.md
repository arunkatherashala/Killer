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

The hypothesis is that the ladder appears when one program uses every lever at once. No program has
shown this yet: the best measured same-program combination is memo + JIT at about 2.3x (0.44x of the
cycles), far from 5x per stage. The levers a program would combine:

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

## Next steps

1. **#91:** make the three slower benchmarks faster: field access through a per-site slot index,
   cheaper `Rc` and allocation, closures.
2. Measure one realistic program that uses all levers together and publish its single, honest number.
3. Keep the rule: a new lever counts only when its cycles are measured on the program it claims to speed up.
