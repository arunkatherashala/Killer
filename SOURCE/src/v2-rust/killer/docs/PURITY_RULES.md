# Purity and automatic memoization (design, track B1)

Status: design only. Nothing here is implemented yet. The behaviour that must not change is locked by
`tests/purity_memo.rs`; those tests pass before B1 and must still pass after it.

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
- **Later (adaptive):** sample the hit rate of the first N calls, and turn the cache off for a function whose
  hit rate stays under a threshold. This comes only with benchmark proof that it causes no slowdown elsewhere.

## 3. Bounds

- Each function has an LRU cache with a maximum entry count (default 100,000), and the whole process has a
  byte budget (default 64 MB, set with `KILLER_MEMO_MAX_MB`). When a cache is full, the least recently used
  entries are dropped. A cached value is a cheap clone (`Rc`), so the budget counts keys plus a fixed
  per-entry cost.
- `@nomemo` on a function turns the cache off for that function, even if it is pure.
- `KILLER_MEMO=0` turns caching off for the whole process, as an escape hatch and for A/B benchmarks.
- `@memo` and `@nomemo` are compiler annotations, **not** decorators. They must never be resolved as a
  function named `memo` or `nomemo`. The decorator collector in `compile_block` (`src/compiler.rs`) has to
  intercept them first.

## 4. Interaction with the JIT and threads

- A JIT-compiled pure function checks the cache at entry, in the same place the interpreter does, so the two
  paths cannot give different answers. If that is not possible in the first version, a cached function is
  not JIT-compiled.
- Caches are per thread (`thread_local!`), so no value is shared across OS threads. A `parallel_map` worker
  starts with an empty cache.

## 5. Gates for merging B1

- Every test in `tests/purity_memo.rs` passes, including the two `#[ignore]` tests B1 enables
  (`memo_cache_is_bounded`, `nomemo_opt_out`).
- The full suite, parity 166/166 and the docs checks are green.
- `bench/recursion_pure` shows the speed-up. All other benchmarks show no slowdown, measured with
  `KILLER_MEMO=0` against the default, with alternating order and a warm-up run.
- The purity verdict for each function can be printed for review (`killer --explain-purity file.killer`),
  with the reason for every impure verdict.
