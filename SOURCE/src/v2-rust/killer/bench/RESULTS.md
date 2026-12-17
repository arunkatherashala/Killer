# Non-numeric benchmarks: Killer vs CPython

> **Superseded.** The wall-clock tables and geometric means in this file are history; the current numbers are
> the cycles-based table in "Final measurement after Phase 2-3" at the end.

Run with `python bench/run.py` (median wall time, includes process start-up; both sides must print
identical output). Windows 11, CPython 3.12, Killer release build (LTO). The machine was shared with
other builds during measurement, so absolute seconds are inflated and noisy: read the ratios, and
treat differences under about 15% as noise.

Ratio = Killer time / Python time (above 1 means Killer is slower). The ratio table below was measured
before "Round 2"; Round 2 (further down) only has CPU-time before/after numbers, because the machine was
too loaded for wall-clock ratios. No new ratio table has been measured since, so none is quoted elsewhere.

| Benchmark | Before (ratio) | After (ratio) | What it does |
|-----------|---------------:|--------------:|--------------|
| closures | 20.3 | 4.4 | 1.3M closure calls (captured variables) |
| recursion_objects | 9.4 | 2.5 | build and walk a 131k-node object tree recursively |
| list_comp | 8.1 | 6.6 | four list comprehensions over 200k-500k items (top level) |
| obj_methods | 4.7 | 4.0 | 1.1M method calls on objects, 100k object creations |
| str_index | 3.8 | 4.8 (noise; see below) | `s[i]`, `s[i:i+3]`, `for ch in s` over a 20k string |
| nested_data | 3.6 | 3.8 | 100k list-of-dict rows: build, traverse, group |
| split_join | 2.1 | 1.4 | split / join / replace / upper on a 2 MB string |
| dict_ops | 2.1 | 2.0 | 200k string-key and int-key inserts, lookups, deletes |
| try_catch | 1.9 | 1.4 | 300k try/catch iterations, 10% throwing |
| json_bench | 1.3 | 1.6 | stringify + parse + stringify of 30k records |
| word_freq | 1.2 | 1.4 | 400k dict counts |
| list_ops | 1.0 | 1.0 | 500k append / index / pop / sorted |
| sorted_key | 0.9 | 1.2 | sorted() with a key lambda, 150k items |
| str_concat | 0.04 | 0.07 | `s = s + x` in loops (Killer much faster: CPython's `t = t + a + b` is quadratic) |
| **geometric mean** | **2.14** | **1.81** | |

CPU-time (not wall) comparison of the same two binaries, which is less sensitive to load
(seconds, before -> after): closures 4.9 -> 1.4, recursion_objects 3.9 -> 0.8, obj_methods 1.5 -> 1.0,
list_comp 2.5 -> 2.0, try_catch 0.36 -> 0.20, str_index 0.75 -> 0.69, others within noise.
The ratio columns above come from separate wall-clock runs and so moved by more than the CPU numbers
for the benchmarks that did not change (json_bench, word_freq, sorted_key): that spread is the noise
floor, not a regression.

Numeric JIT is unaffected: `fib(32)` 0.109 s -> 0.094 s, 5M-iteration top-level loop 0.59 s -> 0.55 s
(CPU time, before -> after).

## Where Killer is faster
(Superseded: from the first wall-clock table; see "Final measurement after Phase 2-3".)
String building by repeated concatenation, large `sorted`/list operations (level), word counting.

## Where Killer is still slower (largest first)
(Superseded: from the first wall-clock table; see "Final measurement after Phase 2-3".)
1. **List comprehensions (about 6x when measured; partly addressed in Round 2: -19% CPU).** Before Round 2 comprehensions compiled to an inline loop whose temporaries are
   named variables (`Load`/`Store` by name through the scope chain), not frame slots, about 17
   instructions per element. The fix is in the compiler (allocate slots for the temporaries, or emit a
   dedicated iteration instruction); `compile_list_comprehension` only has `&CompileContext`.
2. **String indexing (about 4x).** `s[i]` no longer copies the string, but the loop still pays a
   byte scan to confirm an ASCII prefix and `len(s)` scans the whole string (`is_ascii`) each time,
   so very long strings are still O(n) per index/len. A cached ASCII flag or a rope/byte-string
   representation would fix it. Non-ASCII strings use the O(n) `chars().nth` path.
3. **Objects and methods (about 4x when measured; partly addressed in Round 2: -18% CPU).** Before Round 2 each call created a scope `HashMap` with `String`
   keys (`this`, `arg0`) and a locals `Vec`; field writes `this.x = v` push a `ConstStr` clone.
   Next steps: pool scope maps, use `Cow<'static, str>` keys for synthetic names, and give
   `ObjectInstance.fields` the FNV hasher (it uses SipHash).
4. **Nested data / dicts (2-4x).** `r["k"]` clones the value out of the dict; row construction
   allocates one `String` per key literal.
5. **JSON (1.6x), try/catch (1.4x), split/join (1.4x).** Close to parity; no hot spot found.

## Optimizations applied (commit f2bfada)
| Change | Measured effect |
|--------|-----------------|
| Calls bind args off the stack and build the implicit `args` array only if the program mentions `args` | closures, recursion_objects (with the next item), plain call about 10% |
| Closure captures iterated and written back in place (no `Vec`/`String` allocation per call) | closures 3.5x less CPU |
| `Store(name)`: history only when `LoadHistory` exists, no reactive scan without live vars, in-place update, no telemetry | recursion_objects, list_comp ~20% |
| `IndexWrite` without redundant `store_var`; method inline cache; cached `init` lookup | recursion_objects 4.8x less CPU (3.9 -> 0.8 s), obj_methods ~30% |
| `s[i]`/`len(s)` on a string slot without copying the string | str_index ~8% at 20k chars; asymptotic win for long strings |

## Round 2 (non-numeric gaps, commits 7372b95, cfcc2c1, 121fc7f)

The machine was heavily loaded (a release build took 115 minutes), so wall-clock ratios were
meaningless. These numbers are **CPU seconds (kernel+user, best of 3) of the same benchmark with the
previous binary and the new one**, which is the only comparison that held up under load.

| Benchmark | CPU before (s) | CPU after (s) | Change | What did it |
|-----------|---------------:|--------------:|-------:|-------------|
| list_comp | 1.50 | 1.22 | -19% | comprehension iterator/index/result in frame slots, `ForNext` (7372b95) |
| nested_data | 0.67 | 0.52 | -22% | literal-key dict read without cloning the key (`ConstStr`+`IndexRead` peephole) (121fc7f) |
| obj_methods | 0.50 | 0.41 | -18% | pooled scope tables per call, FNV hasher for object fields (121fc7f) |
| recursion_objects | 0.69 | 0.44 | -36% | same two changes |
| str_index | 0.34 | 0.30 | -12% | `for ch in s` splits into characters once (121fc7f) |
| closures | 1.19 | 1.09 | -8% | scope-table pool |
| json_bench | 0.36 | 0.38 | noise | parse/stringify fast paths (cfcc2c1): no measurable win at this size |
| dict_ops | 0.42 | 0.42 | noise | number keys without `String` (121fc7f): no measurable win |
| word_freq | 0.28 | 0.33 | noise | untouched |

Numeric JIT unchanged: `fib(32)` 0.062 s -> 0.047 s; 5M-iteration `while` loop 0.23-0.28 s before and
0.27-0.30 s after (the spread between repeated runs of the same binary is as large as the difference).
`cargo test --tests` and the 166 parity probes pass.

Still slower than CPython (see the table at the top for ratios under a quiet machine): list
comprehensions (the loop body still goes through `CallBuiltin("push")` and a named loop variable
`StoreLocal`), method calls (one `HashMap` insert with a `String` key per `this`/`argN` binding),
string indexing (not changed: caching an ASCII flag needs a change to `Value::Str`, a plain `String`
used in thousands of places; a cache keyed by pointer/length would be unsound when a string is freed
and another with the same length lands at the same address), dict reads that clone string values,
JSON, and try/catch.

## Bug found while writing the benchmarks (since fixed)
Status: both items below were re-checked on the current tree and work (`5 in d` with a numeric key,
`if !(k in d) { ... }`). The original report follows.

`k in some_dict` with a numeric `k` raises `contains() expects string, array, dict or set`
(string keys work), and `if !(x in d) { ... }` is a parse error ("condition must be followed by `{`").
`nested_data` therefore uses string keys and `if k in groups { ... } else { ... }`.

The optimizations were kept in a single commit because they share VM state fields; they are
independent in effect.

## Round 3: long strings and global reads in deep recursion (release, in-script `system_time_ms`, ms)

Wall time of a process start-up on this loaded machine is about 5 s, so these use the in-script
clock; base = tip bd2ec31, after = this branch; two runs each.

| Benchmark | Base | After | What |
|-----------|-----:|------:|------|
| recursion_global | 1556 / 1563 | 18 / 14 | depth 20000, reads a global at each level (was quadratic; scope lookup now stops at the call frame, then the global scope) |
| str_index_unicode | 383 / 397 | 200 / 263 | `s[i]` and `len(s)` per iteration over 53249 chars, one accented char first |
| str_index_long | 1847 / 1654 | 1659 / 1594 | same over 212992 ASCII chars (not improved, see below) |
| fib(32) | 51-129 | 46-56 | unchanged (noise) |
| 5M-iteration loop | 641-822 | 672-827 | unchanged (noise) |

Remaining limit: `len(s)` is one memory-speed pass over the string (about 4.5 us for 212 KB) and `s[i]`
scans the prefix `s[..=i]` for non-ASCII bytes, so a loop that does both per iteration over a 200k
ASCII string is still O(n^2) with a small constant (about 1.6 s). Making it O(1) needs a cached
ASCII flag / char-offset table inside the value, i.e. changing `Value::Str(String)` to a newtype:
about 1500 `Value::Str` construction/match sites across src/ and tests/, not done here. Strings are
no longer copied on load for `len(s)` / `s[i]` (named, parameter, global and slot strings), and
non-ASCII `s[i]`, `len`, `slice` and `charAt` use a vectorised lead-byte scan instead of decoding.

## Round 3 (branch perf-round3: closures, list_comp, nested_data, objects)

CPU seconds (kernel+user via GetProcessTimes, best of 3, same machine, includes about 0.03 s
process start-up), baseline = 514fab5 release build, after = this branch.

| Benchmark | CPU before (s) | CPU after (s) | Change |
|-----------|---------------:|--------------:|-------:|
| closures | 0.656 | 0.375 | -43% |
| list_comp | 0.938 | 0.266 | -72% |
| nested_data | 0.641 | 0.344 | -46% |
| obj_methods | 0.453 | 0.375 | -17% |
| recursion_objects | 0.438 | 0.375 | -14% |
| dict_ops | 0.453 | 0.391 | noise |
| list_ops | 0.234 | 0.188 | noise |
| str_index / try_catch / sorted_key / split_join | 0.078 / 0.109 / 0.141 / 0.203 | 0.062 / 0.094 / 0.109 / 0.156 | noise |
| fib(32) / 5M-iteration loop | 0.047 / 0.484 | 0.031 / 0.516 | unchanged |

Wall ratio Killer/Python on the same machine after the first three changes (n=3): closures 3.5,
obj_methods 3.1, nested_data 2.4, dict_ops 2.3, recursion_objects 2.2, list_comp 1.9, split_join 1.8.

What changed:
1. **`BuildArray` allocated ~18 KB per array literal** (biggest win: list_comp, nested_data). It took a buffer
   from the VM's `ValueBufferPool` (256 `Value` slots), moved it into the new array and never returned it.
   It now splits the elements off the value stack with exact capacity. Building 200k `[i, i*i]` pairs:
   664 ms -> 83 ms.
2. **GC trigger scales with live arrays.** `gc_collect` walks every live array, and it ran every 50,000
   allocations, so building N nested lists was quadratic. The next collection now waits for
   `max(50_000, live arrays)` further allocations (amortised O(1)); cycles are still collected, only later.
3. **`push(list, v)` fast path** in `CallBuiltinId(4, 2)`: the value is moved in, and the result is not built
   when a `Pop` follows (comprehension bodies).
4. **Closures/calls:** `Value::Function.params` is `Rc<[String]>` (loading a function value used to clone a
   `Vec<String>`: two allocations), and scope tables recycle their key strings (`key_pool`) instead of
   allocating a `String` for every `arg0` / captured name / `this` per call.

Checked and not hot: the `format!("{other:?}").contains("args")` scan and the optimizer structures built in
`run()` execute once per program run (about 0.03 s total start-up), not per instruction.

Not done / rejected: field writes still push a `ConstStr` key (an allocation per `this.x = v`); removing it
needs a new instruction in bytecode.rs (outside the allowed files). Comprehension variables are still named
(`Load("i")`), turning them into slots needs the compiler to rewrite every body reference. The remaining
per-call cost in closures/methods is hashing and dispatch (about 15 ns per instruction), which needs frame
slots for call parameters to improve.

## Round 4 (branch wt-speed4: non-numeric VM paths, honest account)

CPU seconds (kernel+user via GetProcessTimes, median of 5-9 alternating runs, includes about 0.03 s start-up).
The machine was shared with other cargo builds, so the noise floor was about +-10%; a change was kept only
when it showed more than 10% and all tests passed. Before = tip 2b0926e, after = this branch.

| Benchmark | CPU before (s) | CPU after (s) | Verdict |
|-----------|---------------:|--------------:|---------|
| nested_data | 0.375 / 0.438 | 0.328 / 0.359 | -12% / -18% (two runs), kept |
| 300k `{"a": i, "b": 2}` literals | 0.156 / 0.203 | 0.125 / 0.172 | -15..-20%, kept |
| closures | 0.438 | 0.406 | noise |
| list_comp | 0.312 | 0.312 | unchanged |
| obj_methods | 0.453 | 0.469 | noise |
| recursion_objects | 0.703 | 0.703 | unchanged |
| dict_ops | 0.422 | 0.453 | noise (large dicts: same hash-index path as before) |
| fib(32) / 5M-iteration loop | 0.062 / 0.609 | 0.062 / 0.594 | unchanged (JIT untouched) |

Kept: **small dictionaries have no hash index** (`ordered_map.rs`). Up to 8 entries the map is a vector scanned
linearly; the index (and the second copy of every key it held) is built when the ninth key arrives. A 4-key
dictionary literal used to allocate an index table plus four extra key strings.

Tried and reverted (no gain above the noise floor, so not kept):
- A word-at-a-time (Fx-style) hasher in place of FNV-1a for scope/object/dict-index maps: closures, obj_methods
  and recursion_objects unchanged.
- One hash probe instead of two in `lookup_mut` (needed an `unsafe` raw pointer): unchanged.
- `NewObjectN` skipping the `classes` probe when `init_cache` hits: unchanged.
- Scopes as a linear-scan vector for up to 8 names (`VarMap`, no hashing for call frames): 4 closure/method
  micro-benchmarks and closures/obj_methods all within +-5%.

Finding: a sampling profile of a method-call loop put under 2% of the time in malloc/memcmp/memcpy/clone and
spread the rest evenly over the roughly 400 KB `run_loop_inner` function, so the remaining cost of closures,
list comprehensions and method calls is per-instruction dispatch (about 70 ns for the loop skeleton plus a
store, 5-15 ns per instruction), not allocation or name hashing. Further gains need fewer instructions per
operation (fused `Load; GetField` / `Load; ConstStr; IndexRead`, frame slots for call parameters), which
needs new instructions in bytecode.rs; not done here.

## Strings (branch wt-str)

CPU time (kernel+user via GetProcessTimes, median of 5 alternating runs, release build, noisy Windows box).
Benchmarks are scratch scripts over an 852,000-character string (`"a..z"` doubled 15 times); idx_* do 200,000 / 20,000 indexes.

| Case | before (s) | after (s) | verdict |
|---|---|---|---|
| `s[i]` non-ASCII string (1 leading `é`), `i < 20000`, 20k iterations | 0.781 | 0.125 | kept (6.2x): non-negative index no longer runs `char_len` (a full scan) before `char_at` |
| `s[i]` ASCII string, `i < 200000` | 0.703 | 0.672 | unchanged (already a prefix `is_ascii` scan at ~30 GB/s) |
| `s[i*40]` on non-ASCII string (expression index, not fused) | 2.875 | 2.234 | side effect of the same change; dominated by the clone below |

Measured but not changed (baseline CPU, same string): `s[i*4]` ASCII, 200k iterations 15.8 s; `len(s)` 200k times 6.9 s;
slicing 300 x 50k chars 0.27 s; find 0.14 s; split 0.25 s; join 0.30 s; upper+lower 0.16 s; replace 0.17 s; `in` 0.17 s;
`s < u` 1000 times 0.70 s; 100k `x = x + "ab"` 0.13 s; 100k f-strings 0.23 s. Process start-up and building the string are about 0.1 s of each.

What the profile says:

1. `s[i]`/`len(s)` on a plain variable are fused (`fused_str_op`) and borrow the string: the ASCII case is O(i)
   per index at memory speed (3.5 us at i = 100k), `len` is O(n) (about 30 us at 852k chars). That is still O(n^2)
   over a 1M-character loop.
2. Any other shape (`s[i*4]`, `s < u`, passing `s` to a function, `s == t`) executes `Load`, which **clones the whole
   string**: 79 us per index at 852k chars. This, not the character scan, is the dominant cost for long strings.
3. The builtin string functions (find, split, join, upper, replace, `in`, concat, format) show no O(n^2) behaviour and
   nothing measuring more than 10% to gain at this size.

Not done, with reason: caching an ASCII flag / char count / offset index needs the metadata stored with the string.
`Value::Str(String)` is constructed or matched at 1481 sites in 90 files (vm.rs, builtin.rs, nova.rs, ...), so a
`Value::Str(KStr)` (or `Rc<str>` plus cached flag, which would also remove the Load clone of point 2) is a mechanical but
repo-wide change that would conflict with the concurrent VM/bytecode work. A cache keyed by (pointer, length) outside the
value was rejected: a freed string and a new one with different content can share both, so it is unsound.


## Round 5 (branch wt-fuse: fewer instructions per operation)

CPU seconds (kernel+user via GetProcessTimes, median of 9 alternating runs, quiet machine, includes about
0.03 s start-up). base = tip f352154 release build, new = this branch. "no shortcuts" is the same binary run
with `KILLER_NO_FUSION=1` (compiles without any of the changes below).

| Benchmark | base | new | no shortcuts (same binary) | Change vs base |
|-----------|-----:|----:|---------------------------:|---------------:|
| obj_methods | 0.500 | 0.422 | 0.500 | -16% (kept) |
| recursion_objects | 0.453 | 0.422 | 0.469 | -7% |
| closures | 0.438 | 0.422 | 0.453 | -4% (below the 10% bar) |
| list_comp | 0.344 | 0.344 | 0.328 | none |
| nested_data | 0.344 | 0.344 | 0.375 | none |
| dict_ops | 0.469 | 0.453 | 0.484 | noise |
| try_catch | 0.125 | 0.094 | 0.125 | noise (one 15 ms tick) |
| fib(32) | 0.062 | 0.062 | 0.062 | unchanged |
| 5M-iteration while loop | 0.438 | 0.453 | | unchanged |

Micro-benchmarks, 2M iterations of a loop body (same alternating protocol): empty `for` body 0.266 -> 0.141 (-47%),
`s = s + i` 0.422 -> 0.297 (-30%), a call `s = f(s)` 0.641 -> 0.484 (-25%), a method call 0.625 -> 0.500 (-20%).
The headline benchmarks gain much less because their time is in the call path itself, not in the loop skeleton.

What was done:
1. **Blocks that bind no names have no runtime scope.** A loop/`if` body made only of instructions that cannot create
   or inspect a name in the innermost scope (slots, loads, arithmetic, calls, field reads, `return`/`break`/`continue`,
   ...) no longer executes `EnterScope`/`ExitScope` (a scope table was popped from a pool, pushed, drained and pushed back
   on every iteration). The compiler turns the pair and the `ExitScope`s that `break`/`continue`/`return` emit for that
   block into `Nop`; the optimizer deletes `Nop` with the usual address remap. Blocks with `let`, named stores, `for`,
   `try`, closures, debugger hooks keep their scope. Bodies of `while` loops are excluded on purpose: the loop-native
   recognizers in jit_x86 depend on the exact instruction layout (without the exclusion a hot accumulator loop past 2^53
   was recognized and printed garbage; caught by tests/python_gap.rs).
2. **`for x in range(a)` / `range(a, b)` counts instead of building the array** (`RangeInit` in front of the unchanged
   builtin sequence; `ForNext` counts through two `Integer` slots). Only for integral arguments within the builtin's size
   limit and memory cap; everything else (floats, errors, huge ranges, a script-defined `range`) runs the old path and
   gives the old error. `range(2M)` alone cost 0.095 s of allocation. The function JIT treats `RangeInit` as a no-op, so
   numeric functions compile exactly as before.
3. **Look-ahead shortcuts** `LoadField`/`LoadSlotField` (`x.f` = Load, GetField, CallMethodDynamic) and
   `LoadIndexStr`/`LoadSlotIndexStr` (`d["k"]`). They replace the first instruction only and leave the originals in place, so
   jumps and error paths are unchanged. Effect (same binary, `KILLER_X_NOLOOK` on/off): obj_methods 0.453 -> 0.422 (-7%),
   nested_data within noise, so below the bar on their own; kept because they are small and obj_methods is the one target
   that passes with them (-16% in total).

Tests: tests/fusion_diff.rs runs 13 programs (break/continue/return in nested scope-less blocks, closures over loop
variables, `let`, try/catch in loops, generators, runtime error lines, range shapes incl. floats, negatives, huge, script
`range`, objects/methods) twice, normally and with `KILLER_NO_FUSION=1`, and requires identical output (the
"at instruction N" number is masked: it legitimately differs).

Not done (measured to be the next cost, not attempted): a profile (sampling RIP + line table, release build with
line tables) of `closures` shows about 25% in hash probes for `argN`/captured names, 15-20% in scope-table moves and
drains, 6% in the capture write-back at `Ret`. Removing that needs parameter and capture slots in the call frame (a
change to every place that reads `argN` by name: captures, generators, debugger, nested calls), and the list-comprehension
loop variable in a frame slot (`for` fast path duplicated for a slot target, and the comprehension variable then no longer
leaks into the enclosing scope as it does today). Neither was started.

## Round 6 (branch wt-slots: call parameters in frame slots)

CPU seconds (kernel+user via GetProcessTimes, median of 9 alternating runs, release build, loaded shared box so the
noise floor is about +-10%). base = tip 0703376, new = this branch. Design: docs/call_frames.md.

| Benchmark | base | new | Change |
|-----------|-----:|----:|-------:|
| closures | 0.406 | 0.344 | -15% (kept) |
| recursion_objects | 0.469 | 0.406 | -13% (kept) |
| obj_methods | 0.438 | 0.438 | none |
| list_comp | 0.344 | 0.328 | noise |
| calls (1M numeric calls + loop fn, JIT) | 0.203 | 0.203 | unchanged |
| fib(38) | 0.578 | 0.531 | unchanged (JIT still compiles it) |
| 5M-iteration while loop | 0.578 | 0.578 | unchanged |

What was done: the text compiler gives parameter i of a function the frame slot i (`LoadSlot`/`StoreSlot`/
`IndexWriteSlot`), local slots start after the parameters; callers fill those slots (`bind_call_args`,
`bind_args_owned`) instead of inserting `argN` into a hash map; locals frames are recycled (`frame_pool`). The function
JIT reads `LoadSlot(i < arity)` as argument i and rejects stores to parameter slots (as it rejected `Store("argN")`).
`killer debug locals` and the DAP adapter recover the names from the declaration. `KILLER_NO_PARAM_SLOTS=1` switches the
compiler back to the named scheme; tests/slots_diff.rs runs 13 programs both ways (recursion, mutual recursion,
closures sharing state, closures in loops, defaults/rest, methods/this/super, generators, spawn/await, errors and
finally, arity mismatch, higher-order calls, deep recursion, eval, hot accumulator loops).

Not done (analysis only, no measurement): captured variables are still copied into the call scope by name and written
back at `Ret`. Making read-only captures skip the write-back, or giving captured by-value variables slots after the
parameters (needs an ordered `Captures`), is the remaining cost in `closures` (about 2.9x Python on a quiet run of
`bench/run.py -n 1`). The list-comprehension loop variable was left alone (it would change leaking behaviour).
Each release build took about an hour on the loaded machine, so only this one step was measured.

## Round 7 (branch wt-cap: closure captures)

CPU seconds (kernel+user via GetProcessTimes, median of 9-15 alternating runs, release build, 4-minute builds on a
quiet box, noise floor about +-8%). base = f7c1b4f (= Round 6 code), "ro" = commit 1 only, "slots" = commit 1+2.
Design notes: docs/call_frames.md ("Captured variables").

| Benchmark | base | ro (step 1) | slots (step 1+2) | Change vs base |
|-----------|-----:|------------:|-----------------:|---------------:|
| closures | 0.359 | 0.297 / 0.281 | 0.266 / 0.250 | -26% to -30% (kept) |
| list_comp | 0.297 | 0.312 | 0.312 | noise (code path untouched) |
| obj_methods | 0.391 | 0.406 | 0.391 | noise |
| recursion_objects | 0.406 | | 0.328 | -19% in one 9-run set (not reproduced separately; treat as noise) |
| nested_data | 0.344 | | 0.359 | noise |
| fib(32) | 0.062 | | 0.047 | unchanged (JIT untouched) |
| 5M-iteration while loop | 0.531 | | 0.516 | unchanged |

Same-binary switches (15 alternating runs of `closures`): all on 0.250, `KILLER_NO_CAP_SLOTS=1` 0.297, `KILLER_NO_RO_CAPTURES=1`
0.344. Wall ratio from `bench/run.py -n 3` on the new binary (loaded box, includes start-up): closures 2.13x
Python, list_comp 2.11x, nested_data 1.80x, obj_methods 2.63x, geometric mean 1.52; no output mismatches.

Step 1 (commit 9bc9dd1): a closure whose body provably never assigns a captured name skips the write-back at `Ret`
and the `closure_frames` bookkeeping. The proof is a conservative text scan of the body
(`closure_scan::captures_readonly`: any assignment whose left side mentions the name, `for` targets, `catch`/`with`/`del`/
`let`/`fn`/`class` lines that mention it, `eval`/`exec`/`debug`/`locals`/`globals`/`vars`/`yield`, also inside nested
closures and one-line blocks). The compiler marks the `ConstFunc` with `@ro`; the flag lives in `Captures`.
Step 2 (commit 9e1ce95): `Captures` became an ordered list, and the by-value captures of a read-only closure live in frame
slots `arity..arity+n` (compiled to `LoadSlot`, copied in after `bind_call_args`), so a call no longer inserts them into
the scope hash map nor drains them at return. Only 3 call sites bind captures (dynamic call, field call, `call_value_nested`).

Tests: tests/capture_diff.rs runs 21 programs three ways (default, `KILLER_NO_CAP_SLOTS=1`, `KILLER_NO_RO_CAPTURES=1`) and
requires identical output: shared counters, closures in loops/dicts/lists, 3-level nesting, recursion through a captured
function, decorators, generators, spawned tasks, try/finally and error line numbers, `eval`, comprehension forms and
comprehension-variable visibility (it leaks when the name is new and does not clobber an existing slot variable: kept exactly),
`+=`/`++`/destructuring/catch rebinding of captures (these stay on the old write-back path), captured collections, defaults,
methods, `map`/`sorted` callbacks, hot loops. Full suite: 3808 passed, 0 failed (was about 3787 + 21 new);
parity 166/166; thread_safety and concurrency_stress rerun 3 times, all passing.

Not done, with reason:
* List comprehension loop variable in a frame slot (item B). Today every element stores the variable by name and the
  name stays in the scope afterwards (the leak), also when the element expression throws part-way (the catch handler can
  see it). A slot variable would need an extra "leak at the end" instruction that cannot reproduce the throw-midway case
  exactly, and lambdas inside the comprehension capture the variable by name. Observable behaviour would change, so it was
  left alone. Gain would be at most the two hash probes per element (about 2 of 4 per iteration).
* Item C (method path, dict iteration, string building, `sorted` key, `map/filter`): no sampling profile is possible on this
  box (everything is inside one 400 KB `run_loop_inner`), and `obj_methods` already goes through the method inline cache;
  nothing was attempted without a measured target.

Residual risks: `killer debug locals` and the DAP adapter no longer list the slot-bound captures of a read-only closure by
name (they show as unnamed slots after the parameters; the names still resolve in `eval` of the closure only when they are
not slot-bound, and `eval`/`debug` in a body disables the optimisation anyway); the text scan is conservative but textual:
a future statement form that writes a variable without matching one of the patterns would be a miscompile (the
`KILLER_NO_RO_CAPTURES` switch exists to bisect such a report).

## Round 8 (branch wt-str2: shared strings, `KStr`)

Release `killer_super`, old = 87b3ec0, new = this branch. Wall and CPU seconds (kernel+user, GetProcessTimes), median of 9
runs alternating old/new after a warm-up (this machine runs the first heavy run of a process about 2x faster than later
ones, so absolute numbers move between sets; compare within a row). Includes process start-up.

| Benchmark | old wall | new wall | old CPU | new CPU | Change (wall) |
|-----------|---------:|---------:|--------:|--------:|--------------:|
| str_index_long (212,992 ASCII chars, `s[i]` + `len(s)` per step) | 1.596 | 0.206 | 1.312 | 0.078 | -87% |
| str_index | 0.372 | 0.240 | 0.125 | 0.094 | -35% |
| str_index_unicode | 0.373 | 0.318 | 0.156 | 0.109 | -15% |
| split_join | 0.328 | 0.304 | 0.234 | 0.234 | noise |
| word_freq | 0.627 | 0.586 | 0.469 | 0.422 | -7% (noise level) |
| dict_ops | 0.831 | 0.785 | 0.609 | 0.625 | noise |
| json_bench | 0.256 | 0.264 | 0.203 | 0.203 | noise |
| sorted_key | 0.377 | 0.370 | 0.234 | 0.234 | noise |
| nested_data | 0.668 | 0.764 | 0.500 | 0.516 | noise (15-run re-check: 0.720 -> 0.675) |
| str_concat | 0.217 | 0.231 | 0.094 | 0.109 | noise (15-run re-check: 0.148 -> 0.137) |
| fib(32) | 0.202 | 0.189 | 0.094 | 0.078 | unchanged (JIT untouched) |
| 5M-iteration while loop | 0.863 | 0.836 | 0.641 | 0.656 | unchanged |

What changed: `Value::Str(KStr)`. A first version (every string in an `Arc<{String, chars}>`) made string creation two
allocations and cost split_join +35% CPU (0.266 -> 0.359); storing strings of up to 22 bytes inline in the handle removed
that. `len(s)` reads the cached count, `s[i]` on an ASCII string is a byte read, `s[a:b]` slices bytes; the remaining
O(n) case is indexing a non-ASCII string (block-skipping scan, as before).

## Round 9 (branch wt-perf2: closures, comprehensions, dict keys, non-ASCII index)

Release `killer_super`, base = 4d98736, new = 9ac829b. Wall and CPU seconds (kernel+user, GetProcessTimes), median of 15
runs alternating base/new after one warm-up run each, quiet machine, includes process start-up. CPU time has a 15.6 ms
tick, so single-tick differences on short benchmarks are noise. `8x` rows run the whole benchmark 8 times in one process
(less start-up noise); `uni_long` indexes every character of a 212,993-character string whose first character is `Ã©`;
`dict_keys` iterates a 2,000-key dict 200 times and builds 200k 4-key dict literals.

| Benchmark | base wall | new wall | base CPU | new CPU | Change (CPU) |
|-----------|----------:|---------:|---------:|--------:|-------------:|
| closures | 0.332 | 0.260 | 0.281 | 0.234 | -17% |
| closures 8x | 2.337 | 1.887 | 2.125 | 1.750 | -18% |
| list_comp | 0.272 | 0.264 | 0.250 | 0.234 | noise |
| list_comp 8x | 2.741 | 2.768 | 2.328 | 2.328 | unchanged |
| nested_data | 0.343 | 0.303 | 0.297 | 0.266 | -10% |
| nested_data 8x | 2.786 | 2.529 | 2.391 | 2.141 | -10% |
| dict_ops | 0.540 | 0.421 | 0.391 | 0.344 | -12% |
| dict_keys | 0.463 | 0.379 | 0.391 | 0.312 | -20% |
| uni_long (non-ASCII `s[i]`) | 0.461 | 0.098 | 0.406 | 0.062 | -85% |
| str_index_unicode | 0.063 | 0.036 | 0.047 | 0.016 | -2 ticks |
| obj_methods / recursion_objects / word_freq / split_join | | | 0.375 / 0.391 / 0.234 / 0.141 | 0.359 / 0.359 / 0.219 / 0.125 | noise |
| str_index / str_index_long / str_concat / ASCII `s[i]` over 212,992 chars | | | 0.047 / 0.047 / 0.031 / 0.062 | 0.047 / 0.031 / 0.047 / 0.078 | noise (1 tick) |
| fib(32) | 0.096 | 0.098 | 0.062 | 0.062 | unchanged |
| 5M-iteration while loop | 0.521 | 0.484 | 0.484 | 0.438 | unchanged |

Killer/Python on the same quiet machine (`bench/run.py -n 5`, new binary): obj_methods 2.57, closures 2.15,
recursion_objects 1.86, list_comp 1.75, word_freq 1.63, dict_ops 1.51, nested_data 1.51, try_catch 1.31,
split_join 1.26, sorted_key 1.24, str_index 1.14, str_index_long 0.98, recursion_global 0.96, list_ops 0.95,
str_index_unicode 0.94, json_bench 0.82, str_concat 0.03; geometric mean 1.08. No output mismatches.

Profile first: a sampling profiler (thread RIP via SuspendThread/GetThreadContext, resolved with dbghelp against a
`debug = "line-tables-only"` release build, inline frames included) on 8x versions of the three benchmarks:
* closures: about 12% in the `Vec` drain/extend that moved call arguments into the callee frame, 10% in recycling the
  call scope table (draining an empty hash table still walks its control bytes), the rest spread over dispatch
  (`LoadSlot`, `CallDynamic`, `Ret`).
* list_comp: about 11% growing the result `Vec`s, 9% in `ForNext`, 10% in the cycle collector (half of it SipHash in its
  address index), the rest dispatch.
* nested_data: about 15% in the cycle collector, 7% linear key search of small dicts, string formatting for `str(i)`,
  and one `String` allocation per key of every dict literal.

Kept:
1. **Call arguments are moved into the frame one by one** instead of `frame.extend(stack.drain(..))`, and an empty call
   scope is not drained when it is recycled: closures -17% CPU (the 8x run -18%).
2. **Dictionary keys are `KStr`** (`OrderedMap` entries and its index): a key of up to 22 bytes lives inline, longer ones
   are shared, so dict literals (`BuildDict` keeps the literal's `KStr`), `d[k] = v` with a new key (`set_k`), `for k in d`
   and `keys(d)` (`keys_k`) no longer allocate a `String` per key, and the index's second copy of each key is a
   reference-count increment. The old `String` API stays (`insert` takes anything `Into<KStr>`, `keys()`/`iter()` still
   return `String`s for the other callers). dict_ops -12%, dict_keys -20%, part of nested_data.
3. **The cycle collector's address -> node map uses a one-multiply hasher** instead of SipHash: part of nested_data -10%.
4. **Non-ASCII `s[i]` and slices use a checkpoint table**: for a heap string, the first index past character 256 builds
   (once, O(n)) a table of the byte offset of every 32nd character, cached in the string's `Arc` (`OnceLock`, so shared
   and thread-safe); a lookup scans at most 32 characters. Appending in place (sole owner) extends the table instead of
   dropping it, so `s = s + x` loops stay incremental. ASCII strings never build it (`is_ascii` is O(1)). uni_long 6.5x
   faster; ASCII indexing unchanged.

Tried and dropped (no win above noise):
* `ForNext` pushing the element straight onto the stack when the body starts with `Load(var)` (or
  `LoadSlot(result); Load(var)` in a comprehension), skipping one name lookup and one or two dispatches per element while
  still storing the variable by name (so visibility stays exactly as before): 2-5% on list_comp 8x over 21 runs.
  Removed in 9ac829b; its regression test (`tests/for_loops.rs`, loop bodies that read the loop variable first) stays.
* Object field names as `KStr` (`ObjectInstance.fields`): obj_methods / recursion_objects within noise; not committed.

Not done, with reason: the comprehension loop variable is still a named binding. Giving it a slot changes what is
visible after the comprehension and to functions called from its body (a top-level comprehension variable is a global
that a called function can read), so it was left alone; the measured upper bound of avoiding one lookup per element is
the 2-5% above. The rest of list_comp is result-list growth and dispatch.

Tests: 4277 passed, 0 failed (full `cargo test --lib --tests`); `kstr::tests::checkpoint_index_matches_scan` (index,
offset and slice against the plain scan for 1-4 byte characters, incremental append, shared copy-on-write) and
`for_loops::loop_body_reading_the_loop_variable_first`; parity 166/166; builds with `tls-rustls,jwt-pubkey`.

## Round 10 (branch wt-unwind2: the cost of `panic = "unwind"` in the interpreter loop, #61)

The release profile keeps `panic = "unwind"` (panics are caught at the VM boundaries and become Killer errors, see
`src/panic_guard.rs`). Measured against the same source built with `CARGO_PROFILE_RELEASE_PANIC=abort`, the
interpreter paid 10-19% for it on a top-level loop over globals (`s = s + i; i = i + 1` while `i < N`), within noise
on JIT code and a few percent inside a function.

Cause, from the release assembly of `run_loop_inner` (`cargo rustc --release -- --emit asm`, fat LTO, both panic
modes): under unwind, `Vec::push` keeps its value alive across the reallocation call, so it has a cleanup funclet
(MSVC SEH), and LLVM stopped inlining it into the 19 KB-frame dispatch function: 183 out-of-line calls to
`Vec::push_mut` and 46 to `VirtualMachine::pop_value`, against 0 and 9 in the abort build. Every push in every arm
became a call with its own frame, the 48-byte `Value` going through memory. The binary operators also popped both
operands into owned `Value`s and dropped them at the end of the arm (77 out-of-line `drop_in_place<[Value; 2]>`
calls under unwind, inlined under abort).

Changes (all in `src/vm.rs`, no behaviour change):
1. `push_fast` (`ValueStack`) for the operand stack in `run_loop_inner`: a capacity check, a cold out-of-line grow,
   then a direct write; `pop_value` is `#[inline(always)]` with a cold `stack_underflow()` error.
2. The grow function is `extern "C"`, so LLVM treats the call as `nounwind` and no push site needs a landing pad.
   Without this, step 1 alone doubled `run_loop_inner` (55,791 -> 123,083 asm lines, 811 drop calls in cleanup
   blocks) and made the abort build about 5% slower. `reserve` cannot unwind here in practice (out of memory already
   aborts; a capacity above `isize::MAX` bytes cannot be reached first).
3. Number-number fast paths for `Add`, `Sub` and `Lt` (`number_binop`: replace the two top values in place, no owned
   operands, no drop glue), `JumpIfFalse` on a `Bool` tests the top in place, `Load` copies a number without calling
   `Value::clone`, and `Store` moved its rarely used parts (history for `LoadHistory`, recomputing live variables)
   into `#[inline(never)]` methods, recording history before the pop so no popped value is held across a call.

Release `killer`, base = c523f50, new = this round. CPU seconds (kernel+user, GetProcessTimes), median of 12 runs
(8 for the 50M loop), the four binaries round-robin with the order rotated each round, quiet machine, includes
process start-up. CPU time has a 15.6 ms tick, so loopfn and fib differences are a tick or two (noise).
`loop` = 50M iterations of the top-level loop above, `loop10m` = 10M, `loopfn` = the same 50M loop inside a function
(slots, so the JIT takes it), `fib` = fib(36) (JIT).

| Benchmark | base abort | base unwind | unwind/abort | new abort | new unwind | unwind/abort | new vs base (unwind) |
|-----------|-----------:|------------:|-------------:|----------:|-----------:|-------------:|---------------------:|
| loop | 6.320 | 7.289 | +15.3% | 5.398 | 5.625 | +4.2% | -22.8% |
| loop10m | 1.281 | 1.477 | +15.3% | 1.125 | 1.141 | +1.4% | -22.7% |
| loopfn | 0.250 | 0.273 | noise | 0.266 | 0.250 | noise | noise |
| fib(36) | 0.211 | 0.203 | noise | 0.219 | 0.203 | noise | unchanged |

Steps on loop10m (same method, 6 binaries round-robin): base +10.3%, steps 1+3 without 2 +11.3% (both modes about
15% faster), all three +3.5%. On a loaded machine, step 1 alone measured +4.3% but with the abort build 5% slower
than base (the code growth above), which is why step 2 is needed.

`bench/*.killer`, base unwind vs new unwind, CPU median of 11 alternating runs (41 for the short ones that looked
off): no slowdown. list_comp -6%, list_ops -7%, obj_methods -8%, recursion_objects -4%, word_freq -6%; closures,
dict_ops, json_bench, nested_data, sorted_key, split_join, str_concat, str_index*, recursion_global unchanged (same
tick count). try_catch read one tick higher at its normal size (0.094 -> 0.109 s CPU, wall -1.7%); at 10x the
iterations it is 11.6% faster (0.672 -> 0.594 s CPU).

Tests: 4285 passed, 0 failed (full `cargo test --lib --tests`); parity 166/166.

## Cross-language comparison (bench/xlang, release f4ef025, 2026-12-06)

Same nine programs in Killer, Python 3.12.10, Ruby 3.3.11 (no YJIT in this build), Java (OpenJDK 21.0.3) and Rust
1.96 (`-C opt-level=3`); all five print identical output. Whole-process wall seconds (startup included: about
0.05 s for Rust and 0.15 s for the JVM on this Windows machine), median of 9 alternating runs on a quiet machine.
Java and Rust use a string builder for str_concat. Reproduce with `python bench/xlang/run.py` (see its header).

| benchmark | Killer | Python | Ruby | Java | Rust |
|---|---:|---:|---:|---:|---:|
| fib | 0.089 | 0.135 | 0.378 | 0.189 | 0.079 |
| closures | 0.310 | 0.197 | 0.424 | 0.255 | 0.194 |
| dict_ops | 0.442 | 0.245 | 0.573 | 0.311 | 0.189 |
| obj_methods | 0.486 | 0.164 | 0.359 | 0.195 | 0.053 |
| str_concat | 0.089 | 2.261 | 10.180 | 0.230 | 0.054 |
| sorted_key | 0.152 | 0.129 | 0.820 | 0.251 | 0.052 |
| word_freq | 0.281 | 0.211 | 0.531 | 0.264 | 0.100 |
| nested_data | 0.393 | 0.206 | 0.438 | 0.290 | 0.146 |
| list_comp | 0.360 | 0.219 | 0.423 | 0.269 | 0.068 |

Geometric mean of time relative to Python (lower is faster): Killer  1.01, Python  1.00, Ruby    2.76, Java    1.02, Rust    0.37.

Killer is level with Python overall and with Java on these short programs (where JVM startup dominates); it wins
fib (JIT) and str_concat, and is behind Python on obj_methods (about 3x), dict_ops, nested_data, list_comp and
closures (1.6-1.9x). Ruby without YJIT is about 2.8x slower than Python; Rust is about 2.7x faster than Python
here and far more on long-running work.


## Phase 0 baseline (2026-12-06)

(Superseded: the geometric means below are wall-clock; see "Final measurement after Phase 2-3".)

Before/after reference for the speed plan (A1 JIT for objects/dicts/closures, A2 SIMD vector builtins
and parallel_map, B1 automatic memoization, B2 embedding cache and incremental RAG). Five new
benchmarks (recursion_pure, vector_math, parallel_work, parallel_spawn, rag_pipeline) plus the
existing suite, measured with `python bench/run.py -n 11 --warmup 1 --alternate` (median of 11,
warm-up, alternating order), two full passes under 25-55 percent background CPU load. Geometric
mean Killer/Python: 0.56 on the new benchmarks, 1.10 on the existing ones, 0.94 overall.
Full table, conditions and findings (async_spawn tasks run without the JIT): see
[phase0_baseline.md](phase0_baseline.md).
## A2: SIMD vector builtins, parallel_map, JIT on task threads (2026-12-06)

(Superseded: the Killer/Python geometric mean in this section is wall-clock; see "Final measurement after Phase 2-3".)

Old = release build of 488323b, new = branch wt-simd (same flags: opt-level 3, fat LTO, cgu 1).
Machine heavily loaded during these runs (absolute times about 1.5-2x the Phase 0 table);
compare the ratios, not the seconds. Medians of 11 runs after 1 warm-up, alternating order.

bench/run.py (Killer vs CPython), same session, old binary then new binary:

| Benchmark | Killer old (s) | Killer new (s) | Python (s) | new Killer/Python |
|-----------|---------------:|---------------:|-----------:|------------------:|
| vector_math | 0.425 | 0.327 | 0.76 | 0.43 |
| parallel_work (sequential) | 0.424 | 0.356 | 0.59-0.63 | 0.61 |
| parallel_spawn (async_spawn) | 0.357 | 0.200 | 0.64-0.71 | 0.31 |
| parallel_map (new) | - | 0.197 | 1.215 | 0.16 |

- parallel_map.py uses concurrent.futures.ProcessPoolExecutor (worker processes; their start-up
  is included). Killer parallel_map vs Killer sequential parallel_work: 0.197 vs 0.356 s with
  about 0.10 s of process start-up in both, so the work itself runs about 3x faster on 8 threads.
- Section timings inside vector_math (system_time_ms, 5 runs): builtin section 61-71 ms old,
  10-16 ms new; the interpreted-loop section is unchanged (67-87 ms, one outlier).
- Micro-benchmarks (one process, loop overhead included): dot of two 256-element vectors
  7.5 us -> 0.9 us per call; dot of two 1M-element vectors 70 ms -> 12 ms; top_k(1M scores, 10)
  120 ms -> 23 ms. The old cost was almost all argument conversion (copy of the Value array,
  Vec<f32>, Vec<f64>); the arithmetic is well under 5 percent of the new cost.
- One async_spawn task of 3M iterations: 1.07 s old (interpreted), 0.24 s new = a direct call.

No-slowdown check, old vs new binary directly (python, 11 alternating runs each, two passes for
the ones that moved): fib(30) 0.181 / 0.183 s, 10M for-loop 1.305 / 1.271 s, 10M while-loop
1.158 / 1.065 s. Existing suite: every benchmark printed identical output; ratios new/old
ranged 0.77-1.34 in pass 1 and the outliers (dict_ops 1.21, list_comp 1.23, nested_data 1.34,
str_index_unicode 1.22) came back at 1.06, 1.10, 1.01 and 0.81 in pass 2, i.e. noise. None of
those benchmarks call the changed code paths.

## A1: objects, methods, dicts and closures (2026-12-06)

Release `killer_super`, old = f2e020d (feature/assistant-ki before A1), new = branch wt-objjit (commits listed
below). Wall seconds including process start-up (about 0.09-0.12 s: `println(1)` row), median of 9 runs alternating
old/new after one warm-up run of each, `--run`. The machine carried 25-55 percent background load throughout and
the absolute numbers moved by up to 50 percent between sets (a full test suite or a build ran in parallel at times),
so compare within a row; rows marked * were re-run with 15-21 rounds because the first set was within noise or
looked like a regression.

How the time was found (profile first):
* an rdtsc-per-instruction histogram (temporary, removed) gave instruction counts and cost per instruction kind
  and per instruction index;
* a sampling profiler (thread RIP of the busiest thread via SuspendThread/GetThreadContext, resolved with dbghelp
  inline frames against a `debug = "line-tables-only"` release build) gave the hot source lines; the profiler and
  the histogram patch stayed outside the repository;
* micro-benchmarks for single operations (1M of `f()`, `c.m()`, `c.rd()`, `c.wr()`, `g()` closure, `x = c.n`,
  `c.n = 3`, `new C()`), which showed for example that a JIT-compiled `f()` cost 210 ns per call (more than an
  interpreted one) and `new C()` 1.2 us.

Findings per target (old binary):
* obj_methods: 13 dispatched instructions per `c.inc()`; the expensive ones were the field write
  `IndexWrite("this")` (load `this` by name, setter check, a new `String` key), `CallMethodDynamic` (inline-cache
  hash, `this` inserted into a fresh call scope) and `Ret` (scope drained and recycled); every `this.x` hashed
  `this` and the field name. Sampling: dispatch about 50 percent, call-scope push/pop 10 percent.
* recursion_objects: `n == null` on an object probed `__eq__` through `find_method_in_class`, which allocated a
  visited set and two key strings and hashed with SipHash on every probe: about 28 percent of the run. Each
  `new Node(..)` made 5-6 allocations (class-name string, field hash table, one string per field name); field reads
  12 percent; cycle collector 11 percent.
* nested_data: the cycle collector about 30 percent (address map over every container, three scans of each), then
  dict literals, `str(i)` formatting, small-dict scans.
* dict_ops: `OrderedMap::find` 27 percent (hash index holding a second copy of every key: three dependent cache
  misses per lookup on a 200k-key dict), insert/remove 12 percent, `delete` dispatched by name (1700 ticks per
  call), `str(i)` through the formatter.
* closures: per call `CallDynamic` + `Ret` about 900 ticks; scope push/pop 7 percent; closures never reached the
  function JIT (only static `Call` did).

Commits, each measured against the previous one (wall, median of 9-15 alternating runs, same binary pair):

| Commit | Change | Effect |
|--------|--------|--------|
| f64aeb7 | method lookup answers "not defined" from the method-name set | recursion_objects -22%; others unchanged |
| d2aeeb2 | object fields as `KStr`-keyed `FieldMap`, inline class name | recursion_objects -13%, obj_methods -5% |
| 1e6043f | `this` in a frame slot | obj_methods -13% |
| 34371c4 | GC: leaf containers left out of the graph | recursion_objects -12%, obj_methods -9% (build running in parallel: noisy) |
| 7be9516 | dict index: compact 4-byte open addressing | dict_ops -16%, word_freq -12% |
| 7c86aea | in-place index writes, IC receiver pop, inlined scope push/pop, `str(n)` / `delete`, FnJit hit path | obj_methods -13%, dict_ops -11% |
| 4d6da1d | closures / function values through the function JIT | closures -12% |
| 32e9644 | GC: edges recorded once | nested_data -8%, recursion_objects -3% |
| 429b321 | calls without a call scope for scope-free bodies | obj_methods -11%, closures -7% |
| 4ae8249 | GC survivors from the first pass, single-scan field write, rustfmt | recursion_objects -5%, others within noise |
| 257da91 | `sorted(list, key)` with number keys sorts (f64, position) pairs | keyed sort of 150k numbers 135-165 ms -> 75-95 ms (in-script) |

Tried and reverted (no gain above noise, 15-run sets within +-3%): a per-instruction flag table so the field
shortcuts skip the method-name hash, the method inline cache as a table indexed by instruction instead of a hash
map, and fusing `ConstNull; Ret` (implicit `return null`) into one dispatch.

Final old (f2e020d) / new (257da91), 9 alternating rounds after a warm-up, wall and CPU (kernel+user,
GetProcessTimes; 15.6 ms tick) medians, under the background load described above:

| Benchmark | old wall | new wall | new/old | old CPU | new CPU | new/old |
|-----------|---------:|---------:|--------:|--------:|--------:|--------:|
| obj_methods | 0.648 | 0.468 | 0.72 | 0.516 | 0.359 | 0.70 |
| recursion_objects | 0.582 | 0.353 | 0.61 | 0.547 | 0.344 | 0.63 |
| nested_data | 0.495 | 0.445 | 0.90 | 0.438 | 0.391 | 0.89 |
| dict_ops | 0.793 | 0.682 | 0.86 | 0.516 | 0.453 | 0.88 |
| closures | 0.481 | 0.436 | 0.91 | 0.344 | 0.312 | 0.91 |
| list_comp | 0.448 | 0.428 | 0.96 | 0.375 | 0.375 | 1.00 |
| word_freq | 0.441 | 0.422 | 0.96 | 0.391 | 0.375 | 0.96 |
| sorted_key * | 0.271 | 0.274 | 1.01 | 0.203 | 0.219 | 1.08 (one tick) |
| parallel_work * | 0.300 | 0.282 | 0.94 | 0.266 | 0.234 | 0.88 |
| rag_pipeline * | 0.187 | 0.211 | 1.13 | 0.172 | 0.156 | 0.91 |
| json_bench * | 0.262 | 0.274 | 1.05 | 0.234 | 0.219 | 0.93 |
| parallel_map | 0.150 | 0.164 | 1.09 | 0.266 | 0.250 | 0.94 |
| vector_math | 0.240 | 0.234 | 0.98 | 0.219 | 0.188 | 0.86 |
| fib(30) | 0.154 | 0.155 | 1.01 | 0.094 | 0.094 | 1.00 |
| 10M `for` loop (`s = s + i`) | 0.917 | 0.935 | 1.02 | 0.781 | 0.766 | 0.98 |
| 10M `while` loop | 0.734 | 0.736 | 1.00 | 0.641 | 0.625 | 0.98 |
| `println(1)` (start-up) | 0.100 | 0.094 | 0.94 | 0.094 | 0.078 | 0.83 |

The other suite benchmarks (list_ops, recursion_global, recursion_pure, split_join, str_*, try_catch,
parallel_spawn) were within 0.89-1.09 in a 9-round wall-time set and printed identical output; none of them runs
the changed paths heavily. Rows marked * showed 1.16-1.45 in single wall-time sets while a build or the test
suite ran; the CPU-time set above and 15-21 round reruns put them within noise. `sorted_key` showed 1.17-1.21
reproducibly in wall time on one program shape and 0.5 on others with the same sort (a second `sorted` call or a
`map` before it): the difference also appears with `KILLER_NO_IC=1`, so it is not one of the fast paths; it looks
like code layout of the interpreter loop. Keyed sorts themselves are faster (257da91).

Earlier, quieter sets (same binaries, 11-15 rounds): obj_methods 0.61-0.66, recursion_objects 0.56-0.65,
dict_ops 0.71-0.80, closures 0.82-0.87, nested_data 0.88-0.93 (new/old wall).

With start-up subtracted (CPU minus the `println(1)` row), the targets went from 0.422 / 0.453 / 0.344 / 0.422 /
0.250 s to 0.281 / 0.266 / 0.313 / 0.375 / 0.234 s: obj_methods 1.5x, recursion_objects 1.7x, nested_data 1.1x,
dict_ops 1.1x, closures 1.1x in this loaded set (1.2-1.4x for dict_ops and closures in the quieter sets). The 2-3x
target was reached by none of them.

Killer/Python on the new binary (`bench/run.py -n 9 --warmup 1 --alternate`, same loaded machine; phase 0 values
in parentheses): obj_methods 1.71 (2.37), recursion_objects 1.18 (2.17), nested_data 1.44 (1.94), dict_ops 1.29
(1.75), closures 1.61 (1.64), list_comp 1.69 (1.47), word_freq 1.29 (1.43); geometric mean over the 23 benchmarks
with a Python twin 0.79. Every benchmark printed the same output as Python.

What is left (measured, not done): the remaining time in these benchmarks is spread over instruction dispatch in
the interpreter loop (the hottest single line in obj_methods is the first instruction after a call, about 12
percent of samples), the named `for` loop variable at top level (a hash store per iteration), object and dict
allocation plus the cycle collector (still 10-13 percent in recursion_objects / nested_data), and `Value` clones and
drops. Bigger steps would be a register-style or superinstruction-heavy loop, slots for top-level loop variables
(changes what functions called from the loop can see), or method bodies in the function JIT (needs field access
from native code).

Gates: `cargo test --lib --tests --no-fail-fast` 4378 passed, 0 failed, 13 ignored (4359 before plus the new
tests); purity_memo 22 passed / 2 ignored; parity 166/166 (debug build); `docs/check_examples.py` 77 examples,
0 failed; `docs/check_links.py` 0 broken; `cargo fmt --check`; `cargo clippy --all-targets --locked -- -D warnings`
with default features and with `--no-default-features`.

## sorted_key after A1 rechecked (#87, 2026-12-06)

Fresh release builds of a226359 (old, before A1) and 119f084 (new), `--run`, alternating old/new, 1 warm-up each,
medians; CPU from GetProcessTimes (15.6 ms ticks) and process cycles from QueryProcessCycleTime. 0-3 other
cargo/rustc processes running.

| program | rounds | wall old / new (ms) | CPU old / new (ms) | Mcycles old / new |
|---|---|---|---|---|
| sorted_key | 25 | 254 / 247 (0.97) | 156 / 125 | 508 / 462 (0.91) |
| sorted_key | 21 | 251 / 249 (0.99) | 156 / 141 | 497 / 447 (0.90) |
| sorted_key | 21 | 349 / 284 (0.81) | 125 / 125 | 462 / 410 (0.89) |
| sorted_key | 31 | 265 / 250 (0.94) | 141 / 125 | 466 / 404 (0.87) |
| sorted_key, KILLER_NO_IC=1 | 21 | 310 / 276 (0.89) | 156 / 125 | 498 / 438 (0.88) |
| + second sorted() call | 31 | 398 / 394 (0.99) | 234 / 203 | 777 / 663 (0.85) |
| + map() before the sort | 31 | 335 / 333 (0.99) | 203 / 172 | 646 / 577 (0.89) |
| println(1) | 31 | 214 / 190 | 31 / 47 | 144 / 143 (1.00) |

In-script `time_ms()`: list build 25-30 ms both, keyed sort 70-97 ms old -> 54-66 ms new. With start-up
subtracted, the sorted_key work went from about 320-360 to 260-300 Mcycles (about 15-19% less). The earlier
1.17-1.21 wall reading (above) is not reproducible: start-up alone varies 0.1-1.4 s wall at about 0.05 s CPU on
this machine, so whole-process wall sets of a 0.1 s program are dominated by launch noise. No code change; #87 closed.


## Round B1: automatic memoization of pure functions (speed plan B1)

Release builds on Windows x86-64, old = 119f084 (before B1), new = this branch. Every config alternated per
round (old / new / new with KILLER_MEMO=0, reversed every other round), one warm-up run each, median of 9.
Machine had 25-55% background load and process launch costs 0.1-1.4 s of wall time (#87), so the
conclusions use the child's CPU cycles (QueryProcessCycleTime); wall and CPU are shown for reference.
Gcyc = 10^9 cycles.

memo_recursion (fib(32), paths(12,12), parts(60,60); naive code on both sides):

| run                     | wall s | CPU s | Gcyc  |
|-------------------------|--------|-------|-------|
| Killer old              | 0.199  | 0.172 | 0.578 |
| Killer new (memo on)    | 0.098  | 0.062 | 0.197 |
| Killer new, KILLER_MEMO=0 | 0.226 | 0.188 | 0.577 |
| Python naive            | 1.085  | 0.875 | 3.039 |
| Python functools.lru_cache | 0.063 | 0.047 | 0.183 |

The old binary was already fast here because the function JIT runs these numeric recursions natively; with
the cache the work becomes linear and what is left is mostly process start-up (0.197 Gcyc, of which start-up
is ~0.15). fib(35) (b_fib35.killer): old 0.649 Gcyc, new 0.182, KILLER_MEMO=0 0.627 (3.6x fewer cycles).
lru_cache is the fair manual Python equivalent; Killer without any annotation is at the same level.

No-slowdown set (Gcyc, old / new / new KILLER_MEMO=0): fib(30) 0.259 / 0.218 / 0.252; 10M loop
1.436 / 1.404 / 1.412; vector_math 0.391 / 0.400 / 0.386; parallel_map 0.545 / 0.475 / 0.626;
obj_methods 0.803 / 0.836 / 0.821; closures 0.684 / 0.676 / 0.670. Whole bench suite (22 pairs) all within
+-5% of old in cycles, every output identical across the three configs: dict_ops 0.923 / 0.903 / 0.934,
json_bench 0.467 / 0.452 / 0.468, list_comp 0.775 / 0.792 / 0.779, list_ops 0.692 / 0.684 / 0.691,
nested_data 0.889 / 0.840 / 0.860, parallel_spawn 0.508 / 0.465 / 0.464, parallel_work 0.448 / 0.442 / 0.458,
rag_pipeline 0.282 / 0.289 / 0.301, recursion_global 0.198 / 0.183 / 0.186, recursion_objects 0.758 / 0.766 /
0.771, recursion_pure 0.171 / 0.135 / 0.174, sorted_key 0.386 / 0.389 / 0.380, split_join 0.467 / 0.471 /
0.466, str_concat 0.203 / 0.197 / 0.206, str_index 0.235 / 0.220 / 0.231, str_index_long 0.205 / 0.204 /
0.211, str_index_unicode 0.160 / 0.179 / 0.177, try_catch 0.306 / 0.307 / 0.300, word_freq 0.720 / 0.747 / 0.736.

Per-call overhead on calls that are not cached: a program with no cached function pays one length test per
static call and one bit test per return. 3M calls of `inc(x)` (JIT): 1.162 / 1.128 / 1.091 Gcyc; 1.5M
interpreted calls `tag(s, n)`: 0.695 / 0.714 / 0.703 (within noise, ~0). In a program that also has a cached
function every other static call does one hash probe of `Program::memo`: the same 1.5M calls next to a
cached `fib` measured 0.684 / 0.719 / 0.699 Gcyc, i.e. at most ~20 cycles per call (+5%, at the noise level).


## A3: loop variables in slots, cheaper numbers and text (speed plan A3, 2026-12-07)

Release `killer_super`, old = 9572a12 (feature/assistant-ki after B1), new = branch wt-a3. Every number is the
child's CPU cycles (QueryProcessCycleTime, Mcyc = 10^6 cycles) including process start-up (`println(1)`:
about 140 Mcyc), old and new alternating per round, one warm-up run each, median of 9-15 rounds; min shown where
the medians were noisy. The machine carried heavy background load (other builds and agents) throughout; repeat
sets of the same binary pair moved by up to +-6%, so only differences beyond that are claimed.

Cycle re-measurement before any change (`bench/run.py -n 9 --warmup 1 --alternate`, old binary, Killer/Python
cycles): obj_methods 1.58, nested_data 1.58, list_comp 1.50, dict_ops 1.36, closures 1.30, recursion_objects
1.28, split_join 1.26, word_freq 1.25, sorted_key 1.15, str_index 1.15, try_catch 1.06; every other benchmark
was already below 1 (geometric mean over the 24 pairs 0.71). Start-up is not the problem: `killer_super
--version` costs 139 Mcyc, `python -c pass` 169 Mcyc.

How the time was found (profile first):
* a temporary rdtsc-per-dispatch histogram (per instruction kind and per instruction index, behind an
  environment variable; never committed) on the release build;
* the bytecode of every target (`killer --explain-purity file --bytecode`) to count dispatches per source-level
  operation;
* micro-programs (3M `c.inc()`, 10M top-level `for`, an `exit(0)` variant of nested_data to measure teardown).

Findings (old binary):
* every top-level `for` stored its variable by name per iteration (`StoreLocal` / `ForNext` -> hash store) and
  every read in the body was a hash probe (`Load`); names also blocked the K-string and `slot op const` fusions
  (`"key" + str(i)` stayed 4 dispatches). Comprehension variables likewise (list_comp: `Load` 16% and `ForNext`
  12% of the loop).
* `%` on numbers called `fmod` (about 100 cycles per `Mod` in nested_data / word_freq) and passed object, text
  and big-integer checks before the number case; `*` too.
* `text + text` went through `format!` (heap `String`, then copied into an inline `KStr`); the K-string fusions
  allocated a `String` for short results; `BuildDict(4)` cost about 2000 cycles (pairs popped one by one, the
  entry vector grown 0-1-2-4).
* obj_methods: 12 dispatches per `c.inc()`; `CallMethodDynamic` (IC hit) about 125 cycles, `IndexWriteSlot`
  (`this.n = ..`) 110, each `this.x` read 80, `Ret` 65 (profiler cycles, about 40 of them profiler overhead).
* teardown (freeing 100k dicts at exit) is about 100 Mcyc of nested_data's 880; not changed (destructors of
  sockets, files and transactions must still run).

Commits, each measured against the previous one (Mcyc new/old, median / min, 11 rounds):

| Commit | Change | Effect |
|--------|--------|--------|
| 3459c07 | top-level loop and comprehension variables in frame slots (`ForNextSlot`) | dict_ops 0.79 / 0.80, nested_data 0.94 / 0.95, list_comp 0.94 / 0.96; rest within noise |
| 6e64a3a | integer `floor_mod`, number `%` / `*` first, `KStr::concat`, K-strings on the stack, dict literals | word_freq 0.85 / 0.86, split_join 0.91 / 0.93, list_comp 0.93 / 0.95; rest within noise |
| 4eb41e0 | `LoadSlotConstOp` (`slot op number` in one dispatch) | list_comp 0.92 / 0.97, word_freq 0.99 / 0.87, dict_ops 0.98 / 0.94; rest within noise |

Tried and reverted: small straight-line methods run without a call frame (an inline executor from the method
inline cache and `new C(..)`, materializing the frame at the first slow case). It ran (dispatches per `c.inc()`
12 -> 5) but cost 1.02-1.06x the cycles of the ordinary call (obj_methods, 3M `c.inc()`): the work inside the
instructions (field lookups through `RefCell` / `FieldMap`, `Value` clones and drops) dominates, not the frame.

Final old (9572a12) / new (4eb41e0), whole suite plus the no-slowdown set, 9 alternating rounds:

| program | old Mcyc | new Mcyc | new/old | old min | new min | min ratio |
|---------|---------:|---------:|--------:|--------:|--------:|----------:|
| closures | 723.9 | 698.3 | 0.965 | 650.2 | 646.4 | 0.994 |
| dict_ops | 883.6 | 693.3 | 0.785 | 841.3 | 649.4 | 0.772 |
| json_bench | 454.0 | 451.0 | 0.993 | 432.7 | 422.7 | 0.977 |
| list_comp | 760.5 | 643.4 | 0.846 | 746.2 | 634.9 | 0.851 |
| list_ops | 727.0 | 659.9 | 0.908 | 666.8 | 606.5 | 0.909 |
| memo_recursion | 163.9 | 165.7 | 1.011 | 139.9 | 141.8 | 1.014 |
| nested_data | 851.6 | 766.1 | 0.900 | 830.4 | 750.6 | 0.904 |
| obj_methods | 841.5 | 798.1 | 0.948 | 779.5 | 782.5 | 1.004 |
| parallel_map | 578.6 | 569.3 | 0.984 | 508.3 | 498.0 | 0.980 |
| parallel_spawn | 773.2 | 853.3 | 1.104 | 565.6 | 560.4 | 0.991 |
| parallel_work | 428.7 | 470.0 | 1.096 | 415.7 | 417.2 | 1.004 |
| rag_pipeline | 293.5 | 282.7 | 0.963 | 278.6 | 258.8 | 0.929 |
| recursion_global | 204.7 | 197.7 | 0.966 | 157.2 | 161.1 | 1.025 |
| recursion_objects | 756.8 | 724.1 | 0.957 | 720.3 | 699.2 | 0.971 |
| recursion_pure | 183.6 | 172.4 | 0.939 | 138.0 | 140.6 | 1.019 |
| sorted_key | 492.6 | 446.8 | 0.907 | 457.3 | 429.4 | 0.939 |
| split_join | 490.9 | 427.8 | 0.872 | 448.9 | 398.5 | 0.888 |
| str_concat | 252.8 | 216.5 | 0.856 | 207.9 | 198.4 | 0.954 |
| str_index | 261.3 | 212.9 | 0.815 | 225.3 | 179.0 | 0.795 |
| str_index_long | 198.8 | 197.1 | 0.991 | 195.2 | 192.0 | 0.983 |
| str_index_unicode | 175.7 | 166.5 | 0.947 | 157.3 | 151.5 | 0.963 |
| try_catch | 337.3 | 302.4 | 0.896 | 300.8 | 276.4 | 0.919 |
| vector_math | 424.9 | 407.7 | 0.960 | 398.0 | 373.0 | 0.937 |
| word_freq | 708.1 | 583.4 | 0.824 | 682.5 | 548.5 | 0.804 |
| fib(30) (fib30.killer) | 182.3 | 192.1 | 1.053 | 161.7 | 168.6 | 1.042 |
| 10M top-level for (s = s + i) | 1629.1 | 1443.1 | 0.886 | 1575.4 | 1401.2 | 0.889 |
| 10M top-level while | 2226.8 | 2386.9 | 1.072 | 2179.0 | 2108.5 | 0.968 |
| println(1) (start-up) | 186.4 | 176.4 | 0.946 | 139.0 | 138.1 | 0.994 |
| fib(30) KILLER_MEMO=0 | 249.7 | 236.2 | 0.946 | 201.4 | 207.1 | 1.028 |
| memo_recursion KILLER_MEMO=0 | 480.2 | 490.8 | 1.022 | 462.4 | 461.7 | 0.999 |

fib(30) and the 10M `while` loop were re-run with 15 rounds: fib30.killer 187.7 / 197.3 median but 165.1 /
145.9 min (it is start-up plus a memoized call: noise), while10m 2150 / 2143 (1.00). parallel_spawn and
parallel_work showed 1.10 in medians and 0.99 / 1.00 in mins (thread scheduling on the loaded machine). Every
program printed the same output with both binaries. memo_recursion, vector_math, parallel_map and fib(30)
without the cache are unchanged; the 10M top-level `for` loop is 0.89 (its variable is a slot now).

Killer/Python after A3 (`bench/run.py -n 9 --warmup 1 --alternate --bin <new>`, cycles; before in parentheses,
same method on the old binary earlier the same day): obj_methods 1.70 (1.58), nested_data 1.56 (1.58), closures
1.38 (1.30), recursion_objects 1.26 (1.28), list_comp 1.19 (1.50), dict_ops 1.17 (1.36), split_join 1.11 (1.26),
word_freq 1.08 (1.25), try_catch 1.00 (1.06), str_index 0.99 (1.15), sorted_key 0.94 (1.15); geometric mean over
the 24 pairs 0.66 (0.71). The Python side of a pair moves by 10-20% between sets on this machine, so single
ratios are rough; the old/new table above is the reliable comparison. Below 1 now: try_catch (level),
str_index, sorted_key. Still above 1: obj_methods, nested_data, closures, recursion_objects, list_comp,
dict_ops, split_join, word_freq.

What is left (measured, not done): the remaining cost is the work per instruction more than the number of
dispatches or call frames (the frameless method experiment above removed 7 of 12 dispatches per `c.inc()` and
saved nothing). Next steps that the profile supports: cheaper field access (a per-call-site slot index into
`FieldMap` instead of a name scan plus the method-name hash per `this.x`), cheaper `Value` clone / drop for
`Rc` handles, allocation of dicts / lists / strings (BuildDict and BuildArray are still 1000-2000 cycles), and
teardown at exit (about 100 Mcyc for nested_data's 100k dicts). Function-body loop variables are still named
(they would need `ForNextSlot` support in the function JIT and the purity scan).

Gates: `cargo test --lib --tests --no-fail-fast` 4442 passed, 1 failed, 11 ignored on the first run (the failure
was a wrong pinned expectation in the new tests/loop_slots.rs, fixed; that file then 18 passed); parity 166/166
with the debug build by default, with `KILLER_MEMO=0`, with `KILLER_NO_IC=1` and with `KILLER_NO_LOOP_SLOTS=1
KILLER_NO_A3=1`; `docs/check_examples.py` 78 examples, 0 failed; `docs/check_links.py` 0 broken; `cargo fmt
--check`; `cargo clippy --all-targets --locked -- -D warnings` with default features and with
`--no-default-features`.

## Final measurement after Phase 2-3 (cycles, 2026-12-07)

This section replaces the wall-only headline numbers further up (the 2.14 -> 1.81 table, the Phase 0 "0.94
overall" and the A2 "0.79" geometric means): those were wall-clock ratios on a loaded machine and are kept
only as history.

Binary: release `killer_super` of branch wt-p23 at b383e0e (Phase 2-3: memo misses through the function JIT,
callbacks of `map` / `filter` / `reduce` / `sorted` through the function JIT; the automatic parallel map was
measured and reverted, see below). One run of `python bench/run.py -n 9 --warmup 1 --alternate --raw ...`:
9 rounds per pair, one warm-up each, Python first on every other round. Every number is the median of the
child's CPU cycles (QueryProcessCycleTime, Mcyc = 10^6 cycles), process start-up included (`println(1)` is
about 140 Mcyc for Killer, `python -c pass` about 170 Mcyc). All 24 pairs printed identical output.

**Noise.** The machine ran other builds and agents during the run. The "Python spread" column is
(max - min) / median of the Python side over the 9 rounds: median 16%, range 5% to 79% (str_concat; 33%
try_catch, 32% word_freq). A ratio is put in a group only against its own spread, with a floor of 10%:
"faster" = below 1 by more than the spread, "slower" = above 1 by more than the spread, "about equal" =
within the spread of 1. So 1.05-1.21 here is "about equal", not "slower". Treat single ratios as +-10-20%.

| Benchmark | Killer Mcyc | Python Mcyc | Killer/Python cycles | Python spread | group | wall ratio (for reference) |
|-----------|------------:|------------:|---------------------:|--------------:|-------|---------------------------:|
| str_concat | 388 | 10961 | 0.04 | 79% | faster | 0.06 |
| memo_recursion | 286 | 5407 | 0.05 | 13% | faster | 0.07 |
| recursion_pure | 295 | 924 | 0.32 | 16% | faster | 0.39 |
| rag_pipeline | 559 | 1478 | 0.38 | 13% | faster | 0.41 |
| vector_math | 640 | 1539 | 0.42 | 26% | faster | 0.41 |
| parallel_spawn | 945 | 1624 | 0.58 | 12% | faster | 0.34 |
| parallel_work | 909 | 1447 | 0.63 | 16% | faster | 0.67 |
| list_ops | 1098 | 1588 | 0.69 | 10% | faster | 0.73 |
| sorted_key | 562 | 697 | 0.81 | 9% | faster | 0.89 |
| parallel_map | 950 | 1139 | 0.83 | 23% | about equal | 0.22 |
| str_index_long | 372 | 439 | 0.85 | 13% | faster | 1.03 |
| recursion_global | 300 | 346 | 0.87 | 25% | about equal | 1.09 |
| str_index_unicode | 311 | 355 | 0.88 | 19% | about equal | 0.78 |
| str_index | 383 | 423 | 0.90 | 19% | about equal | 1.06 |
| json_bench | 813 | 868 | 0.94 | 7% | about equal | 1.19 |
| split_join | 692 | 683 | 1.01 | 12% | about equal | 1.08 |
| word_freq | 1040 | 993 | 1.05 | 32% | about equal | 1.32 |
| try_catch | 541 | 494 | 1.09 | 33% | about equal | 1.12 |
| dict_ops | 1433 | 1302 | 1.10 | 17% | about equal | 1.16 |
| recursion_objects | 1280 | 1153 | 1.11 | 27% | about equal | 1.23 |
| list_comp | 1224 | 1014 | 1.21 | 25% | about equal | 1.15 |
| closures | 1167 | 906 | 1.29 | 10% | slower | 1.37 |
| nested_data | 1315 | 883 | 1.49 | 11% | slower | 1.51 |
| obj_methods | 1441 | 884 | 1.63 | 5% | slower | 1.61 |

Geometric mean Killer/Python (cycles):

* over all 24 pairs: **0.66**; median ratio **0.87**;
* without the outlier wins below 0.2 (str_concat 0.04, memo_recursion 0.05; both are algorithmic, not
  interpreter speed: CPython's `t = t + a + b` is quadratic, and memo_recursion is cached by B1): **0.85**
  over 22 pairs;
* also without vector_math and parallel_map (SIMD builtins and threads): 0.88 over 20 pairs, median 0.92.

Groups (by the noise band above):

* **faster** (10): str_concat, memo_recursion, recursion_pure, rag_pipeline, vector_math, parallel_spawn,
  parallel_work, list_ops, sorted_key, str_index_long;
* **about equal** (11): parallel_map, recursion_global, str_index_unicode, str_index, json_bench, split_join,
  word_freq, try_catch, dict_ops, recursion_objects, list_comp;
* **slower** (3): closures 1.29, nested_data 1.49, obj_methods 1.63.

parallel_map is "about equal" in cycles (0.83, spread 23%) while its wall ratio is 0.22: cycles add up the
work of every thread, wall time does not. The wall column is only for reference.

**Old vs new binary, every benchmark** (old = 64d536d, the base of this branch; new = b383e0e; `cmp`
alternating per round, 9 rounds, median cycles): closures 0.99, dict_ops 0.99, json_bench 1.03, list_comp
1.01, list_ops 0.95, memo_recursion 1.05, nested_data 0.97, obj_methods 1.02, parallel_map 1.04,
parallel_spawn 1.02, parallel_work 1.00, rag_pipeline 1.03, recursion_global 1.01, recursion_objects 1.01,
recursion_pure 1.04, sorted_key 0.90, split_join 0.99, str_concat 1.04, str_index 0.97, str_index_long 1.03,
str_index_unicode 1.03, try_catch 0.97, vector_math 0.93, word_freq 1.02. None is more than 5% slower; the
spread of single sides in that run was 6-44%, so everything between 0.95 and 1.05 is noise. Outside the
suite: an `@memo` Collatz function (300,000 calls, 20,000 distinct arguments) 0.40x, `map` over 8 tasks of
300k loop steps 0.42x, `map` over 2000 elements of 3000 loop steps 0.37x.

### Phase 2-3 commits, each against the one before (release, cycles, 9 alternating rounds)

| Commit | Change | Measured |
|--------|--------|----------|
| c407354 | a memo miss tries the function JIT before interpreting the body | `@memo` Collatz 1294 -> 573 Mcyc (0.44x); memo_recursion 262 -> 242, recursion_pure 297 -> 296 (noise) |
| 4c10910 | `map` / `filter` / `reduce` / `sorted(key)` callbacks through the function JIT (`call_value_fast`) | `map` over 8 x 300k steps 1107 -> 454 (0.41x); 2000 x 3000 steps 2103 -> 715 (0.34x); 2000 x 300 steps 408 -> 283 (0.69x); sorted_key 418 -> 381 (0.91x); vector_math 443 -> 406 (0.92x); list_ops, closures noise |
| 9ef0560, reverted by 46bec28 | automatic parallel map (`map(list, f)` and `[f(x) for x in list]` for pure `f` over scalars) | wall 2.14 -> 0.38 s, 2.06 -> 0.77 s, 0.29 -> 0.16 s, but cycles 5955 -> 5814, 4745 -> 5487, 799 -> 977 (0.98x, 1.16x, 1.22x): no cycle gain, so not shipped |

The automatic parallel map was complete and tested (tests/auto_par.rs in 9ef0560: order, first error with
the same element and message, a global reassigned before the map, a closure capturing a list, print and
counter functions, list elements, empty and tiny lists, all compared with `KILLER_NO_AUTO_PAR=1`). Threads
lower latency on idle cores; they never lower the total cycles, and this round only ships cycle gains.

### Memoization curve: naive fib(n)

`python bench/memo_curve.py -n 5` (median cycles and wall, 5 rounds, 3 for naive Python fib(40); the same
Killer source with and without `KILLER_MEMO=0`; every variant printed the same number):

| n | Killer, memo (default) | Killer, `KILLER_MEMO=0` | Python naive | Python `functools.lru_cache` |
|---|-----------------------:|------------------------:|-------------:|-----------------------------:|
| 30 | 275 Mcyc, 0.24 s | 323 Mcyc, 0.20 s | 724 Mcyc, 0.32 s | 370 Mcyc, 0.17 s |
| 35 | 265 Mcyc, 0.15 s | 807 Mcyc, 0.35 s | 4353 Mcyc, 1.56 s | 326 Mcyc, 0.11 s |
| 40 | 243 Mcyc, 0.10 s | 5703 Mcyc, 1.93 s | 43297 Mcyc, 15.1 s | 327 Mcyc, 0.12 s |

What this shows, plainly: automatic memoization **matches** `functools.lru_cache`; it does not beat it.
With a cache, fib(n) is n cached calls, so both columns are process start-up plus almost nothing (Killer
starts in about 140 Mcyc, CPython in about 170 Mcyc; that difference is the whole gap). The win is that
Killer needs no decorator: the naive source gets the cached behaviour by itself. Without the cache Killer's
naive fib runs through the function JIT (5.7 Gcyc for fib(40) against 43.3 Gcyc for naive CPython); that is a
different feature and its ratio must not be multiplied with the cache's.

### RAG demo, cold and warm

`python bench/rag_demo_bench.py -n 9` (examples/rag_demo.killer in `RAG_ASK` mode against bench/rag_demo.py;
mock OpenAI-compatible server with 20 ms latency per request; 16 chunks, 5 questions; cold = empty cache
directory, warm = second run on it; medians; both sides printed the same retrieved chunks and answers):

| side | run | requests | wall s | main-process Mcyc | CPU s of the process tree | processes |
|------|-----|---------:|-------:|------------------:|--------------------------:|----------:|
| Killer | cold | 11 | 2.23 | 1124 | 1.91 | 12 |
| Killer | warm | 0 | 0.17 | 367 | 0.13 | 1 |
| Python | cold | 11 | 0.79 | 1521 | 0.50 | 1 |
| Python | warm | 0 | 0.27 | 805 | 0.25 | 1 |

Warm, Killer uses 0.46x the cycles of Python and the AI cache removes every request (13x less wall time
than its own cold run). Cold, Killer is slower: each HTTP request starts a `curl` process (about 0.17 s of
CPU each here), which the main-process cycles do not include but the process-tree CPU does.

### Gates for this branch

`cargo test --lib --tests --no-fail-fast` 4453 passed, 0 failed (base 64d536d: 4448; new: tests/callback_jit.rs 2,
tests/rag_demo.rs 2, one memo test). An earlier full run during a release build had 2 timing failures in
tests/robustness.rs (a compile-time limit and a 120 s hang guard); that file alone then passed 27/27. Parity with
the debug build 166/166 by default, with `KILLER_MEMO=0`, with `KILLER_NO_IC=1` and with `KILLER_NO_AUTO_PAR=1`
(the switch no longer exists after the revert, so that run equals the default). `docs/check_examples.py` 78
examples, 0 failed; `docs/check_links.py` 0 broken; `cargo fmt --check`; `cargo clippy --all-targets --locked --
-D warnings` with default features and with `--no-default-features`.

## #91: the three benchmarks slower than CPython (obj_methods, nested_data, closures; cycles, 2026-12-07)

Release `killer_super`, old = 9052db9 (feature/assistant-ki), new = branch wt-slow3. Every number is the
child's CPU cycles (QueryProcessCycleTime, Mcyc = 10^6 cycles) including process start-up, old and new
alternating per round after one warm-up run each, median and min. The machine carried heavy background load
(other builds and agents; `println(1)` cost 290-510 Mcyc instead of the usual 140), so repeated sets of the
same binary pair moved by 5-10%; only differences that repeat are claimed.

How the time was found (profile first, nothing of it committed):
* a temporary rdtsc histogram per dispatched instruction (per instruction index, about 50 cycles of
  overhead per dispatch, subtracted below) plus rdtsc marks inside single instructions;
* micro-programs: 3M `c.inc()`, 3M `x = c.get()`, 300k `new Counter(i)`, 100k record rows with and
  without `exit(0)`, 3M closure calls, 1M `compose` calls, list / dict literals in a loop kept or dropped;
* a stand-alone Rust program timing `HeapAlloc` / `HeapFree` and a bump allocator on this machine.

Findings (old binary):
* obj_methods, `c.inc()` (12 dispatches, about 470 cycles net): `CallMethodDynamic` 110 (the inline cache
  is a hash map keyed by instruction index, hashed with byte-wise FNV: eight dependent multiplies),
  `IndexWriteSlot` 90, each `this.x` read 50-60 (the field name hashed into the method-name set on every
  read), `Ret` 38. `new Counter(i)` about 3000 cycles: the object box and its field vector about 300
  each, mostly fresh-memory page faults (about 1 cycle per new byte here).
* nested_data: freeing the rows at exit about 230 Mcyc of the 860 that building 100k rows costs (the same
  program with and without `exit(0)`, 5 rounds); three cycle collections about 39 Mcyc each (15% of the run): the collector walked 1.75x the
  containers of a program that only builds data; `BuildDict(4)` about 2400 cycles, of which about 1400
  allocation (`HeapAlloc` + `HeapFree` cost about 200 cycles a pair even when memory is reused).
* closures: a call through the function JIT about 180 cycles, of which about 90 were two probes of the
  compiled-unit map (FNV over a `(usize, u8)` key, `contains_key` then `get`).

Commits, each measured against the one before (Mcyc new/old, median / min):

| Commit | Change | Measured |
|--------|--------|----------|
| 0232b7d | a command-line run leaves its values to the OS at exit (`KILLER_NO_FAST_EXIT=1` frees them) | 9 rounds: nested_data 0.917 / 0.904, obj_methods 0.942 / 0.928, closures 1.051 / 0.998 (noise), 100k-row build 0.813 / 0.807 |
| aafb245 | function JIT: two most recently run units without hash probes (`KILLER_NO_JIT_HOT=1`) | 11 rounds: closures 0.932 / 0.917, 3M closure calls 0.895 / 0.885, 1M compose calls 0.903 / 0.925, vector_math 1.019 / 0.946, recursion_pure 1.014 / 0.971 |
| b4252eb | `FastMap` / `FastSet`: integer keys in one multiply | 11 rounds: obj_methods 0.981 / 0.977, closures 0.930 / 0.948, recursion_objects 0.937 / 0.963; 15 rounds: 3M `c.inc()` 0.930 / 0.943, memo_recursion 0.952 / 0.969, fib30 0.950 / 1.071 |
| c1d3360 | field reads: "is it a method name" once per instruction; in-place field overwrite (`KILLER_NO_FIELD_FLAGS=1`) | 13 rounds: 3M `c.inc()` 0.873 / 0.890, obj_methods 0.960 / 0.964, recursion_objects 0.956 / 1.014, 3M `c.get()` 0.954 / 0.998 |
| c37b247 | cycle collector waits for 2x the live containers (`KILLER_NO_GC_PACE=1`) | 11 rounds: nested_data 0.965 / 0.961, recursion_objects 0.946 / 0.963, obj_methods 1.051 / 0.989, list_comp 1.009 / 1.030, dict_ops 1.000 / 0.974; 15 rounds: nested_data 0.965 / 0.940, recursion_objects 0.952 / 0.953 |
| e7e620d | integer hash: fold a 128-bit product (the one-multiply mix left the table index depending only on the low input bits; its own unit test caught it); exit switch renamed `KILLER_NO_FAST_EXIT` | 11 rounds against c37b247: memo_recursion 1.035 / 1.023, 3M `c.inc()` 1.024 / 0.991, closures 1.011 / 1.030, obj_methods 1.019 / 0.954 (noise) |
| ea89429 | tests only: buffered `db_*` database closed and left open, sockets closed and left open, `__del__` objects, `kore_txn_*` unreachable from scripts | - |

Tried and reverted: a size-class allocator in front of the system allocator as the global allocator of
the binaries (per-thread free lists, a shared pool, 64 KB chunks). Against 0232b7d, 9 rounds: nested_data
1.012 / 0.902, obj_methods 1.043 / 1.008, closures 1.051 / 1.064, recursion_objects 0.990 / 0.993,
dict_ops 1.019 / 0.990; only allocation that reuses memory got faster (a 2-element list in a loop
0.809 / 0.799, a 4-key dict literal 0.795 / 0.822, kept dicts 0.864 / 0.904, 300k kept objects
1.022 / 1.024). Building data that stays alive is bound by fresh-memory page faults, not by `HeapAlloc`,
so a global allocator (a risk for every thread and every program) bought nothing for the three targets.

Final old (9052db9) / new (e7e620d, the code of ea89429), whole suite plus the no-slowdown set, 9 alternating
rounds (Mcyc, median and min):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| closures | 1514.8 | 1305.7 | 0.862 | 1084.6 | 1012.5 | 0.934 |
| dict_ops | 1466.6 | 1471.6 | 1.003 | 1352.0 | 1150.6 | 0.851 |
| json_bench | 819.4 | 834.3 | 1.018 | 727.1 | 755.3 | 1.039 |
| list_comp | 1194.0 | 1259.9 | 1.055 | 953.3 | 996.5 | 1.045 |
| list_ops | 1129.9 | 1032.8 | 0.914 | 949.3 | 953.5 | 1.004 |
| memo_recursion | 388.4 | 393.3 | 1.013 | 367.4 | 329.4 | 0.896 |
| nested_data | 1396.1 | 1179.2 | 0.845 | 1254.5 | 1001.4 | 0.798 |
| obj_methods | 1509.1 | 1239.6 | 0.821 | 1309.2 | 1158.6 | 0.885 |
| parallel_map | 1166.5 | 1046.4 | 0.897 | 770.9 | 731.3 | 0.949 |
| parallel_spawn | 1130.7 | 1191.9 | 1.054 | 1065.8 | 1023.7 | 0.960 |
| parallel_work | 891.3 | 904.9 | 1.015 | 679.9 | 719.4 | 1.058 |
| rag_pipeline | 526.9 | 591.3 | 1.122 | 496.9 | 489.1 | 0.984 |
| recursion_global | 364.4 | 359.7 | 0.987 | 311.5 | 342.0 | 1.098 |
| recursion_objects | 1203.5 | 1040.2 | 0.864 | 1087.3 | 862.5 | 0.793 |
| recursion_pure | 314.0 | 334.7 | 1.066 | 285.7 | 286.5 | 1.003 |
| sorted_key | 601.4 | 579.5 | 0.964 | 502.9 | 512.3 | 1.019 |
| split_join | 693.9 | 699.6 | 1.008 | 641.5 | 646.0 | 1.007 |
| str_concat | 502.7 | 527.4 | 1.049 | 402.3 | 449.7 | 1.118 |
| str_index | 482.7 | 491.4 | 1.018 | 389.4 | 402.4 | 1.033 |
| str_index_long | 474.7 | 522.8 | 1.101 | 415.9 | 431.4 | 1.037 |
| str_index_unicode | 418.0 | 413.3 | 0.989 | 243.4 | 244.3 | 1.004 |
| try_catch | 591.7 | 602.9 | 1.019 | 585.3 | 448.4 | 0.766 |
| vector_math | 837.0 | 768.4 | 0.918 | 614.0 | 688.2 | 1.121 |
| word_freq | 1025.5 | 1189.7 | 1.160 | 855.2 | 871.5 | 1.019 |
| fib30 | 261.2 | 238.0 | 0.911 | 215.2 | 197.4 | 0.917 |
| while10m | 3488.2 | 3579.9 | 1.026 | 3075.1 | 2921.2 | 0.950 |
| p1 | 351.1 | 338.4 | 0.964 | 293.3 | 299.7 | 1.022 |

`fib30` / `while10m` / `p1` are fib(30) (memoized by default), a 10M top-level `while` loop and `println(1)`
(start-up). With `KILLER_MEMO=0`: fib(30) 379.9 -> 323.3 (0.851 / 0.947), memo_recursion 820.2 -> 841.6
(1.026 / 1.048). Every program printed the same output with both binaries.

Rows above 1.05 in that set were re-run with 15 rounds (same binary pair):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| list_comp | 1564.3 | 1320.8 | 0.844 | 1197.3 | 1076.0 | 0.899 |
| rag_pipeline | 751.5 | 748.6 | 0.996 | 659.2 | 676.1 | 1.026 |
| recursion_pure | 412.0 | 398.6 | 0.967 | 359.4 | 333.3 | 0.927 |
| str_index_long | 545.0 | 542.4 | 0.995 | 478.7 | 485.4 | 1.014 |
| word_freq | 1435.4 | 1400.4 | 0.976 | 1266.0 | 1230.9 | 0.972 |
| str_concat | 518.6 | 531.0 | 1.024 | 447.6 | 419.0 | 0.936 |
| parallel_spawn | 1467.8 | 1457.2 | 0.993 | 1157.0 | 1160.7 | 1.003 |
| vector_math | 941.8 | 946.5 | 1.005 | 823.9 | 781.5 | 0.949 |

None is more than 5% slower in the re-run; the single sets move by 5-15% on this machine (an earlier 9-round
set of base vs #91 (5) had list_comp 0.959, word_freq 1.026, str_index_long 1.009, rag_pipeline 0.957).

sorted_key is layout-sensitive, not slower: in one 9-round set it was 1.239 / 1.308, and the bisection put
the step at 0232b7d, whose code it never runs. The same binary changes by 25-30% when one more environment
variable is set: `sk_key_exit` (the sort with `exit(0)`, so the exit path is not even reached) costs base
640 -> 844 Mcyc with `KILLER_DUMMY_XYZ=1`, 0232b7d 949 -> 701 and c37b247 850 -> 664. With the dummy variable
set on both sides, sorted_key base vs c37b247 is 0.757 / 0.769 (0.715 / 0.722 with a longer value); base vs
e7e620d 1.093 / 1.094 in a later set, and 0.964 / 1.019 without it in the final table. The A1 section above
already reported this benchmark moving 1.17-1.21 with program shape.

Killer/Python after #91 (`bench/run.py -n 9 --warmup 1 --alternate --bin <e7e620d>`, cycles, Python spread =
(max - min) / median of the Python side, group by the noise band of the Phase 2-3 section with a 10% floor):

| Benchmark | Killer Mcyc | Python Mcyc | Killer/Python | Python spread | Killer spread | group |
|-----------|------------:|------------:|--------------:|--------------:|--------------:|-------|
| str_concat | 524 | 17871 | 0.03 | 27% | 18% | faster |
| memo_recursion | 353 | 4952 | 0.07 | 39% | 31% | faster |
| recursion_pure | 372 | 1228 | 0.30 | 15% | 21% | faster |
| rag_pipeline | 708 | 1979 | 0.36 | 14% | 26% | faster |
| vector_math | 936 | 2308 | 0.41 | 13% | 12% | faster |
| parallel_work | 1077 | 1874 | 0.57 | 17% | 16% | faster |
| parallel_spawn | 1246 | 2076 | 0.60 | 18% | 18% | faster |
| sorted_key | 705 | 904 | 0.78 | 16% | 25% | faster |
| list_ops | 1429 | 1818 | 0.79 | 38% | 46% | about equal |
| str_index_long | 512 | 610 | 0.84 | 15% | 15% | faster |
| str_index_unicode | 410 | 486 | 0.85 | 38% | 30% | about equal |
| json_bench | 677 | 758 | 0.89 | 43% | 27% | about equal |
| recursion_global | 428 | 478 | 0.90 | 26% | 22% | about equal |
| split_join | 905 | 969 | 0.93 | 28% | 23% | about equal |
| dict_ops | 1054 | 1087 | 0.97 | 43% | 41% | about equal |
| parallel_map | 1266 | 1303 | 0.97 | 45% | 47% | about equal |
| str_index | 506 | 518 | 0.98 | 21% | 17% | about equal |
| recursion_objects | 1406 | 1422 | 0.99 | 39% | 16% | about equal |
| word_freq | 1407 | 1390 | 1.01 | 20% | 21% | about equal |
| try_catch | 692 | 654 | 1.06 | 8% | 24% | about equal |
| list_comp | 1048 | 962 | 1.09 | 53% | 27% | about equal |
| nested_data | 1329 | 1115 | 1.19 | 24% | 35% | about equal |
| closures | 970 | 809 | 1.20 | 62% | 24% | about equal |
| obj_methods | 1399 | 953 | 1.47 | 41% | 29% | slower |

Geometric mean over the 24 pairs 0.64, median 0.90. This set ran on a machine loaded much more than the
Phase 2-3 one (Python spreads 8-62%); two other sets gave, for the three targets: obj_methods 1.37 / 1.48,
nested_data 1.20 / 1.15, closures 1.15 / 1.14 (3-benchmark run and full run of #91 (5)). Before #91 (Phase 2-3
table): obj_methods 1.63, nested_data 1.49, closures 1.29. So: nested_data and closures are now about equal to
CPython within the noise (1.14-1.20 against spreads of 14-62%); obj_methods is still slower (1.37-1.48).

What is left (measured, not done):
* obj_methods: `c.inc()` still costs about 400 cycles in 12 dispatches (the method call, the field write and
  `Ret` are the biggest); `new Counter(i)` about 3000 cycles, mostly fresh-memory page faults for the object box
  (about 120 bytes) and its field vector (288 bytes for two fields: entries are 72 bytes and the vector starts at
  four). A smaller `Value` (48 bytes now) or field vectors sized per class would cut that; neither was done.
* nested_data: `BuildDict(4)` about 1500 cycles of allocation plus page faults; the remaining collector work is
  two walks of every container.
* closures: `compose`'s `h(i)` still runs interpreted (its captures are functions, which the JIT does not take).
* The frameless method executor of A3 was not retried.

Gates: `cargo test --lib --tests --no-fail-fast` 4476 passed, 0 failed (after the last change; an earlier full
run under heavy load had one timeout in tests/apps.rs, which passed 40/40 alone); parity 166/166 with the debug
build by default, with `KILLER_MEMO=0`, `KILLER_NO_IC=1`, `KILLER_NO_LOOP_SLOTS=1 KILLER_NO_A3=1`,
`KILLER_NO_JIT_HOT=1`, `KILLER_NO_FIELD_FLAGS=1`, `KILLER_NO_GC_PACE=1` and `KILLER_NO_FAST_EXIT=1`;
`docs/check_examples.py` 78 examples, 0 failed (one run during the parity loop under load reported 2 failed;
rerun alone 0 failed); `docs/check_links.py` 0 broken; `cargo fmt --check`; `cargo clippy --all-targets --locked
-- -D warnings` with default features and with `--no-default-features`.

## #80: vec_search with f32 SIMD kernels, cached norms, top-k heap, contiguous rows (2026-12-08)

Method: `python bench/vec_search_bench.py --old OLD --new NEW --rounds 9` (release `killer_super`, both
binaries alternate, old first on even rounds). Per round each binary runs the script with R searches and with
0 searches; cycles per search = (cycles(R) - cycles(0)) / R from QueryProcessCycleTime (Mcyc = 10^6 cycles).
R is calibrated per binary. Store: pseudo-random f32 in [-1, 1), metadata null, no filter, k = 10, one fixed
query; both binaries returned the same top-10 ids in every case. The machine ran other agents' builds and
HTTP benchmarks the whole time: spreads (max - min) / median are 7-89%, one case up to 264%.

Step 1 (commit "#80 (1)": AVX2 + FMA kernel, norm cached per entry, bounded heap), old = c060916:

| store | old Mcyc med (min) | new Mcyc med (min) | old/new med | old/new min |
|---|---|---|---|---|
| 10k x 384 | 31.1 (18.3) | 3.42 (3.06) | 9.1x | 6.0x |
| 10k x 1536 | 129.8 (126.9) | 15.9 (14.8) | 8.2x | 8.6x |
| 100k x 384 | 327.5 (171.9) | 45.1 (27.5) | 7.3x | 6.3x |
| 100k x 1536 | 1363 (751) | 166.5 (91.4) | 8.2x | 8.2x |

Step 1 with `KILLER_NO_SIMD_SEARCH=1` (scalar loops, still cached norms and the heap) vs old:
10k x 384 36.3 -> 12.2 Mcyc (2.97x med, 3.16x min), 10k x 1536 138.9 -> 47.7 (2.91x med, 4.51x min).

Step 2 (commit "#80 (2)": one contiguous `Vec<f32>` with stride dim instead of a `Vec<f32>` per entry), old =
step 1:

| store | step 1 Mcyc med (min) | step 2 Mcyc med (min) | med | min |
|---|---|---|---|---|
| 10k x 384 | 4.17 (3.70) | 3.54 (3.42) | 1.18x | 1.08x |
| 10k x 1536 | 15.1 (12.3) | 13.3 (12.5) | 1.13x | 0.99x |
| 100k x 384 | 39.6 (37.4) | 33.0 (29.3) | 1.20x | 1.27x |
| 100k x 1536 | 150.5 (104.3) | 129.8 (33.6) | 1.16x | 3.10x (noise) |

Final, c060916 vs step 2 (a debug test build was running during the last two cases):

| store | old Mcyc med (min) | new Mcyc med (min) | old/new med | old/new min |
|---|---|---|---|---|
| 10k x 384 | 27.4 (18.9) | 2.50 (2.02) | 11.0x | 9.4x |
| 10k x 1536 | 94.3 (82.5) | 10.8 (9.3) | 8.8x | 8.8x |
| 100k x 384 | 199.9 (192.1) | 23.4 (18.9) | 8.6x | 10.2x |
| 100k x 1536 | 1276 (1233) | 123.6 (119.1) | 10.3x | 10.4x |

The last row is a separate run of that case alone (`--target 1.2e10`, spreads 7% / 13%); in the run with the
test build it gave 1302 / 119 medians (11.0x) but a negative minimum, i.e. pure noise.

Per entry the new search costs about 0.6 cycles per float at 10k x 384 (the store is 15 MB, more than the
caches), so it is bound by memory bandwidth; a wider kernel would not help much. Not measured:
`bench/vector_math` and `bench/rag_pipeline` do not use the vector store (they call the f64 `cosine` / `dot`
/ `top_k` builtins, which #80 does not change); no Python + numpy comparison (numpy is not installed). Not
tried: a metadata-filter fast path (`vec_search` with a filter still parses every entry's metadata JSON).
NEON: compiled with `cargo check` and `cargo clippy --lib --tests` for `aarch64-unknown-linux-gnu`
(`--no-default-features`: the default rustls build needs an aarch64 C compiler for its build script, which
this machine does not have); not run on an ARM CPU here.
## #94: obj_methods (cycles, 2026-12-08)

Release `killer_super`, old = ab5784e, new = branch wt-obj94 (5b277fe). Child CPU cycles (QueryProcessCycleTime,
Mcyc) including start-up, old and new alternating per round after one warm-up run each, median and min. The
machine was shared with three other agents' builds and tests: an A/A set of one binary moved by up to 0.71-1.12
in 3 rounds, and repeated 11-15 round sets of the same pair moved by 5-10%; only differences that repeat are
claimed. Micro-programs: 3M `c.inc()` (m_inc), 300k kept `new Counter(i)` (m_new), 3M `c.nop()` (v_nop).

Profile first (temporary rdtsc per dispatched instruction, about 85-100 cycles of overhead per dispatch, not
committed): per `c.inc()` the method call (`CallMethodDynamic`) is the largest at about 150-200 cycles net,
the field write (`IndexWriteSlot`) about 130, each `this.x` read about 50, `Ret` 20-90. Value sizes (`size_of`):
`Value` 48, `KStr` 24, `Function` payload 40 (`Rc<[String]>` 16 + start 8 + `Captures` 16), `Signal` payload 40,
object field entry 72, `ObjectInstance` 96.

| Commit | Change | Measured |
|--------|--------|----------|
| 5b277fe | `new` sizes the field vector like the last object made by the same `new` (`KILLER_NO_FIELD_SIZING=1`) | same binary, switch off / on, 11 rounds: m_new 0.882 / 0.964 and 0.915 / 0.895; obj_methods 0.962 / 1.013 and 0.982 / 0.982 |

Tried and reverted:
* idea 1, the `CallMethodDynamic` cache as a table by instruction index with the class name compared as a fixed
  inline array (no hash probe, no `memcmp` call), switch off / on, 11 rounds: m_inc 0.998 / 1.005 and
  0.988 / 1.002, obj_methods 0.950 / 1.000 and 0.997 / 1.012, v_nop 0.936 / 0.949 (one set). No repeatable gain.
* idea 1 for fields (a cached field position per instruction) was not built: a field read on a small object
  is already a linear scan that finds `n` with one compare and `step` with a length mismatch plus one compare,
  the same work a position check does, so there is nothing to save for obj_methods.
* idea 2, a smaller `Value`: getting to 32 bytes needs both `Signal` and `Function` boxed (40-byte payloads);
  boxing `Function` adds an allocation per closure created. Estimate from the measured field sizing (144 fewer
  bytes per object gave about 9% on m_new): 32-byte values save 32 bytes of field entries and 16 of list slot per
  two-field object, about a third of that, so about 3% on object creation and under 1% on obj_methods. Not done.
* idea 4, nested_data dict keys in one buffer: its keys (`id`, `name`, `score`, `tags`) are inline `KStr`
  (up to 22 bytes), so `BuildDict` allocates no key at all. Nothing to do.

Final old (ab5784e) / new (5b277fe), 11 alternating rounds (Mcyc):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| closures | 943.9 | 937.1 | 0.993 | 904.5 | 861.9 | 0.953 |
| dict_ops | 1260.9 | 1251.7 | 0.993 | 1162.0 | 1145.6 | 0.986 |
| json_bench | 637.2 | 637.7 | 1.001 | 586.7 | 599.4 | 1.022 |
| list_comp | 1004.9 | 1011.8 | 1.007 | 952.9 | 925.9 | 0.972 |
| list_ops | 965.0 | 967.7 | 1.003 | 947.1 | 913.3 | 0.964 |
| memo_recursion | 240.8 | 244.5 | 1.016 | 229.9 | 234.0 | 1.018 |
| nested_data | 1047.9 | 1023.2 | 0.976 | 983.4 | 975.3 | 0.992 |
| obj_methods | 1091.4 | 1122.3 | 1.028 | 1000.1 | 1019.9 | 1.020 |
| parallel_map | 822.8 | 758.9 | 0.922 | 693.1 | 692.6 | 0.999 |
| parallel_spawn | 789.4 | 770.2 | 0.976 | 682.6 | 706.9 | 1.035 |
| parallel_work | 716.6 | 764.4 | 1.067 | 643.8 | 635.3 | 0.987 |
| rag_pipeline | 505.3 | 522.3 | 1.034 | 458.3 | 476.6 | 1.040 |
| recursion_global | 259.0 | 246.6 | 0.952 | 230.7 | 225.1 | 0.976 |
| recursion_objects | 974.4 | 941.2 | 0.966 | 942.8 | 912.2 | 0.968 |
| recursion_pure | 235.0 | 229.7 | 0.977 | 206.3 | 208.4 | 1.010 |
| sorted_key | 506.1 | 518.9 | 1.025 | 460.7 | 486.6 | 1.056 |
| split_join | 632.5 | 639.1 | 1.010 | 591.8 | 602.2 | 1.018 |
| str_concat | 309.3 | 317.6 | 1.027 | 284.8 | 280.0 | 0.983 |
| str_index | 322.0 | 299.1 | 0.929 | 300.3 | 273.8 | 0.911 |
| str_index_long | 335.5 | 337.8 | 1.007 | 283.8 | 293.4 | 1.034 |
| str_index_unicode | 279.3 | 270.4 | 0.968 | 243.5 | 252.1 | 1.035 |
| try_catch | 447.3 | 443.5 | 0.992 | 430.8 | 408.6 | 0.949 |
| vector_math | 603.0 | 592.5 | 0.983 | 546.5 | 537.8 | 0.984 |
| word_freq | 921.4 | 924.3 | 1.003 | 853.1 | 853.3 | 1.000 |
| fib30 | 240.3 | 243.8 | 1.015 | 216.1 | 211.8 | 0.980 |
| while10m | 4368.1 | 4306.5 | 0.986 | 3127.3 | 3080.2 | 0.985 |
| p1 | 239.7 | 245.5 | 1.024 | 207.6 | 214.0 | 1.031 |
| m_new | 934.7 | 878.1 | 0.940 | 750.3 | 683.8 | 0.911 |
| m_inc | 1326.3 | 1350.3 | 1.018 | 1211.2 | 1271.3 | 1.050 |
| fib30 (KILLER_MEMO=0) | 206.0 | 198.5 | 0.963 | 180.4 | 176.0 | 0.975 |
| memo_recursion (KILLER_MEMO=0) | 672.1 | 614.4 | 0.914 | 522.4 | 543.6 | 1.041 |

`fib30` / `while10m` / `p1`: fib(30) (memoized by default), a 10M top-level `while` loop, `println(1)` (start-up).
Every program printed the same output with both binaries. Rows above 1.05 or touching objects re-run with 15
rounds (same pair): obj_methods 0.949 / 0.941 and 0.985 / 0.942, parallel_work 0.847 / 0.954, sorted_key
0.993 / 1.020, rag_pipeline 1.055 / 0.965, m_new 0.907 / 0.984, recursion_objects 0.882 / 1.009, m_inc 1.136 /
1.059 and then 0.962 / 1.001 (m_inc runs one `new`: no code it runs changed; a layout and load effect).
None is repeatably more than 5% slower.

Killer/Python after #94 (`bench/run.py -n 9 --warmup 1 --alternate --bin <5b277fe>`, cycles, spread =
(max - min) / median): obj_methods 1.35 (Python spread 14%, Killer 9%; min/min 1.42), nested_data 1.27 (21%,
13%; 1.33), closures 1.25 (39%, 38%; 1.28). After #91 the same targets were obj_methods 1.37-1.48, nested_data
1.15-1.20, closures 1.14-1.20 in three sets; these are within that noise. obj_methods is still slower than CPython.

What is left: the method call and the field write (about 150-200 and 130 cycles each per `c.inc()`) are the
interpreter's generic call and store paths, not a lookup that a cache can remove: a hidden-class layout (a shape id
per object and fixed field slots) or a frame-light call for leaf methods would be the next step; the frameless
executor of A3 was not retried.

Gates: `cargo test --lib --tests --no-fail-fast` 4483 passed, 0 failed (4476 + the 7 of tests/obj_sites.rs);
parity 166/166 with the debug build by default, `KILLER_MEMO=0`, `KILLER_NO_IC=1`, `KILLER_NO_LOOP_SLOTS=1
KILLER_NO_A3=1`, `KILLER_NO_FIELD_FLAGS=1` and `KILLER_NO_FIELD_SIZING=1`; `docs/check_examples.py` 78
examples, 0 failed; `docs/check_links.py` 0 broken; `cargo fmt --check`; `cargo clippy --all-targets --locked
-- -D warnings` with default features and with `--no-default-features`.

## #79: in-process HTTP client (keep-alive) instead of one curl process per AI call

Release `killer_super` of the parent commit (c060916, "before") against this branch ("after"), Windows, run back to
back (before, after, before, after) on a machine shared with two other builds, so absolute times move between sets;
compare within a set. bench/rag_demo_bench.py -n 5, server latency 20 ms, medians:

| set | side | cold wall s | cold tree CPU s | cold processes | warm wall s |
|---|---|---|---|---|---|
| 1 | killer before | 7.743 | 1.266 | 12 | 0.523 |
| 1 | killer after | 0.801 | 0.203 | 1 | 0.796 |
| 1 | python (before set / after set) | 1.051 / 1.069 | 0.391 / 0.516 | 1 | 1.096 / 0.427 |
| 2 | killer before | 5.277 | 1.875 | 12 | 0.415 |
| 2 | killer after | 0.718 | 0.234 | 1 | 0.465 |
| 2 | python (before set / after set) | 1.427 / 1.431 | 0.422 / 0.484 | 1 | 0.844 / 0.505 |

An earlier 9-round run of the before binary alone gave cold 3.851 s wall / 2.250 s tree CPU against Python 0.985 s;
the after binary alone (9 rounds, a busier moment: Python 2.970 s) gave cold 1.390 s / 0.312 s. The cold Killer run
is now faster than Python's in every set; it was 3.7-7.4 times slower.

50 `llm_embed` calls in one run (cache off) against bench/mock_embed_server.py, 20 ms latency, 3 rounds, medians
(script: a loop of `llm_embed({provider: "openai_compatible", base_url, model, cache: false}, text)`):

| binary | wall s | tree CPU s | processes |
|---|---|---|---|
| before | 13.948 | 7.891 | 51 |
| after | 1.325 | 0.109 | 1 |
| after with KILLER_HTTP_CURL=1 | 13.895 | 7.375 | 51 |

With 50 x 20 ms of server latency the after run is within about 0.3 s of the latency floor: one connection serves all
50 requests. The curl switch costs what the old path cost (about 250 ms and 150 ms of CPU per request here).

Not done: HTTP/2, response decompression, SOCKS and HTTPS proxies (they fall back to curl), `http_download`, the web
lookup helpers in src/llm.rs and the image/vision helpers (still curl); the process-exit close of a pooled connection
is a reset, which Python's test server logs as ConnectionResetError (harmless).

## Speed ladder experiment (one program, every lever; 2026-12-08)

Question: docs/SPEED_LAW.md hypothesises that speed compounds in a 5x ladder (1x -> 5x -> 25x -> 125x ...)
when one program uses every lever at once. So far every lever was measured on its own program; the best
same-program combination was memo + JIT, about 2.3x. This section measures how far the ladder goes on ONE
program. No language or VM code was changed for it.

### Design (pre-registered: committed before any timed run)

**Program.** `bench/ladder.killer`, a small analytics / RAG-style job with a deterministic printed result:

1. records: a few thousand objects of class `Doc`, read through fields and methods in several passes
   (inline caches and fast paths, A1);
2. scoring: `work(i)` for every item of a list, a pure numeric function (function JIT) that calls the
   tree-recursive `parts(n, k)` with few distinct arguments (automatic memo, B1) and runs a numeric loop;
   the list is mapped with `map(work, items)`;
3. retrieval: many queries against an f32 vector store of the `Doc` vectors (`vec_search`, SIMD kernels
   of #80), whose hits are written back into the `Doc` objects.

Sizes are chosen so the slowest variant (S0) takes about 5-20 s; they are fixed in the commit that adds the
program, before the timed runs.

**Switches that exist** (docs/OPERATIONS.md and `grep '"KILLER_' src`, commit dd63f62). There is **no switch
that turns the JIT off**: neither `KILLER_NO_JIT` nor `KILLER_JIT=0` exists; `KILLER_NO_JIT_HOT` only drops
the table of the two most recently run JIT units. So the function JIT and the loop JIT are on in every
variant, S0 included, and the ladder below cannot show the JIT's own factor.

**Variants, cumulative** (the program text changes in one line only: S3 and later replace
`map(work, items)` by `parallel_map(work, items)`; everything else is environment):

| Step | Adds | Environment / text |
|------|------|--------------------|
| S0 | nothing: every switch off that exists | `KILLER_NO_FUSION KILLER_NO_PARAM_SLOTS KILLER_NO_RO_CAPTURES KILLER_NO_CAP_SLOTS KILLER_NO_IC KILLER_NO_LOOP_SLOTS KILLER_NO_A3 KILLER_NO_JIT_HOT KILLER_NO_FIELD_FLAGS KILLER_NO_GC_PACE KILLER_NO_FAST_EXIT KILLER_NO_FIELD_SIZING` = 1, `KILLER_MEMO=0`, `KILLER_NO_SIMD_SEARCH=1`, `KILLER_AI_CACHE=0`, `map` |
| S1 | the default "fast" engine: IC, slots, A3, fusion and the other compiler switches back on (JIT on as everywhere) | S0 minus the twelve `KILLER_NO_*` compiler switches |
| S2 | + memo | S1 minus `KILLER_MEMO=0` |
| S3 | + `parallel_map` on all cores | S2, `parallel_map` |
| S4 | + SIMD vector search | S3 minus `KILLER_NO_SIMD_SEARCH=1` (= the default engine, nothing switched off) |
| S5 | + AI cache | left out, see below |

Each lever alone on top of S0, to show overlap: fast engine alone (= S1), memo alone (S0 minus
`KILLER_MEMO=0`), `parallel_map` alone (S0 with `parallel_map`), SIMD alone (S0 minus
`KILLER_NO_SIMD_SEARCH=1`).

**S5 (AI cache) is left out.** The cache (B2) saves embedding requests to a server. Offline, the only server
is `bench/mock_embed_server.py`, whose per-request delay is an artificial parameter (`--latency-ms`, default
20 ms): the cache's wall-time factor is whatever delay is configured, and the delay is not Killer work, so it
would not be a measurement of Killer. In cycles the saving is the in-process HTTP client's cost per request
against a disk read; that is a different program shape (one request per text) than the rest of this job. The
cache was measured on its own program (`ai_cache_rag.killer`, `rag_demo_bench.py`), and rule 2 forbids
multiplying that in.

**Every variant must print the same lines** (the driver compares stdout of every run with S0's; a mismatch
fails the run).

**Criteria per step** (ratio = median of the previous step / median of this step):

* **pass** if >= 5x;
* **partial** if 2x to 5x;
* **fail** if < 2x.

The verdict is given twice: in process CPU cycles (QueryProcessCycleTime of the child; total work on all
threads) and in wall time (what a user waits). Also reported: the cumulative ratio S0 -> S4 in both, the
same ratios on the minimum of the rounds, and where the ladder stops (the first step that does not pass).
A step whose ratio is inside the noise band of its two variants is "no measurable gain", whatever its
verdict letter.

**Method.** Release `killer_super` built from this commit (`cargo build --release --offline`). Driver
`bench/ladder.py` reuses `run()` of `bench/run.py` (wall, CPU, cycles per child). One untimed warm-up per
variant, then at least 9 rounds; each round runs every variant once, in forward order on even rounds and
reverse order on odd rounds. Reported per variant: median and min of cycles and wall, spread =
(max - min) / median. CPU core count is reported. The machine is shared with other work; the noise is
reported as measured.

### Results (release `killer_super` built from dd63f62, 8 logical CPUs, 2026-12-08)

The binary was built from the v1.0.0 commit dd63f62; the two commits after it on this branch only add
`bench/ladder.killer`, `bench/ladder_bench.py` and this text, so the binary is the same. The driver is
`bench/ladder_bench.py`, not `bench/ladder.py` as the design said: `bench/run.py` pairs every
`NAME.killer` with a `NAME.py` and would have run the driver as a Python benchmark.

Program sizes (fixed before the timed run): 3000 `Doc` objects read in 40 passes; `work` over 2000
items, each `parts(40 + i % 10, 12 + i % 4)` (40 distinct argument pairs) plus a 3000-step loop; 1500
`vec_search` queries (k = 5) over 3000 vectors of 256 f32. One run of
`python bench/ladder_bench.py -n 9 --warmup 1`: 9 rounds after one warm-up, forward and reverse order
alternating. Every one of the 80 runs printed the same four lines
(`records: 23992880`, `scores: 100090272`, `retrieval: 158543840`, `doc hits: 24644`).

| Variant | What | cycles median (Mcyc) | min | spread | wall median (s) | min | spread |
|---------|------|---------------------:|----:|-------:|----------------:|----:|-------:|
| S0 | every switch off | 55615 | 50116 | 41% | 18.61 | 16.70 | 44% |
| S1 | + fast engine (IC, slots, A3, ...) | 45865 | 38478 | 56% | 15.38 | 12.41 | 62% |
| S2 | + memo | 6800 | 5648 | 63% | 2.28 | 2.01 | 68% |
| S3 | + parallel_map | 7553 | 6121 | 52% | 1.72 | 1.31 | 55% |
| S4 | + SIMD vec_search (= default engine) | 5824 | 5167 | 48% | 1.08 | 0.81 | 77% |
| L_memo | S0 + memo alone | 52955 | 47755 | 45% | 17.81 | 15.72 | 51% |
| L_par | S0 + parallel_map alone | 57041 | 48087 | 57% | 3.88 | 3.35 | 57% |
| L_simd | S0 + SIMD alone | 52328 | 47299 | 43% | 17.46 | 15.22 | 51% |

Steps (ratio = previous / this; "paired" = median and range of the 9 per-round ratios, which removes
most of the slow load drift described under Noise):

| Step | cycles ratio (median) | min-based | paired (range) | verdict | wall ratio (median) | min-based | paired (range) | verdict |
|------|----------------------:|----------:|---------------:|---------|--------------------:|----------:|---------------:|---------|
| S0 -> S1 fast engine | 1.21 | 1.30 | 1.19 (1.01-1.38) | fail | 1.21 | 1.35 | 1.18 (1.02-1.43) | fail |
| S1 -> S2 memo | 6.75 | 6.81 | 6.46 (4.62-8.29) | **pass** | 6.74 | 6.17 | 6.45 (4.20-8.15) | **pass** |
| S2 -> S3 parallel_map | 0.90 | 0.92 | 0.98 (0.75-1.11) | fail (no gain) | 1.33 | 1.53 | 1.62 (1.19-1.68) | fail |
| S3 -> S4 SIMD | 1.30 | 1.18 | 1.26 (1.17-1.40) | fail | 1.58 | 1.61 | 1.57 (1.31-1.93) | fail |
| **S0 -> S4 cumulative** | **9.55** | 9.70 | 9.15 (8.09-10.76) | | **17.2** | 20.5 | 17.8 (13.9-23.6) | |

Each lever alone on top of S0:

| Lever alone | cycles ratio | paired (range) | wall ratio | paired (range) | verdict (cycles / wall) |
|-------------|-------------:|---------------:|-----------:|---------------:|-------------------------|
| fast engine (= S1) | 1.21 | 1.19 (1.01-1.38) | 1.21 | 1.18 (1.02-1.43) | fail / fail |
| memo | 1.05 | 1.02 (0.89-1.30) | 1.04 | 1.02 (0.88-1.29) | fail / fail (no gain) |
| parallel_map | 0.98 | 0.92 (0.88-1.48) | 4.80 | 4.69 (4.08-6.34) | fail / partial |
| SIMD vec_search | 1.06 | 1.04 (0.91-1.44) | 1.07 | 1.04 (0.90-1.41) | fail / fail (no gain) |

The product of the four "alone" ratios (1.21 x 1.05 x 0.98 x 1.06 = 1.3 in cycles) is far below the
measured cumulative 9.55x: on this program the levers do not act independently.

**Where the ladder stops.** One step passes (memo, 6.5-6.8x in both measures); every other step fails. In
cycles the ladder is 1.2x -> 6.8x -> 0.9x -> 1.3x, 9.55x in total; in wall time 1.2x -> 6.7x -> 1.3x ->
1.6x, 17x in total. A 5x ladder over four steps would be 625x; the measured program reaches 9.5x
(cycles) and 17x (wall), about one rung.

Why, from a phase split (diagnostic run made after the timed run, not pre-registered: each phase cut out
into its own program, 3 rounds, median cycles / wall, start-up included in every column):

| Variant | start-up + build docs | records | scoring | retrieval |
|---------|----------------------:|--------:|--------:|----------:|
| S0 | 187 / 0.28 s | 612 / 0.34 s | 47752 / 16.35 s | 3787 / 1.52 s |
| S1 | 306 / 0.31 s | 448 / 0.30 s | 45088 / 15.58 s | 3076 / 1.04 s |
| S2 | 207 / 0.28 s | 420 / 0.27 s | 3345 / 1.11 s | 3180 / 1.03 s |
| S3 | 213 / 0.27 s | 351 / 0.27 s | 4046 / 0.48 s | 3381 / 1.14 s |
| S4 | 251 / 0.30 s | 363 / 0.29 s | 4133 / 0.43 s | 1614 / 0.55 s |
| S0 with param slots on | 300 / 0.26 s | 488 / 0.26 s | 42569 / 14.70 s | 3613 / 1.26 s |

1. **Memo depends on the fast engine.** `KILLER_NO_PARAM_SLOTS` (one of the S0 switches) makes `parts`
   ineligible for the cache: `memo_stats("parts")` reports `memoized: false` with it and `memoized: true`
   with each of the other eleven switches alone. So "memo alone on S0" is no memo at all (1.02x), and the
   memo factor appears only after S1. The two levers are not independent: one is a precondition of the
   other.
2. **The fast engine is small here (1.2x)** because 86% of S0 is the scoring phase, whose cost is the
   exponential `parts` recursion; IC, slots and A3 make each call a little cheaper, they do not remove
   calls. There is no switch to turn the JIT off (see the design), so the JIT's own factor is not in this
   ladder: it is on in every variant.
3. **Memo removes almost all of the dominant phase** (scoring 45.1 -> 3.3 Gcyc, 13.5x on that phase), so
   after S2 the program is no longer dominated by one phase: scoring 3.3, retrieval 3.2, records 0.4 Gcyc
   (each column includes about 0.2 Gcyc of start-up). Every later lever acts on only part of what is left (Amdahl's law).
4. **parallel_map after memo costs cycles.** Each worker has its own VM and its own memo cache
   (`VirtualMachine::memo`, per VM), so the 40 distinct `parts` results are computed again on up to 8
   threads, and the globals are copied once per worker: scoring cycles rise 3.3 -> 4.0 Gcyc while its
   wall time falls 1.11 -> 0.48 s. Without memo (L_par) the same lever gives 4.7-4.8x wall on all 8 CPUs
   at equal cycles, which is the thread lever working as it should; after memo it has only about a third
   of the program left to parallelise.
5. **SIMD halves the retrieval phase only** (3.4 -> 1.6 Gcyc): the 1500 x 256 query vectors are still
   built element by element in the interpreter, and the scalar kernel was already native code. Alone on
   S0 that phase is 7% of the run, hence 1.04x; on top of S3 it is about half the run, hence 1.26x.

So the ladder stops after one rung: the levers either depend on each other (memo needs the fast engine's
parameter slots), work against each other (per-worker memo caches under `parallel_map`), or act on a
phase that is only a fraction of what remains. Compounding the factors would need each lever to remove
5x from the **whole** remaining time, which on this program none of the levers after memo can.

**Noise.** The machine ran other builds and agents during the run. Per-variant spread
(max - min) / median was 41-63% in cycles and 44-77% in wall time. Most of it is a slow drift: rounds 6-8
were 25-40% slower than rounds 0-5 for every variant (S0 cycles per round: 50.9, 51.6, 53.1, 58.6, 55.6,
50.1, 63.9, 72.4, 72.8 Gcyc). The per-round paired ratios cancel most of that drift and are much tighter
(memo 4.6-8.3x, SIMD 1.17-1.40x, S0 -> S4 8.1-10.8x). Read every ratio as +-20%; the verdicts do not
depend on it: no failing step is within 20% of 2x. Memo passes on the medians and min-based ratios; in
its single worst paired round it was 4.62x (cycles) and 4.20x (wall), just under 5x.

**S5, the AI cache, was not run**, for the reason given in the design.

**Gates.** `cargo fmt --check` (no Rust code added), `python docs/check_links.py` (0 broken),
`cargo test --offline --test source_hygiene` (pass); no test scans `bench/`.
## #95: http_download and the llm.rs web lookups in-process

Debug builds of killer_super (Windows, the machine shared with another agent's builds), before = the first #95 commit
(2e7ecc9: http_download and the web lookups still started curl), after = the #95 tip. bench/http95_bench.py, 5 alternating
rounds per set, two sets back to back, medians (range). Tree CPU and process count from a Windows job object, so curl
children are counted; CPU time moves in 15.6 ms steps.

- download: one `http_download` of a 5 MB file (Content-Length) from a local Python HTTP server;
- web x20: 20 `native_think("Who is ...?")` calls, one DuckDuckGo instant-answer lookup each, answered by a local
  HTTPS mock behind a local CONNECT proxy (HTTPS_PROXY, test CA in CURL_CA_BUNDLE and, for curl, a .curlrc).

| set | case | build | wall s | tree CPU s | processes |
|---|---|---|---|---|---|
| 1 | download | before | 0.253 (0.200-0.871) | 0.172 (0.156-0.234) | 2 |
| 1 | download | after | 0.176 (0.137-0.290) | 0.109 (0.094-0.125) | 1 |
| 1 | web x20 | before | 5.920 (5.591-17.297) | 4.562 (4.125-5.844) | 21 |
| 1 | web x20 | after | 0.303 (0.199-0.449) | 0.109 (0.094-0.125) | 1 |
| 2 | download | before | 0.217 (0.177-0.226) | 0.219 (0.141-0.234) | 2 |
| 2 | download | after | 0.113 (0.092-0.124) | 0.078 (0.062-0.109) | 1 |
| 2 | web x20 | before | 5.569 (5.417-5.976) | 4.938 (4.750-5.141) | 21 |
| 2 | web x20 | after | 0.177 (0.147-0.178) | 0.141 (0.094-0.156) | 1 |

Every run produced the right result (the 5 MB file at its full size; 20 of 20 answers, 20 requests at the mock). The web
lookups were one curl process each (0.27-0.28 s wall and 0.22-0.24 s tree CPU per lookup in these sets); now one process serves all 20
over a kept connection. The download saves the curl start; the transfer itself is local and small.
## #94b: hidden classes (shapes) and a light call for leaf methods (cycles, 2026-12-08)

Release `killer_super`, old = 54a501f, new = branch wt-hc94. Child CPU cycles (QueryProcessCycleTime, Mcyc)
including start-up; each round runs both sides once per program, the order alternating per round, after one
warm-up run each; median and min. The machine was shared with another agent's builds and tests: medians of one
pair moved by up to 40% between sets, and an A/A set of the old binary (31 rounds) gave medians 1.007 / 1.011 /
1.013 and mins 1.026 / 1.036 / 0.995 on m_inc / method_read / obj_methods. Micro-programs: m_inc = 3M `c.inc()`
(the obj_methods class); field_read / method_read = the `vm_run_object_field_read_10000` /
`vm_run_object_method_read_10000` programs of benches/vm_runtime.rs with 2M iterations, run as processes.

Bytecode of `inc()` (`this.n = this.n + this.step`): `ConstStr("n")`, `LoadSlotField(n)`, `LoadSlotField(step)`,
`Add`, `IndexWriteSlot`, `ConstNull`, `Ret`; the caller runs `ForNextSlot`, `LoadSlot`, `CallMethodDynamic`,
`Pop`, `Jump`: 12 dispatches per call.

Upper-bound prototype first (one binary, temporary `KILLER_HCP` bits, not committed; HCP=0 vs bits, 15 rounds
unless noted, med / min ratios; two 15-round
HCP=0 / HCP=0 sets of the same binary gave m_inc 1.027 / 0.974 and 1.007 / 0.999, method_read 0.994 / 0.983
and 1.046 / 1.029, obj_methods 0.960 / 0.922):

| bits | what it skipped | m_inc | method_read | obj_methods |
|------|-----------------|-------|-------------|-------------|
| 3 | field read and write at a cached position with no check at all (more than a shape check can save) | 1.089 / 1.097, 1.174 / 1.030 | 0.989 / 1.059, 1.077 / 1.084 | (wrong answers: the bound is unsafe) |
| 4 | the class compare of the method cache | 0.936 / 0.945, 0.933 / 1.002; 21 rounds 0.930 / 0.954 | 0.879 / 0.940, 1.129 / 0.962; 1.020 / 1.012 | 0.990 / 0.986; 0.897 / 0.961 |
| 8 | light call (the shipped design) | 0.943 / 0.882, 0.951 / 0.977; 21 rounds 0.982 / 0.937 | 0.941 / 0.911, 0.850 / 0.991; 1.047 / 0.944 | 0.954 / 0.943; 0.874 / 0.953 |
| 15 | all | 0.984 / 0.980; 11 rounds 0.928 / 1.003 | 0.935 / 0.971; 0.823 / 0.928 | - |

Field shapes were therefore not built: even reading and writing a field with no check at all was not faster
(a small object's field is already found with one key compare, and the extra code in the hot instruction arms
cost as much as it saved). The class id for the method cache was built (a process-wide id per class name
carried in the object handle, compared instead of the class name, `KILLER_NO_SHAPES`), measured on its own in
the same binary (31 rounds, off / on): m_inc 1.027 / 0.975, method_read 0.991 / 0.955, obj_methods 1.023 /
0.967, recursion_objects 0.986 / 0.985: no gain above the noise, reverted.

| Commit | Change | Measured |
|--------|--------|----------|
| 3e7fff2 | design (docs/ARCHITECTURE.md) | - |
| af163b6 | light method call (`KILLER_NO_LEAF_CALLS=1`) | same binary (with the class id), off / on, 15 rounds: m_inc 0.931 / 0.982, method_read 0.970 / 1.018, obj_methods 0.964 / 0.955; 31 rounds: m_inc 0.958 / 0.942, method_read 0.968 / 0.989, obj_methods 0.962 / 0.956 |

Final old (54a501f) / new (af163b6), 11 alternating rounds (Mcyc):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| closures | 646.6 | 635.3 | 0.983 | 604.7 | 591.0 | 0.977 |
| dict_ops | 779.4 | 768.5 | 0.986 | 708.2 | 734.3 | 1.037 |
| json_bench | 444.5 | 447.9 | 1.008 | 388.9 | 397.3 | 1.021 |
| list_comp | 672.7 | 672.6 | 1.000 | 640.1 | 627.2 | 0.980 |
| list_ops | 671.3 | 701.8 | 1.046 | 621.0 | 633.5 | 1.020 |
| memo_recursion | 184.6 | 175.9 | 0.953 | 149.8 | 152.2 | 1.016 |
| nested_data | 732.1 | 753.8 | 1.030 | 682.8 | 679.0 | 0.994 |
| obj_methods | 786.3 | 706.5 | 0.898 | 688.9 | 685.6 | 0.995 |
| parallel_map | 474.8 | 470.6 | 0.991 | 436.6 | 443.6 | 1.016 |
| parallel_spawn | 488.2 | 471.5 | 0.966 | 446.8 | 441.5 | 0.988 |
| parallel_work | 486.8 | 535.2 | 1.099 | 429.1 | 424.2 | 0.988 |
| rag_pipeline | 348.3 | 323.5 | 0.929 | 282.1 | 289.8 | 1.028 |
| recursion_global | 178.9 | 193.6 | 1.082 | 156.2 | 158.3 | 1.014 |
| recursion_objects | 696.7 | 706.8 | 1.015 | 632.8 | 617.0 | 0.975 |
| recursion_pure | 175.8 | 172.4 | 0.980 | 139.2 | 147.9 | 1.062 |
| sorted_key | 308.7 | 379.6 | 1.230 | 294.9 | 297.8 | 1.010 |
| split_join | 458.8 | 417.8 | 0.911 | 380.4 | 378.2 | 0.994 |
| str_concat | 249.4 | 260.6 | 1.045 | 197.6 | 206.0 | 1.043 |
| str_index | 241.5 | 236.3 | 0.978 | 200.9 | 194.7 | 0.969 |
| str_index_long | 264.1 | 263.8 | 0.999 | 204.8 | 197.2 | 0.963 |
| str_index_unicode | 184.2 | 212.2 | 1.152 | 159.3 | 164.5 | 1.033 |
| try_catch | 330.7 | 341.7 | 1.033 | 283.5 | 280.3 | 0.989 |
| vector_math | 415.9 | 438.7 | 1.055 | 374.2 | 373.3 | 0.998 |
| word_freq | 706.1 | 686.8 | 0.973 | 580.6 | 591.6 | 1.019 |
| fib30 | 171.3 | 162.7 | 0.950 | 144.5 | 138.9 | 0.962 |
| while10m | 1473.5 | 1527.7 | 1.037 | 1347.1 | 1342.3 | 0.996 |
| p1 | 175.5 | 157.8 | 0.899 | 140.6 | 141.6 | 1.007 |
| m_inc | 1336.1 | 1201.5 | 0.899 | 1157.4 | 1100.6 | 0.951 |
| field_read | 688.2 | 663.1 | 0.964 | 551.1 | 570.2 | 1.035 |
| method_read | 873.4 | 889.2 | 1.018 | 811.1 | 764.4 | 0.942 |
| fib30 (KILLER_MEMO=0) | 234.4 | 231.6 | 0.988 | 170.1 | 162.1 | 0.953 |
| memo_recursion (KILLER_MEMO=0) | 565.7 | 586.4 | 1.037 | 485.5 | 496.1 | 1.022 |

Every program printed the same output with both binaries. Rows above 1.05 re-run (15 rounds, same pair):
list_ops 1.015 / 0.988, parallel_work 0.987 / 0.971, recursion_global 0.974 / 1.022, sorted_key 1.073 / 1.001
and then (21 rounds) 0.998 / 0.985 (an A/A set of the old binary on sorted_key in the same minutes: 1.081 /
1.061), str_index_unicode 1.026 / 0.950, vector_math 0.931 / 0.989, recursion_pure 0.917 / 0.991, str_concat
0.956 / 1.021, recursion_objects 1.048 / 1.001 and then 1.007 / 1.012. The object rows in the same re-run:
obj_methods 0.922 / 0.960, m_inc 0.981 / 0.937, method_read 0.890 / 0.943. None is repeatably more than 5%
slower. The method-call rows gain about 4-8% in medians and 4-6% in mins across sets, close to the noise of
this machine; nothing else moved.

Killer/Python after #94b (`bench/run.py -n 11 --warmup 1 --alternate --bin <af163b6>`, cycles, spread =
(max - min) / median): obj_methods 1.35 (Python spread 39%, Killer 22%; min/min 1.35), nested_data 1.36 (21%,
11%; 1.39), closures 1.28 (19%, 12%; 1.31). After #94 the same targets were obj_methods 1.35, nested_data 1.27,
closures 1.25: obj_methods is within that noise band and still slower than CPython.

What is left: the per-call work is now the dispatch of 12 instructions plus the method cache probe (a hash of
the instruction index) and the frame; fewer dispatches need fused instructions (for example
`ConstStr(k) ... IndexWriteSlot` as one field store, and `ConstNull; Ret` + `Pop`), not a different object
layout.

Gates: `cargo test --lib --tests --no-fail-fast` 4519 passed, 0 failed (with the 6 of tests/leaf_calls.rs);
parity 166/166 with the debug build by default, `KILLER_MEMO=0`, `KILLER_NO_IC=1`, `KILLER_NO_FIELD_SIZING=1`
and `KILLER_NO_LEAF_CALLS=1`; `docs/check_examples.py` 78 examples, 0 failed; `docs/check_links.py` 0 broken;
`cargo fmt --check`; `cargo clippy --all-targets --locked -- -D warnings` with default features and with
`--no-default-features` (Rust 1.96).
## #96b: shared memo results for parallel_map workers (measured, not shipped; 2026-12-09)

Question (speed ladder, run 1, finding 4): `parallel_map` workers each have their own VM and memo cache, so
memoized work is redone per worker; on run 1 the scoring phase rose from 3.3 to 4.0 Gcyc under
`parallel_map`. Would a table shared by the workers lower the cycles?

**Built (then reverted).** One `purity::SharedMemo` per `parallel_map` call, handed to every worker VM
after `prepare_task_jit`: 16 lock stripes by FNV hash of the key, keyed by (cache id, scalar arguments)
exactly like the per-VM keys, valid only for the `memo_uid` of the program it was made for (every worker
runs the same `Arc<Program>`, so `MemoSpec::id` names the same function in every worker; no program-level
id was needed). Only `Send` scalars (null, number by bit pattern, integer, bool, `KStr`) as keys and
results, `BigInt` stays per VM; a local miss looks in the table, a local `finish` (a call that returned,
so never an error) publishes; every entry counted against `KILLER_MEMO_MAX_MB` and capped at
`KILLER_MEMO_MAX_ENTRIES`; a worker whose automatic cache was switched off neither read nor wrote it; the
table and its bytes were dropped when the call ended. Switch `KILLER_NO_SHARED_MEMO=1`. Its tests (same
output with sharing on, off and `KILLER_MEMO=0`; an error raised in a cached function on every call is
never cached or shared; a function reading a global is never memoized; `KILLER_MEMO_MAX_MB=0`,
`KILLER_MEMO_MAX_ENTRIES=2` and `16`; 64 threads and a nested `parallel_map`) passed in a debug build.

**Upper bound first** (release build with only the JIT switch added, phase programs cut out of
`bench/ladder.killer`, default engine, 5 alternating rounds, median Mcyc): scoring with `map` 3678,
with `parallel_map` 3587; with the 3000-step loop removed (LOOP = 0, so only `parts` and the
`parallel_map` machinery are left) `map` 315 and `parallel_map` 326. All that per-worker memo refills,
thread start and copied globals can cost here is the 10-40 Mcyc difference of the LOOP = 0 pair, about
1% of the phase. The scoring phase did not rise under `parallel_map` in these runs (3.68 -> 3.59 Gcyc);
its cycles are the 6 million interpreted iterations of the loop in `work` (`work` calls the cached
`parts`, so the function JIT does not compile it), not memo misses.

**Measured** (release build with the table, same binary, `KILLER_NO_SHARED_MEMO=1` vs default, alternating
rounds, Mcyc; "paired" = median and range of the per-round ratios own / shared):

| program | rounds | shared median | own median | paired own / shared |
|---------|-------:|--------------:|-----------:|---------------------|
| ladder S3 (`parallel_map`, memo on, SIMD off) | 15 | 7766 | 7679 | 0.980 (0.901-1.354) |
| ladder S3, an earlier set | 9 | 8248 | 8138 | - |
| scoring phase with `parallel_map` | 9 | 4284 | 4135 | - |
| scoring phase plus the 3000 `Doc` globals | 9 | 4172 | 4278 | - |
| memo-heavy: 64 items of `parts(300 + i % 4, 80)` | 15 | 899 | 1077 | 1.124 (0.821-1.830) |

On the ladder the shared table changes nothing above the noise (own / shared 0.98 paired, and the other
sets split both ways). It saves cycles only on a program whose workers each refill a large cache (12% on
the memo-heavy one, with a wide range): the workers start together and all miss the same sub-results
before any of them has returned one, so even there most of the refill stays. The rule for this lever was
"ship only if the cycles go down" on the program it was meant for; on the ladder they did not, so the table
was reverted and `KILLER_NO_SHARED_MEMO` does not exist. The ladder's `parallel_map` step is limited by the
interpreted loop in `work` and by the cores it runs on, not by memo misses.
## Speed ladder experiment, run 2 (with a JIT-off switch; 2026-12-09)

Run 1 (section "Speed ladder experiment" above) had no switch that turns the JIT off, so its "everything off"
step S0 still ran the loop JIT and the function JIT. Its three follow-ups were done first (#96):

1. `KILLER_NO_JIT=1` turns both JIT tiers off on every path into them (commit "#96: KILLER_NO_JIT=1 ...").
2. A memo table shared by the `parallel_map` workers was built, measured and **not shipped** (section "#96b"
   above: no cycle change on the ladder).
3. The f32 vectors of phase 3 are built on the function JIT in a **variant program**,
   `bench/ladder_vec.killer` (same job and printed lines; the formulas move into two pure fill functions).
   `bench/ladder.killer` is unchanged and is the measured program below.

**Design: the same as run 1**, with these changes, fixed before the timed runs:

* S0 additionally sets `KILLER_NO_JIT=1` and `KILLER_NO_LEAF_CALLS=1` (the #94b switch that did not exist
  at run 1), so S0 is "every optimization switch off" again. S1 turns all of them back on, so the S0 -> S1
  step is now "fast engine **including the JIT**".
* One more lever alone: `L_jit` = S0 with only `KILLER_NO_JIT` removed (all other switches still off, memo off,
  `map`, SIMD off). It is run 1's S0 on the new binary.
* The same criteria per step: pass >= 5x, partial 2-5x, fail < 2x, in cycles (QueryProcessCycleTime of the
  child, all threads) and in wall time; ratio = median of the previous step / median of this step.

**Deviation from the method (decided after the first S0 run, before any other run of the slow variants).**
Without the JIT, S0 takes about 1.9 Tcyc and 18 minutes per run (run 1's S0: 56 Gcyc, 19 s), because the
tree recursion `parts` and the loop in `work` are then interpreted; the first attempt of the driver was
killed by `bench/run.py`'s 300 s child timeout. Nine alternating rounds of the four variants that have the
JIT off (S0, L_memo, L_par, L_simd) would take about 12 hours. So the variants were run in two sets on the
same binary, back to back:

* fast set: S1, S2, S3, S4, L_jit; one warm-up, 9 rounds, forward / reverse order alternating, as in run 1
  (`python bench/ladder_bench.py -n 9 --warmup 1 --only S1 S2 S3 S4 L_jit`);
* slow set: S0, L_memo, L_par, L_simd; no warm-up, **1 round** (`-n 1 --warmup 0 --only S0 L_memo L_par
  L_simd`), plus a second S0 run at the end of the session (`-n 1 --warmup 0 --only S0`).

So the steps that involve the slow variants are ratios of single runs (S0: two), have no paired
per-round ratio, and cross the two sets. `bench/ladder_bench.py --timeout` (default now 3600 s) was added for
them. Every run printed the same four lines as run 1 (`records: 23992880`, `scores: 100090272`,
`retrieval: 158543840`, `doc hits: 24644`); the driver checks it.

**Binary and machine.** Release `killer_super` built from ee0038a (`cargo build --release --offline`; the
later commits of this series change only `bench/` and docs), 8 logical CPUs. The machine was shared with
other agents' builds and tests throughout (up to a dozen `rustc` processes at once): wall times were noisy in
both sets (see Noise below; L_simd, with 2% fewer cycles than S0, finished in 823 s against S0's 1074 s);
cycles are the steadier measure here.

### Results (release `killer_super` from ee0038a, 8 logical CPUs, 2026-12-09)

| Variant | What | runs | cycles median (Mcyc) | min | spread | wall median (s) | min | spread |
|---------|------|-----:|---------------------:|----:|-------:|----------------:|----:|-------:|
| S0 | every switch off, now including the JIT | 2 | 1879061 | 1836137 | 5% | 920.32 | 766.93 | 33% |
| S1 | + fast engine (JIT, IC, slots, A3, ...) | 9 | 34909 | 33527 | 10% | 14.41 | 12.66 | 29% |
| S2 | + memo | 9 | 5703 | 5154 | 15% | 2.87 | 1.80 | 92% |
| S3 | + parallel_map | 9 | 5647 | 5104 | 17% | 1.82 | 1.17 | 97% |
| S4 | + SIMD vec_search (= default engine) | 9 | 4339 | 3981 | 15% | 1.34 | 0.80 | 189% |
| L_jit | S0 + JIT alone | 9 | 40824 | 39733 | 9% | 16.42 | 14.64 | 33% |
| L_memo | S0 + memo alone | 1 | 2007383 | | | 1301.93 | | |
| L_par | S0 + parallel_map alone | 1 | 3298577 | | | 360.05 | | |
| L_simd | S0 + SIMD alone | 1 | 1890690 | | | 823.44 | | |

S0's two runs: 1921985 Mcyc / 1073.71 s and 1836137 Mcyc / 766.93 s (median of two = their mean).

Steps (ratio = previous / this; "paired" = median and range of the 9 per-round ratios, only where both
variants are in the fast set):

| Step | cycles ratio (median) | min-based | paired (range) | verdict | wall ratio (median) | min-based | paired (range) | verdict |
|------|----------------------:|----------:|---------------:|---------|--------------------:|----------:|---------------:|---------|
| S0 -> S1 fast engine incl. JIT | 53.8 | 54.8 | - | **pass** | 63.9 | 60.6 | - | **pass** |
| S1 -> S2 memo | 6.12 | 6.51 | 6.13 (5.91-6.69) | **pass** | 5.01 | 7.04 | 5.27 (3.80-7.49) | **pass** |
| S2 -> S3 parallel_map | 1.01 | 1.01 | 1.01 (0.98-1.05) | fail (no gain) | 1.58 | 1.54 | 1.54 (0.96-2.05) | fail |
| S3 -> S4 SIMD | 1.30 | 1.28 | 1.31 (1.15-1.35) | fail | 1.36 | 1.47 | 1.40 (0.84-2.20) | fail |
| **S0 -> S4 cumulative** | **433** | 461 | - | | **689** | 961 | - | |

Each lever alone on top of S0 (single runs against S0's median of two, except L_jit):

| Lever alone | cycles ratio | wall ratio | verdict (cycles / wall) |
|-------------|-------------:|-----------:|-------------------------|
| JIT (L_jit, 9 runs) | 46.0 | 56.0 | pass / pass |
| fast engine incl. JIT (= S1) | 53.8 | 63.9 | pass / pass |
| fast engine on top of the JIT (L_jit -> S1, paired not available: different variants' rounds) | 1.17 | 1.14 | fail / fail |
| memo | 0.94 | 0.71 | fail / fail (no gain: memo is ineligible without parameter slots, as in run 1) |
| parallel_map | 0.57 | 2.56 | fail / partial |
| SIMD vec_search | 0.99 | 1.12 | fail / fail (no gain) |

**Compared with run 1** (same program, same printed lines; run 1 = release dd63f62, run 2 = release ee0038a):

| Step | run 1 cycles | run 1 wall | run 2 cycles | run 2 wall |
|------|-------------:|-----------:|-------------:|-----------:|
| S0 -> S1 | 1.21 fail | 1.21 fail | **53.8 pass** | **63.9 pass** |
| S1 -> S2 memo | 6.75 pass | 6.74 pass | 6.12 pass | 5.01 pass |
| S2 -> S3 parallel_map | 0.90 fail | 1.33 fail | 1.01 fail | 1.58 fail |
| S3 -> S4 SIMD | 1.30 fail | 1.58 fail | 1.30 fail | 1.36 fail |
| S0 -> S4 | 9.55 | 17.2 | **433** | **689** |
| S4 (absolute) | 5824 Mcyc | 1.08 s | 4339 Mcyc | 1.34 s |

The steps after S1 are the same as in run 1 within the noise (memo passes, `parallel_map` and SIMD fail);
what changed is S0. Run 1's S0 had the JIT on, and the JIT is the largest single lever of this program:
46x in cycles alone (run 2's L_jit, 40.8 Gcyc, is the counterpart of run 1's S0, 55.6 Gcyc; the binary is
newer, #94b and later, and the machine load differed). The cumulative S0 -> S4 is 433x in cycles and 689x in wall time; it is
dominated by the first two rungs (53.8 x 6.12 = 329 of the 433). Read the S0 ratios with care: S0 is two
runs, the slow variants one run each, measured in a different set than S1-S4, under a load that moved
wall times of single runs by up to 40%.

**Two passing rungs, then the same stop.** In cycles the ladder is 53.8x -> 6.1x -> 1.0x -> 1.3x; in wall
time 63.9x -> 5.0x -> 1.6x -> 1.4x. With the JIT counted it climbs two rungs (both above 5x) instead of
one, and still stops at `parallel_map`, for the reasons of run 1 (Amdahl's law: after memo, scoring is
about a third of what is left, and its cost is the interpreted loop in `work`: with memo on, `work` calls a
cached function and is not compiled; the scoring phase cut to 50 items reports `jit_stats()["native_calls"]`
0 with memo on and 53 with `KILLER_MEMO=0`).

Why the JIT step is so large: without it, `parts` (exponential tree recursion, 2000 calls into it with 40
distinct argument pairs) runs in the interpreter; with it (L_jit, S1), `parts` runs natively, because memo
is off there (a memo target is never compiled, see ARCHITECTURE.md). A scaled check before the run (40 items
instead of 2000, the S0 switches with and without `KILLER_NO_JIT`, 1 run each) gave 51196 vs 1305 Mcyc, 39x.
So in this program the JIT and memo are two ways of removing the same cost (the `parts` recursion): JIT
makes each call cheap, memo removes the calls. Their product is not a rung each in general; here they
stack because memo also removes what the JIT left (S1 -> S2, 6.1x).

**`parallel_map` without the JIT** (L_par) costs 1.76x the cycles of S0 for 2.6x less wall time (8 workers
on the 8 logical CPUs; why each worker needs more cycles for the same work was not measured: slower cores
of this CPU (Intel family 6 model 189), shared caches and the machine's other load are candidates); with
the JIT (S2 -> S3) the cycles stay equal (1.01) and wall improves 1.5x.

**Variant program `bench/ladder_vec.killer`** (vectors built by JIT-compiled fill functions; same lines
printed), S1-S4, 9 alternating rounds after its own warm-up, run right after the slow set, same binary:

| Variant | cycles median (Mcyc) | min | wall median (s) | min |
|---------|---------------------:|----:|----------------:|----:|
| S1 | 36710 | 34230 | 17.75 | 13.94 |
| S2 | 5402 | 5020 | 4.10 | 2.13 |
| S3 | 5421 | 5257 | 2.70 | 1.37 |
| S4 | 4022 | 3854 | 2.67 | 0.81 |

Steps on the variant: S1 -> S2 6.80 (paired 6.82, 6.50-6.92), S2 -> S3 1.00 (0.99, 0.96-1.02), S3 -> S4
1.35 (1.33, 1.29-1.41) in cycles; wall 4.33 / 1.52 / 1.01 (the wall spread was 76-191% in this set). Its S4
is 4022 against the original's 4339 Mcyc (0.93, different sets); in the paired A/B of the commit that adds it
(default engine, 9 alternating rounds) the whole program was 0.90 (0.86-0.95) and the retrieval phase alone
0.72 (0.62-0.82) in cycles, with no wall-time gain above the noise. This is a gain of the variant program,
not of `bench/ladder.killer`, and it is not multiplied into the ladder above.

**Noise.** Spread (max - min) / median per variant: 9-17% in cycles in the fast set (run 1: 41-63%), but
29-189% in wall time (other agents' builds and test suites ran during the whole session). S0's two runs
differ by 5% in cycles and 33% in wall time. The verdicts do not depend on it: every passing step is above
5x in both measures and in its min-based ratio; every failing step is below 2x in both, except L_par's
wall (partial, 2.1-2.6x).

**S5, the AI cache, was not run** (as in run 1).

**Gates** for the series (#96, #96b, #96c and this text): `cargo test --lib --tests --no-fail-fast` 4540
passed, 2 failed under load (`http_health::a_full_queue_makes_readyz_503_but_healthz_stays_200`,
`mcp_hardening::killer_run_is_killed_when_it_exceeds_its_budget`; both pass alone: 5/5 and 11/11); parity
166/166 with the debug build by default, `KILLER_MEMO=0` (165/166 in a first run during the test suite, a
probe timed out; 166/166 on the rerun), `KILLER_NO_IC=1` and `KILLER_NO_JIT=1`; `docs/check_examples.py` 78
examples, 0 failed; `docs/check_links.py` 0 broken; `cargo fmt --check`; `cargo clippy --all-targets --locked
-- -D warnings` with default features and with `--no-default-features` (Rust 1.96).


## #94c fused field instructions (cycles, 2026-12-09)

Release `killer_super`, old = e01cdc4, new = branch wt-fused. Child CPU cycles (QueryProcessCycleTime, Mcyc)
including start-up; each round runs both sides once per program, the order alternating per round, after one
warm-up run each; median and min. The machine was shared with another agent's builds and tests: an A/A set of
the old binary (15 rounds) gave list_comp 1.023 / 1.015, recursion_global 0.986 / 1.000, recursion_pure 1.136 /
0.935 (med / min). Micro-programs: m_inc = 3M `c.inc()` with `this.n = this.n + this.step`, m_add1 = 3M
`this.n += 1`, method_read = 2M `c.read()` (`return this.value`, the benches/vm_runtime.rs program as a process).

Before: `inc()` ran `ConstStr("n")`, `LoadSlotField(n)` (+ the `GetField` / `CallMethodDynamic` it skips),
`LoadSlotField(step)`, `Add`, `IndexWriteSlot`, `ConstNull`, `Ret`, and the caller `Pop`: 7 dispatches in the
method and the `Pop` after it. Now (src/fused_fields.rs, look-ahead shortcuts that leave the rest of the
statement in place for every slow path):

| Commit | Change | Measured |
|--------|--------|----------|
| 41ffb99 | `SlotFieldUpdate`: `this.f = this.f <op> <const / slot / slot.field>` (`+`, `-`, `*`, also `+=`) in one instruction when the field and the right-hand side are numbers, the field written in place (one field lookup); `NullRet`: `ConstNull; Ret` of a light call (#94b) plus the caller's `Pop` (`KILLER_NO_FUSED_FIELDS=1` turns both off, `KILLER_NO_FUSED_RET=1` only `NullRet`) | old / new, 15 rounds: obj_methods 0.775 / 0.827, m_inc 0.654 / 0.669, m_add1 0.647 / 0.639, method_read 1.010 / 0.981, recursion_objects 0.994 / 1.007; same binary `KILLER_NO_FUSED_FIELDS` off / on, 15 rounds: obj_methods 0.783 / 0.746, m_inc 0.648 / 0.564, m_add1 0.650 / 0.626, method_read 0.976 / 1.022; `NullRet` alone (`KILLER_NO_FUSED_RET` off / on): obj_methods 0.974 / 0.945, m_inc 0.927 / 1.000, m_add1 0.947 / 0.981 |
| 88013df, reverted in 18f9095 | `SlotFieldRet`: `return this.f` of a light call in one instruction | `KILLER_NO_FUSED_RET` off / on, 15 rounds: method_read 0.993 / 0.981, obj_methods 0.985 / 1.082, m_inc 0.946 / 0.916; old / new: method_read 1.041 / 1.019. No gain, not kept |

Almost all of the gain is the field update: the statement is one dispatch, both reads and the write go to the
field entries directly, and the value is computed in place (no `Value` pushed, popped or cloned). `NullRet` is a
few percent on m_inc, close to the noise; it is kept because it is small and covered by the same tests.

Final old (e01cdc4) / new (1288da2 code = 18f9095), 11 alternating rounds (Mcyc):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| closures | 804.3 | 801.4 | 0.996 | 767.1 | 776.5 | 1.012 |
| dict_ops | 1053.9 | 1046.4 | 0.993 | 987.8 | 992.3 | 1.005 |
| json_bench | 535.9 | 537.6 | 1.003 | 504.6 | 503.7 | 0.998 |
| list_comp | 834.5 | 860.3 | 1.031 | 735.5 | 796.5 | 1.083 |
| list_ops | 801.4 | 812.5 | 1.014 | 750.5 | 768.5 | 1.024 |
| memo_recursion | 221.0 | 212.0 | 0.959 | 182.2 | 175.9 | 0.966 |
| nested_data | 906.2 | 893.9 | 0.986 | 839.3 | 852.6 | 1.016 |
| obj_methods | 919.2 | 730.3 | 0.795 | 877.9 | 697.1 | 0.794 |
| parallel_map | 685.1 | 695.9 | 1.016 | 563.2 | 594.0 | 1.055 |
| parallel_spawn | 710.7 | 741.1 | 1.043 | 628.2 | 579.5 | 0.923 |
| parallel_work | 688.1 | 701.5 | 1.019 | 599.2 | 612.5 | 1.022 |
| rag_pipeline | 404.1 | 404.5 | 1.001 | 370.4 | 374.5 | 1.011 |
| recursion_global | 233.6 | 248.0 | 1.061 | 214.7 | 223.8 | 1.043 |
| recursion_objects | 913.3 | 867.2 | 0.949 | 785.9 | 802.4 | 1.021 |
| recursion_pure | 198.2 | 214.6 | 1.083 | 186.0 | 182.3 | 0.980 |
| sorted_key | 436.7 | 434.7 | 0.995 | 406.6 | 418.9 | 1.030 |
| split_join | 521.0 | 521.9 | 1.002 | 487.3 | 494.7 | 1.015 |
| str_concat | 274.8 | 277.0 | 1.008 | 237.9 | 251.1 | 1.056 |
| str_index | 278.3 | 273.0 | 0.981 | 250.5 | 229.9 | 0.918 |
| str_index_long | 269.3 | 266.9 | 0.991 | 244.8 | 242.1 | 0.989 |
| str_index_unicode | 234.1 | 221.5 | 0.946 | 189.1 | 192.5 | 1.018 |
| try_catch | 388.2 | 375.5 | 0.967 | 323.9 | 318.6 | 0.984 |
| vector_math | 503.8 | 498.1 | 0.989 | 420.6 | 469.6 | 1.116 |
| word_freq | 797.2 | 795.6 | 0.998 | 751.8 | 749.3 | 0.997 |
| fib30 | 188.3 | 199.0 | 1.057 | 169.9 | 168.1 | 0.990 |
| while10m | 2805.3 | 2771.5 | 0.988 | 2741.3 | 2719.5 | 0.992 |
| p1 | 192.9 | 189.5 | 0.982 | 173.7 | 163.0 | 0.938 |
| m_inc | 1492.9 | 960.2 | 0.643 | 1363.4 | 913.0 | 0.670 |
| m_add1 | 1372.4 | 869.1 | 0.633 | 1279.9 | 821.2 | 0.642 |
| method_read | 1003.0 | 1014.5 | 1.011 | 968.5 | 964.2 | 0.996 |
| fib30 (KILLER_MEMO=0) | 250.9 | 246.9 | 0.984 | 233.7 | 217.6 | 0.931 |
| memo_recursion (KILLER_MEMO=0) | 669.5 | 658.9 | 0.984 | 636.8 | 632.0 | 0.992 |

Every program printed the same output with both binaries. Rows above 1.05 (list_comp min, recursion_global,
recursion_pure, str_concat min, parallel_map min, vector_math min, fib30 median) re-run with 15 rounds (same pair):
list_comp 1.005 / 1.011, parallel_map 1.027 / 1.025, recursion_global 1.001 / 0.904, recursion_pure 0.931 /
0.962, str_concat 0.969 / 1.062; none of them runs a fused instruction (no `this.f = this.f <op> x` and no light
call), and an earlier full set (old / 88013df) had vector_math 0.985 / 1.019, fib30 0.952 / 1.052, str_concat
1.000 / 1.008. None is repeatably more than 5% slower.

Killer/Python after #94c (`bench/run.py obj_methods -n 11 --warmup 1 --alternate --bin <new>`, cycles): obj_methods
1.06 (CPU 1.08, wall 1.17). After #94b it was 1.35 in cycles: obj_methods is now within about 6% of CPython in
cycles.

What is left: the method call itself (`CallMethodDynamic` with the cache probe and the frame) and the loop around
it; `return this.f` gains nothing from fusing the `Ret`.

Gates: `cargo test --lib --tests --no-fail-fast --offline` 4546 passed, 0 failed (with the 10 of
tests/fused_fields.rs); `cargo fmt --check`; `cargo clippy --all-targets --offline -- -D warnings` with default
features and with `--no-default-features` (Rust 1.96). Parity, check_examples and check_links were not run here.


## #97 nested_data and closures (cycles, 2026-12-09)

Release `killer_super`, old = e01cdc4, new = branch wt-slow (4e1660d). Child CPU cycles (QueryProcessCycleTime, Mcyc)
including start-up; each round runs both sides once per program, the order alternating per round, after one warm-up
run each; median and min. The machine was shared with other agents' builds (a release build took 17-39 minutes); an
A/A set of the old binary (11 rounds) gave nested_data 0.961 / 0.961 and closures 1.017 / 0.962, so differences
under about 5% are noise.

How the time was found (nothing of it committed): a temporary in-process sampler (a thread that suspends the
interpreter thread about once a millisecond and records its instruction address; suspending a thread of another
process is refused on this machine) in a release build with line tables, the addresses mapped to source lines
with dbghelp, plus micro-programs for each phase. Findings (old code):
* nested_data: start-up about 200 Mcyc, building the 100k rows about 410, the scan loop about 100, the grouping
  loop about 190 (CPython: 340 / 45 / 90 for the same phases). In the samples a quarter of the interpreter
  thread was inside ntdll (the heap: five allocations and one free per row, plus first-touch page faults), 9% in
  the cycle collector (two collections that put every record dict into a hash map of addresses), 6% in
  `BuildDict` (which first copied the pairs into a temporary vector), the rest spread over the instructions of
  the loops.
* closures: the first loop (`s = add5(s)`, 1M calls the function JIT runs) cost about 290 cycles per call, the
  `compose` loop about 950 per iteration. Copying function values was the largest single item: every
  `add5(s)` first copies the function onto the stack (two reference counts up, two down when the call
  consumes it), then the JIT gate, then the call. The interpreted call of `h` itself (frame, binding, `Ret`) was
  not the problem: a lighter call path for it (below) changed nothing measurable.

| Commit | Change | Measured (same binary, switch off / on, med / min) |
|--------|--------|----------|
| 4e1660d | a dict literal of up to 8 pairs is built straight into its map, no temporary pair vector (`KILLER_NO_DICT_BUILD=1`) | 21 rounds: nested_data 0.974 / 0.976; in the final binary 0.974 / 0.899 |
| 4e1660d | the cycle collector leaves out a container whose contents are all leaves; it cannot be on a cycle, so record dicts holding a list of numbers no longer enter the graph (`KILLER_NO_GC_SHALLOW=1`) | 21 rounds: nested_data 0.955 / 0.960; in the final binary 0.944 / 0.944 |
| 4e1660d | slot call: `LoadSlot(f)` holding a function, followed by up to three number reads (`LoadSlot` / `ConstNum`) and the `CallDynamic` that takes them, runs the function JIT right there without copying the function onto the stack; when the JIT declines, the stack is left as the instructions would have left it and the `CallDynamic` runs without asking the JIT again (`KILLER_NO_SLOT_CALLS=1`) | 21 rounds: closures 0.836 / 0.795, its first loop alone 0.758 / 0.774, the `compose` loop alone 0.954 / 0.880; in the final binary closures 0.815 / 0.800 |
| 7b0d364 | tests only | - |

All three together against all three off in one binary, 11 rounds: nested_data 0.900 / 0.875.

Tried and reverted (each measured in the same binary, switch off / on):
* `key in dict` with a string key answered where the two values lie on the stack instead of through the general
  builtin call: nested_data 0.992 / 1.018 (21 rounds). Noise.
* small dicts reject a key of another length or first byte before comparing the text (no `memcmp` call):
  nested_data 1.013 / 1.045 (21 rounds). Noise, if anything slower.
* `list[i]` / `dict[key]` read in place without popping both values: nested_data 0.987 / 0.951 (21 rounds),
  1.001 / 0.958 (31 rounds). Noise.
* a light call for function values (exact arity, read-only slot captures, scope-free body; `Ret` only pops the
  frame, as the light method call of #94b): closures 1.001 / 0.936, the `compose` loop 0.989 / 0.959 (31 rounds).
  Noise.
* a function body that contains `throw` (and otherwise only slot and stack work) treated as scope-free, so
  `risky(i)` in try_catch would need no call scope: try_catch 0.996 / 1.067 (21 rounds). No gain; the final
  old/new tables were measured with that switch set, which is exactly the reverted code.

Final old (e01cdc4) / new (4e1660d plus the reverted `throw` change switched off), 11 alternating rounds (Mcyc):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| closures | 655.9 | 488.2 | 0.744 | 620.3 | 470.6 | 0.759 |
| dict_ops | 863.8 | 816.3 | 0.945 | 760.2 | 738.4 | 0.971 |
| json_bench | 417.9 | 400.9 | 0.959 | 383.8 | 378.8 | 0.987 |
| list_comp | 698.6 | 800.8 | 1.146 | 654.8 | 656.2 | 1.002 |
| list_ops | 732.6 | 689.6 | 0.941 | 628.2 | 647.1 | 1.030 |
| memo_recursion | 226.1 | 171.6 | 0.759 | 149.4 | 158.3 | 1.060 |
| nested_data | 714.8 | 662.6 | 0.927 | 664.9 | 622.2 | 0.936 |
| obj_methods | 790.5 | 891.3 | 1.128 | 667.5 | 698.4 | 1.046 |
| parallel_map | 780.6 | 752.0 | 0.963 | 446.2 | 443.5 | 0.994 |
| parallel_spawn | 823.8 | 801.8 | 0.973 | 701.7 | 728.1 | 1.038 |
| parallel_work | 742.6 | 730.6 | 0.984 | 667.0 | 706.9 | 1.060 |
| rag_pipeline | 426.3 | 419.7 | 0.985 | 374.2 | 391.7 | 1.047 |
| recursion_global | 267.4 | 265.4 | 0.993 | 235.3 | 225.3 | 0.958 |
| recursion_objects | 930.5 | 939.1 | 1.009 | 892.5 | 884.0 | 0.990 |
| recursion_pure | 248.0 | 237.9 | 0.959 | 210.4 | 215.2 | 1.023 |
| sorted_key | 493.2 | 520.5 | 1.055 | 484.2 | 473.3 | 0.977 |
| split_join | 621.7 | 618.9 | 0.995 | 577.2 | 573.3 | 0.993 |
| str_concat | 351.9 | 338.1 | 0.961 | 315.8 | 297.9 | 0.943 |
| str_index | 329.1 | 328.4 | 0.998 | 297.0 | 289.2 | 0.974 |
| str_index_long | 314.9 | 331.8 | 1.054 | 294.5 | 308.5 | 1.048 |
| str_index_unicode | 279.8 | 272.8 | 0.975 | 240.3 | 239.9 | 0.998 |
| try_catch | 440.5 | 453.3 | 1.029 | 400.5 | 423.3 | 1.057 |
| vector_math | 603.0 | 599.5 | 0.994 | 567.2 | 563.2 | 0.993 |
| word_freq | 918.1 | 915.2 | 0.997 | 903.1 | 898.5 | 0.995 |
| p1 | 243.4 | 259.6 | 1.067 | 205.5 | 227.9 | 1.109 |

`p1` is `println(1)` (start-up). Every program printed the same output with both binaries. Rows above 1.05 re-run
with 21 rounds (same pair):

| program | old med | new med | new/old | old min | new min | min ratio |
|---------|--------:|--------:|--------:|--------:|--------:|----------:|
| list_comp | 884.5 | 890.2 | 1.006 | 823.2 | 830.1 | 1.008 |
| obj_methods | 966.2 | 957.3 | 0.991 | 908.0 | 911.0 | 1.003 |
| sorted_key | 477.2 | 486.7 | 1.020 | 442.1 | 445.9 | 1.009 |
| str_index_long | 320.7 | 318.4 | 0.993 | 294.2 | 289.7 | 0.985 |
| try_catch | 496.0 | 498.9 | 1.006 | 442.1 | 465.7 | 1.053 |
| memo_recursion | 270.0 | 261.9 | 0.970 | 236.5 | 227.8 | 0.963 |
| p1 | 259.1 | 255.4 | 0.986 | 230.7 | 222.2 | 0.963 |
| parallel_work | 1037.7 | 1055.8 | 1.017 | 898.5 | 900.1 | 1.002 |
| rag_pipeline | 604.5 | 580.3 | 0.960 | 552.3 | 553.4 | 1.002 |

None is repeatably more than 5% slower (try_catch min 1.053 with median 1.006 runs none of the changed paths;
memo_recursion and p1 were re-run for their min ratios). The targets: nested_data 0.927 / 0.936, closures 0.744 / 0.759.

Killer/Python after #97 (`bench/run.py -n 11 --warmup 1 --alternate --bin <new>`, cycles, spread =
(max - min) / median):

| Benchmark | Killer Mcyc | Python Mcyc | Killer/Python | min/min | Python spread | Killer spread |
|-----------|------------:|------------:|--------------:|--------:|--------------:|--------------:|
| str_concat | 415 | 13844 | 0.03 | 0.04 | 42% | 34% |
| memo_recursion | 366 | 6264 | 0.06 | 0.05 | 6% | 21% |
| recursion_pure | 322 | 1034 | 0.31 | 0.31 | 14% | 20% |
| rag_pipeline | 582 | 1603 | 0.36 | 0.34 | 9% | 13% |
| vector_math | 722 | 1954 | 0.37 | 0.37 | 8% | 16% |
| parallel_spawn | 1014 | 1832 | 0.55 | 0.54 | 12% | 20% |
| parallel_work | 973 | 1522 | 0.64 | 0.58 | 10% | 21% |
| list_ops | 975 | 1411 | 0.69 | 0.65 | 42% | 47% |
| json_bench | 602 | 774 | 0.78 | 0.77 | 13% | 15% |
| sorted_key | 635 | 764 | 0.83 | 0.87 | 19% | 14% |
| recursion_objects | 1209 | 1447 | 0.84 | 0.91 | 17% | 12% |
| str_index_unicode | 368 | 434 | 0.85 | 0.84 | 19% | 24% |
| str_index_long | 442 | 506 | 0.87 | 0.82 | 17% | 23% |
| str_index | 404 | 456 | 0.89 | 1.02 | 24% | 20% |
| recursion_global | 363 | 401 | 0.90 | 1.01 | 28% | 14% |
| parallel_map | 1106 | 1223 | 0.90 | 0.91 | 17% | 24% |
| closures | 765 | 793 | 0.96 | 0.98 | 9% | 12% |
| split_join | 779 | 800 | 0.97 | 0.99 | 14% | 11% |
| word_freq | 1189 | 1199 | 0.99 | 1.01 | 17% | 14% |
| try_catch | 614 | 584 | 1.05 | 0.99 | 16% | 22% |
| list_comp | 967 | 895 | 1.08 | 1.05 | 11% | 9% |
| dict_ops | 1230 | 1126 | 1.09 | 1.10 | 12% | 8% |
| nested_data | 1251 | 1141 | 1.10 | 1.08 | 8% | 10% |
| obj_methods | 1431 | 1048 | 1.37 | 1.35 | 8% | 12% |

Geometric mean over the 24 pairs 0.62, median 0.86. The machine was more loaded than for #94b (wall times 2-4x the
CPU times). For the targets: nested_data 1.36 after #94b, now 1.10 (min/min 1.08; Python spread 8%, Killer 10%),
so it is still slower than CPython but within about 10%; closures 1.28 after #94b, now 0.96 (min/min 0.98): about
equal to CPython. list_comp 1.08 and try_catch 1.05 were not changed (both inside their spreads of 9-22%).
obj_methods (1.37) is another agent's work item.

What is left:
* nested_data: allocation. Each row is still four heap blocks (the list's box and its elements, the dict's box
  and its entries) of about 530 bytes, and the system heap plus first-touch page faults are a quarter of the
  run. Fewer blocks per container (entries inline in the box for small dicts and lists) would change the
  layout of every dict, list and object; not done here.
* closures: the `compose` loop still copies `f` and `g` into the frame of `h` and again onto the stack for the
  two inner calls (only the inner `g(x)` matches the slot call pattern; `f(g(x))` has a call between `f` and its
  `CallDynamic`), and `h` itself is interpreted because its captures are functions, which the function JIT does
  not take.

Gates: `cargo test --lib --tests --no-fail-fast` 4549 tests, 4546 passed and 3 failed in the first full run under
heavy load: tests/panic_budget.rs (one `unreachable!` in the new slot-call code, replaced by a plain fallback),
tests/source_hygiene.rs (docs/OPERATIONS.md now lists the three switches) and the timing-based
`providers::an_unresponsive_provider_times_out` of tests/ai_integration_tests.rs; the three files rerun: all
passed (tests/fast97.rs 13 of 13). `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings` with default
features and with `--no-default-features` (Rust 1.96).

## Combined after #96, #94c and #97 (c29d330, cycles, 2026-12-09)

All three changes together, one release build of c29d330, `bench/run.py -n 11 --warmup 1 --alternate --bin <c29d330
killer_super.exe>`. The machine was busy (an empty program took 0.25-0.65 s of wall time for Python too, about ten
times its usual start-up), so the wall column is not used for any verdict; cycles count only the work done on the
CPU. The Verdict column printed by run.py uses wall time and is kept as printed.

| Benchmark | Killer (s) | Python (s) | Killer/Python wall | CPU | cycles | Verdict |
|-----------|-----------:|-----------:|-------------------:|----:|-------:|---------|
| recursion_global | 0.309 | 0.144 | 2.14 | 0.83 | 0.93 | Killer 2.1x slower |
| str_index_unicode | 0.341 | 0.188 | 1.81 | 1.00 | 0.92 | Killer 1.8x slower |
| try_catch | 0.318 | 0.192 | 1.66 | 1.00 | 1.07 | Killer 1.7x slower |
| str_index_long | 0.492 | 0.308 | 1.60 | 0.88 | 0.88 | Killer 1.6x slower |
| nested_data | 0.477 | 0.327 | 1.46 | 1.25 | 1.18 | Killer 1.5x slower |
| closures | 0.544 | 0.376 | 1.45 | 0.94 | 0.96 | Killer 1.4x slower |
| str_index | 0.544 | 0.403 | 1.35 | 0.71 | 0.87 | Killer 1.4x slower |
| dict_ops | 0.698 | 0.566 | 1.23 | 1.09 | 1.04 | Killer 1.2x slower |
| list_comp | 0.403 | 0.335 | 1.20 | 1.06 | 1.11 | Killer 1.2x slower |
| recursion_pure | 0.522 | 0.471 | 1.11 | 0.33 | 0.33 | Killer 1.1x slower |
| obj_methods | 0.310 | 0.288 | 1.08 | 1.21 | 1.04 | Killer 1.1x slower |
| word_freq | 0.599 | 0.557 | 1.07 | 1.00 | 1.02 | Killer 1.1x slower |
| recursion_objects | 0.569 | 0.547 | 1.04 | 0.95 | 0.90 | level |
| json_bench | 0.315 | 0.330 | 0.95 | 0.85 | 0.83 | level |
| sorted_key | 0.527 | 0.570 | 0.93 | 0.92 | 0.85 | Killer 1.1x faster |
| split_join | 0.564 | 0.635 | 0.89 | 1.00 | 0.99 | Killer 1.1x faster |
| list_ops | 0.475 | 0.599 | 0.79 | 0.72 | 0.70 | Killer 1.3x faster |
| parallel_work | 0.309 | 0.470 | 0.66 | 0.62 | 0.63 | Killer 1.5x faster |
| parallel_spawn | 0.339 | 0.530 | 0.64 | 0.54 | 0.58 | Killer 1.6x faster |
| rag_pipeline | 0.329 | 0.519 | 0.63 | 0.42 | 0.39 | Killer 1.6x faster |
| vector_math | 0.392 | 0.669 | 0.59 | 0.41 | 0.39 | Killer 1.7x faster |
| parallel_map | 1.001 | 3.195 | 0.31 | 0.89 | 0.91 | Killer 3.2x faster |
| str_concat | 1.567 | 5.609 | 0.28 | 0.04 | 0.04 | Killer 3.6x faster |
| memo_recursion | 0.320 | 1.753 | 0.18 | 0.06 | 0.06 | Killer 5.5x faster |

Geometric mean Killer/Python: cycles 0.63, CPU 0.64, wall 0.90.

The targets, Killer/Python cycles (after #94b, then each branch measured on its own, then now combined):
obj_methods 1.35, 1.06 (#94c), 1.04; closures 1.28, 0.96 (#97), 0.96; nested_data 1.36, 1.10 (#97), 1.18;
list_comp 1.09, 1.08, 1.11; try_catch 1.06, 1.05, 1.07. nested_data at 1.18 is inside the 1.08-1.18 spread seen
for it across sets; it stays the one clearly slower benchmark, with list_comp and try_catch close to level.

Open: wall time is well above the cycles ratio on short benchmarks (recursion_global 2.14 wall, 0.93 cycles;
str_index_unicode 1.81 / 0.92), so part of Killer's wall time is spent off the CPU (start-up, page faults or
scanning of a freshly built binary are candidates). It has to be measured on a quiet machine before anything
is changed.

## #98 wall above cycles on short programs (measured, not optimized; 2026-12-17)

Investigates the "Open" note above: on short benchmarks Killer's wall/Python ratio is well above its
cycles ratio (recursion_global 2.14 wall vs 0.93 cycles; str_index_unicode 1.81 / 0.92), so part of the
wall time is spent off the CPU. Measurement only: no engine code changed.

Method. Release `killer_super` built from 2bbf20a (CARGO_TARGET_DIR separate, CARGO_INCREMENTAL=0,
--offline); binary is 15 MB. Each command launched many rounds as a child process, timing wall
(perf_counter), child CPU (GetProcessTimes) and child cycles (QueryProcessCycleTime) - the same APIs
bench/run.py uses. Note bench/run.py calls `killer_super FILE --run` with no `-o`, which runs the program
in the in-process VM (src/bin/killer_super.rs ~line 294); it does NOT spawn a separate native executable,
so the measured cycles already include all of Killer's compute. Machine: 8 logical CPUs, Windows 11; the
quiet run below was at 1-min load ~5 (a shared build cache was active on the box, so medians carry some
upward noise - `min` is the least-preempted, most reliable figure).

Fixed-startup decomposition (40 rounds, quiet run), wall ms and child cycles (Mcyc = 10^6 cycles):

| command                                   | wall min | wall med | cyc min |
|-------------------------------------------|---------:|---------:|--------:|
| killer --version (startup, never enters VM) |     211 |      234 |     167 |
| killer tiny --run  (`println(1)`)           |     199 |      224 |     192 |
| killer medium --run (deep recursion 20000)  |     196 |      223 |     199 |
| python --version                            |      52 |       63 |     153 |
| python -c pass                              |      83 |      109 |     220 |
| python tiny (`print(1)`)                    |      89 |      112 |     224 |
| python medium (recursion 20000)             |      89 |      116 |     230 |

Discriminator - minimal binary vs Killer (25 rounds):

| command                          | wall min | wall med | cyc min |
|----------------------------------|---------:|---------:|--------:|
| hello.exe (125 KB rust, warm)    |     49.5 |     57.0 |      69 |
| hello.exe fresh copy (cold 1st)  |     49.2 |     64.6 |      66 |
| killer --version (15 MB)         |    196.1 |    213.8 |     181 |
| python --version                 |     51.7 |     56.4 |     142 |

Cold vs warm (fresh file copy, first run = cold): killer_super 15 MB fresh copy first run ~310 ms vs
its warm runs ~210 ms (a ~100 ms cold penalty); the 125 KB hello binary shows no cold penalty
(49.2 cold = 49.5 warm).

Findings.
1. Fixed per-launch start-up dominates short Killer programs. `--version` (which never touches the VM),
   `tiny`, and `medium` all land at ~210-235 ms median. Compiling and running both a trivial program and a
   20000-deep recursion in the VM is invisible next to start-up (cyc_min 167 / 192 / 199 Mcyc are within
   noise of each other), so for these sizes essentially all of Killer's wall time is start-up.
2. A minimal Rust binary (125 KB, same toolchain/CRT) and Python both launch in ~50 ms. Killer's 15 MB
   binary needs ~196 ms - about 146 ms more. Only ~40 ms of that is extra on-CPU (cyc 181 vs 69 Mcyc at
   ~2.8 GHz); about 106 ms is OFF the CPU.
3. That off-CPU cost scales with binary size, not with generic process creation: the 15 MB image has a
   ~100 ms cold first-run penalty while the 125 KB image has none. This points the off-CPU time at OS image
   mapping plus the AV minifilter inspecting the 15 MB image on every CreateProcess, with Killer's static
   /runtime init and the 512 MB-stack worker thread that `main()` spawns on every launch as smaller
   contributors.

Most likely cause. Killer's wall-above-cycles on short programs is a fixed ~150 ms per-launch start-up cost
that is largely OFF-CPU and driven by the 15 MB binary (image load + per-launch AV/minifilter inspection;
plus Rust runtime/static init and the big worker-thread stack). The actual compute is comparable to Python
(cycles ~0.9x), so over a ~110-150 ms short program this fixed overhead is the entire wall gap and produces
the 2.14x / 1.81x wall ratios. On longer programs it amortizes away (suite geomean wall 0.90).

Proposed fix (NOT implemented). Shrink `killer_super.exe`. `[profile.release]` already has opt-level=3,
lto="fat", codegen-units=1 but no `strip`, so the 15 MB binary still carries symbols. Adding
`strip = true` (or `strip = "symbols"`) should cut the on-disk/image size substantially and with it both the
warm per-launch image-map/AV cost and the ~100 ms cold-scan penalty. `panic` must stay `unwind` (the VM
catches script-induced Rust panics at its boundaries - see the comment in Cargo.toml and src/panic_guard.rs),
so panic=abort is not an option. Secondary follow-up to measure separately: reduce `main()`'s 512 MB
worker-thread stack reservation, or spawn the large-stack thread lazily only when a program actually recurses
deep. Re-measure the table above after any change; expect the killer start-up rows to drop toward the
~50 ms process floor.
