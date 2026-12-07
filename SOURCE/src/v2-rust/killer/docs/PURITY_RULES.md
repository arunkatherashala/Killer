# Purity and automatic memoization (track B1)

Status: implemented (`src/purity.rs`, hooks in `src/vm.rs` and `src/jit_fn.rs`). The behaviour that must not
change is locked by `tests/purity_memo.rs` (all 24 pass, including the two B1 enabled) and
`tests/memo_correctness.rs` (every program run with and without the cache, outputs compared). Where the
implementation differs from the original design, a **Deviation** note below says how and why.

## Goal

A function whose result depends only on its arguments can return a cached result for a repeated call.
Killer should find such functions itself and cache them where that pays off, so naive code like
`fib(n) = fib(n-1) + fib(n-2)` runs in linear time. A wrong "pure" verdict silently returns stale results,
so every rule below errs on the side of "impure". Missing a speed-up is acceptable; a wrong answer is not.

## 1. When a function is pure

A function is pure only if **all** of these hold. They are checked statically on its compiled bytecode.

1. **Allowlist, not denylist.** It calls only builtins on the pure allowlist (`PURE_BUILTINS`, kept next to
   `BUILTINS` in `src/compiler.rs`). The allowlist holds arithmetic and math (`abs`, `min`, `max`, `sqrt`,
   `floor`, ...), conversions (`str`, `int`, `float`, `bool`), and string or list functions that return new
   values (`len`, `upper`, `split`, `join`, `sorted`, ...). Any builtin not on the list counts as impure. That
   includes `print`, every file, network, process, time, random, environment, LLM and database builtin, and
   any builtin added later that nobody has classified.
2. **No writes outside its own frame.** It must not store to a global, store to a variable captured from an
   enclosing scope, or assign to a field or index of an object it did not create itself in this call.
3. **No reads of mutable outside state.** It must not read a global or captured variable that is ever
   assigned after its definition. Module constants assigned once, and functions, are fine.
4. **No method calls on unknown receivers.** A method call (`x.m()`) is impure unless the receiver is a
   value the function created in this call. A user class's methods can do anything.
5. **Every function it calls is pure** (transitively). Recursion is allowed: assume the function is pure
   inside its own body, then check it, so `fib` passes. Calls through a variable, a parameter or a
   decorator-rebound name count as impure, because the callee is not known statically.
6. **No `spawn`, channels, `await`, generators/`yield`, `@python` / `@lang` blocks or `eval`.**

How it is checked: `purity::scan_body` walks every instruction reachable from the function's first
instruction (following jumps, `for` loops and short-circuits, ending at `Ret` / `Throw`). Only an explicit list of
instructions is accepted: constants, frame-slot loads and stores (parameters and locals live in slots),
arithmetic and comparisons, jumps, `BuildArray` / `BuildDict`, index and field reads, slot index writes,
`for` / `range` loops, block scopes, static `Call` / `TailCall`, `CallBuiltin` / `CallBuiltinId` of a pure
builtin and `CallMethodDynamic` of a built-in string / list / dict method name (`PURE_METHODS`). Anything
else (any instruction added later included) is impure. Purity of callees is a greatest fixpoint over the
static call graph, so self- and mutual recursion pass.

- **Named variables:** every named read (`Load`) is impure unless the name is bound in the call's own scopes
  on every path to it (a `for` variable or `StoreLocal`; a dataflow over the block scopes checks this). Every
  named store (`Store`, `IndexWrite`, `BoxVar`) is impure. **Deviation:** rule 3 allowed module constants
  assigned once; the implementation treats every global read as impure (proving "assigned once, before any
  call" needs whole-program flow analysis; a missed speed-up is acceptable, a stale value is not).
- **Rebound globals and function values:** a call through a variable (`h(x)` where `h` is a global holding a
  function, a rebound name, a parameter) compiles to a named `Load` plus `CallDynamic`: impure. A static
  `Call` always enters the same code, whatever the name is rebound to later, so it cannot go stale
  (`tests/memo_correctness.rs` rebinds functions after they were cached).
- **Methods and closures** are never cached: method bodies read `this`; closure bodies read captures.
- **Method calls:** **Deviation:** rule 4 asked for "receiver created in this call". In a cached call every
  argument is a scalar and no accepted instruction creates an object, so no user object can exist in the
  frame; method calls are accepted only for the built-in method names in `PURE_METHODS`.
- In-place list builtins (`push`, `pop`, `insert`, `sort`, `reverse`) are on the allowlist: inside a cached call
  every list was built by the call itself.

Exceptions are fine. A pure function may raise, but a raised error is **never cached**: the next call runs
the body again and raises again (see the exceptions test).

## 2. When a pure function is cached

Being pure is necessary but not sufficient. Hashing the arguments costs time on every call, and caching a
function that is never called twice with the same arguments only slows it down.

- **Argument keys:** only calls whose arguments are all immutable scalars get cached: number, bool, nil,
  string, or a BigInt. Numbers are keyed by their bit pattern, so `0.0` and `-0.0` are distinct keys, and
  a NaN argument skips the cache. A list, dict, object or function argument skips the cache for that call,
  because it can be mutated between calls.
- **Which functions:** in the first version, only pure functions that call themselves at least twice in their
  body. That is the tree-recursion shape (`fib`, grid paths, partitions), where caching turns exponential
  time into polynomial time. Any other pure function is cached only with an explicit `@memo`.
- **Results:** only scalar results (number, bool, nil, string, BigInt, integer) are stored. A returned list or
  dict could be mutated by the caller and would then change the cached value; such calls simply run.
- **Keys:** at most 4 parameters (`purity::MAX_KEY`); a missing argument is keyed as `nil` because that is
  how it is bound (defaults are filled in by the body, so `f(1)` and `f(1, 2)` are different keys).
- **Adaptive switch-off (implemented, automatic caches only):** after every 4,096 lookups a function whose
  hit rate is under 1 in 8 has its cache dropped and switched off for the rest of the run on that VM, and the
  function JIT may compile it again. This bounds the cost for a pure divide-and-conquer function whose
  arguments never repeat. `@memo` caches are never switched off.

## 3. Bounds

- Each function has an LRU cache with a maximum entry count (default 100,000), and the whole process has a
  byte budget (default 64 MB, set with `KILLER_MEMO_MAX_MB`). When a cache is full, the least recently used
  entries are dropped. A cached value is a cheap clone (`Rc`), so the budget counts keys plus a fixed
  per-entry cost.
  **Deviation:** the LRU is approximate, with two generations: new entries go to a young table; when it holds
  half the cap it becomes the old table and the previous old table is dropped, and a hit in the old table moves
  the entry back. O(1) per operation, never more than the cap. When the process budget is reached a cache
  drops its old generation, and if that is not enough the result is not stored.
  `KILLER_MEMO_MAX_ENTRIES` changes the per-function cap.
- `@nomemo` on a function turns the cache off for that function, even if it is pure.
- `KILLER_MEMO=0` turns caching off for the whole process, as an escape hatch and for A/B benchmarks.
- `@memo` and `@nomemo` are compiler annotations, **not** decorators. They must never be resolved as a
  function named `memo` or `nomemo`. The decorator collector in `compile_block` (`src/compiler.rs`) has to
  intercept them first.

## 4. Interaction with the interpreter, the JIT and threads

- **Interpreter:** `Program::memo` maps the first instruction of each cached function to its `MemoSpec`. The
  `Call` arm checks `program.memo.is_empty()` first (one length test; programs without cached functions pay
  nothing else). For a cached target, `memo_call` builds the key from the arguments on the stack: a hit
  replaces them with the result; a miss enters the body like a normal call, marks the call-stack entry with
  `MEMO_CALL` (bit 61, next to `SCOPELESS_CALL`) and records `(depth, cache, key)`; `Ret` sees the mark and
  stores the result. An error unwinds the frame without `Ret`, so nothing is stored; the stale record is
  dropped by the next cached call or return at that depth. Only static `Call`s are looked up: a call through a
  function value (`map(fib, xs)`, `parallel_map(fib, ..)`) runs the body uncached, but the body's own calls
  are cached. Profiling turns the cache off (profiles show real calls).
- **JIT:** **Deviation:** native code never consults the cache. Instead `FnJit` refuses to compile a call to a
  cached function with all-number arguments (`memo_targets`), so such calls stay in the interpreter where the
  cache is; a call with an array argument (never cached) may still run natively, as before. Both paths
  compute the same value (the function is pure), so they cannot give different answers.
  A **miss** tries the JIT on the cached function itself before entering its body (Phase 2-3): when the body
  compiles (it calls no cached function, so in practice an `@memo` function with a loop), the native result is
  stored in the cache like an interpreted one. Before, every miss was interpreted.
- **Threads:** **Deviation:** the caches belong to the VM (`VirtualMachine::memo`) instead of a `thread_local!`.
  A VM never crosses threads, so nothing is shared, and a VM-owned cache can be reset with the program: it is
  keyed by `Program::memo_uid` and cleared by `run`, `prepare_task_jit` and `reset_for_reuse`, so a pooled task
  VM or a `parallel_map` worker always starts empty and a cache can never answer for a different program
  (in-process tests run many programs on one thread). The byte budget is process-wide (an atomic counter).

## 5. Gates for merging B1

- Every test in `tests/purity_memo.rs` passes, including the two `#[ignore]` tests B1 enables
  (`memo_cache_is_bounded`, `nomemo_opt_out`).
- The full suite, parity 166/166 and the docs checks are green.
- `bench/memo_recursion` shows the speed-up (`bench/recursion_pure` is too short to show it: process start-up
  is ~0.10 s of its 0.13 s). All other benchmarks show no slowdown, measured with
  `KILLER_MEMO=0` against the default, with alternating order and a warm-up run.
- The purity verdict for each function can be printed for review (`killer --explain-purity file.killer`,
  `--bytecode` also lists the instructions), with the reason for every impure verdict and for every pure
  function that is not cached. `memo_stats()` / `memo_stats("name")` report hits, misses and entries.
