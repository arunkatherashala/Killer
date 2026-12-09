# Architecture guide for contributors

Where things live in the `killer-native` crate (`SOURCE/src/v2-rust/killer`) and how a program gets from
text to output. Every statement here was checked against the source at the time of writing; file and
function names are given so you can check again. For the user-facing language see
[LANGUAGE.md](LANGUAGE.md). External crates are kept to a minimum: `libc` on Unix and the RustCrypto crates for cryptography (see [CRYPTO.md](CRYPTO.md)).

## Overview

```
.killer text
   |  compile_killer_subset(source)                       src/compiler.rs
   |    limits -> imports -> `//` hint -> testfw -> typecheck -> controlflow -> lambda
   |    -> sugar -> indentation -> polyglot -> ui sugar -> normalize_lines
   |    -> compile_normalized / compile_block  (text lines -> Instruction list)
   |    -> optimizer (peephole, old->new index map)
   v
Program { instructions, function_arities, function_names, method_bytecode, classes, live_vars, line_table }
   |  VirtualMachine::run(&program)                       src/vm.rs
   v
interpreter loop  --(hot numeric loops / pure numeric functions, x86-64 only)-->  native code
```

The real compiler is a **line-based text compiler**: the source is rewritten by a series of
text-to-text passes into plain brace-delimited statements, one per line, and `compile_block` turns those
lines into bytecode. (`lexer.rs`, `parser.rs` and `ast.rs` also exist and feed `compile_killer_ast`,
used by `run_killer_ast`; the `killer`/`killer_super` binaries do not use that path.)
`compile_killer_default` is just `compile_killer_subset`.

## The compile pipeline, in order

All of this is in `compile_killer_subset` (`src/compiler.rs`). The order matters.

| # | Step | File | What it does |
|---|------|------|--------------|
| 0 | `limits::check_source` | `limits.rs` | refuses nesting over 200, more than 1,000 operators in one expression, `!`/`~` runs over 200 (before anything is scanned) |
| 1 | `imports::resolve_mapped` | `imports.rs` | inlines `import "file.killer"` and package imports (`pkg_paths.rs`), once per file, depth limit 32, 8 MB total; returns the first line map (file and line of every line) |
| 2 | `hints::silent_floor_division` | `hints.rs` | `x // 2` becomes a compile error instead of silently being a comment |
| 3 | `testfw::lower` | `testfw.rs` | rewrites `test "name" {` into `fn __ktest_..._hash() {` **on the same line** (no map needed) |
| 4 | `typecheck::process` | `typecheck.rs` | gradual type check of optional annotations (definite errors only) |
| 5 | `controlflow::lower_mapped` | `controlflow.rs` | `match`, `switch`, `do-while`, C-style `for`, destructuring `for` become core statements |
| 6 | `lambda::lift_mapped` | `lambda.rs` | lifts `fn(x) { }`, `(a, b) => expr` and `x => expr` into named functions defined on the line before the statement that uses them |
| 7 | `sugar::preprocess_mapped` | `sugar.rs` | surface sugar to core syntax: `'single'`/`"""triple"""` and `f".."` strings, `0xFF`/`0b101`/`1_000` literals, `and`/`or`/`elif`, `+=` and `++`, multiple assignment |
| 8 | `preprocess_indentation_mapped` | `compiler.rs` | indentation (offside) blocks to braces; strips `--` and `//` comments |
| 9 | `preprocess_polyglot_mapped` | `compiler.rs` | line pass-through kept for the line map; `@python {}`, `@c {}`... blocks are already replaced right after step 1 by `polyglot_front::extract` (body verbatim, closing brace found with the block language's strings and comments, an unclosed block is a compile error) |
| 10 | `preprocess_ui_sugar` | `compiler.rs` | UI sugar, one output line per input line |
| 11 | `normalize_lines` | `compiler.rs` | splits braces and statements: one statement per `(line number, text)` entry |
| 12 | `compile_normalized` -> `compile_block` | `compiler.rs` | scans globals and function signatures, emits instructions (closure sharing decided by `closure_scan.rs`), patches calls, appends `Halt`, calls `main()` automatically if defined and not called |
| 13 | `optimizer::optimize_bytecode_with_map` | `optimizer.rs` | peephole and dead-store passes; the old-to-new index map re-keys `function_arities`, `function_names`, `method_bytecode` and the line table |

Note the position of testfw (3) before typecheck (4): test blocks are already functions when the type
checker sees them. Errors raised after step 1 are translated back with `remap_error`.

### Source maps and the line table

Passes 5-9 insert and delete lines, so a line number in the compiler's text is meaningless to the user.
Each `*_mapped` pass returns `(String, Vec<usize>)`: for the `j`-th line of the output text
(`text.split('\n')`), entry `j` is the **0-based index of the input line it came from**. `SourceMap`
(`sourcemap.rs`) starts from the import pass (which knows the real `(file, line)` of every line) and
`compose`s each pass's vector onto it, so after the last pass `map.loc(n)` is the original file and line of
line `n` of the compiler's text. `compile_normalized` records `(instruction index, file, line)` entries
in `Program::line_table` (a sorted `LineTable`, translated through the optimizer's index map). It is
only read when an error is reported: the VM sets the location from `line_table.lookup(ip)` on the
innermost uncaught error (`src/vm.rs`, `run`), so the hot loop never touches it. `tests/error_lines.rs`
checks end to end that errors name the right file and line through lambdas, `match`, loops and imports.

## The VM

`src/vm.rs`, `struct VirtualMachine`: a **stack machine** (`stack: Vec<Value>`) with per-call local
frames (`locals_stack: Vec<Vec<Value>>`, slots addressed by index; frame 0 is global code), name-keyed scope
tables for variables that are not slot-allocated (`scopes`, recycled through a pool), a call stack, class
registry, try/catch handler stack (`handlers`, `pending_throw`), a generator manager, and closure frames.
Instructions are the enum `bytecode::Instruction` (`src/bytecode.rs`): slot loads/stores and fused
slot-and-constant arithmetic, `CallBuiltin`, `Call`, `LoadOrBuiltin` (a bare builtin name used as a value),
`BoxVar` (create or load a shared closure cell), `ForNext` (iteration used by `for` and comprehensions),
`ConstBigInt`, trit opcodes, and so on. `VirtualMachine::run(&Program)` executes until `Halt`.

- **Limits**: `MAX_CALL_DEPTH = 100_000` call frames (catchable `stack overflow: recursion too deep`);
  re-entry of the interpreter from Rust (callbacks, operator methods, `toString`, generators) is capped at
  400 levels; allocation limits live next to the operations (strings 256 MB, lists 16M elements, `range` 32M).
- **Re-entry**: `call_value_nested` runs a Killer function from Rust (used by `serve` handlers and by
  spawned tasks).
- **Threads**: `async_spawn`/`spawn` run on pooled VMs created with `VirtualMachine::new_for_spawn()` (JIT
  disabled, fully reset between tasks, 128 MB reserved stack). Rule: no `Rc` is shared between OS
  threads; everything that crosses a thread boundary is copied with `Value::detached()`
  (`src/value.rs`). `tests/thread_safety.rs` covers it.
- **VM-level builtins**: names that must call back into bytecode (`serve`, `serve_once`) are handled in the
  `CallBuiltin` arm of `run` via `http_serve::vm_call` before the ordinary dispatcher.

### Inline caches and fast paths (speed plan A1)

What the object, method, dict and closure fast paths assume, and what invalidates them. All of this
state is per VM (one VM per thread; task and worker VMs get their own), so nothing here is shared between
threads. `KILLER_NO_IC=1` turns the fast paths off (the compiler's `this` rewrite included) so a report can
be bisected; `tests/obj_fast_paths.rs` runs every program both ways. The data-structure changes (object
fields as `FieldMap`, the dict index) have no switch.

- **Classes and methods are static per program.** `Program::method_bytecode` and `Program::classes` are
  fixed at compile time and `run` registers every class before the first instruction; scripts cannot
  add, replace or delete a method at run time (`C.m = f` is an error), and a method always wins over an
  instance field of the same name (a function stored in a field is only called when no class on the
  chain has the method). So a method resolution is valid for the whole run:
  - `method_ic` (keyed by the `CallMethodDynamic` instruction index): receiver class name, method start,
    arity, `this`-in-slot flag, scope-free flag. A different receiver class is a miss (the slow path walks
    the chain and re-fills the entry). Cleared by `run`. A hit on a scope-free method takes the light call of #94b (see
    [below](#hidden-classes-shapes-and-leaf-calls-94b)).
  - `init_cache` (class name -> constructor start, arity, `this`-in-slot flag): an entry exists only for
    a class that passed the `classes` check, and `run` clears both together, so a hit skips that probe.
  - `method_names`: every method name of every class of the running program. `find_method_in_class`
    answers "not found" for any other name without walking (every dunder probe: `obj == null`,
    `obj.x = v` -> `__set_x`, `obj[k]` -> `__getitem__`, `str(obj)` -> `toString`), and the field-read
    shortcuts (`GetField`, `LoadField`, `LoadSlotField`) only apply to names that are not methods. **Rule:
    any new way of running program code on a VM must set it** (`run` does; `TaskContext` / `worker_seed`
    copy it into task, `parallel_map` and server worker VMs).
- **`this` in a frame slot** (`Program::this_slots`, see [call_frames.md](call_frames.md)): an instance
  method of a slot-mode program whose only uses of `this` are `Load("this")` / `IndexWrite("this")` (no
  closure, nested function, generator or debugger checkpoint in the body) reads `this` from slot
  `arity`. Every binder binds the parameters first and then calls `bind_this`. An instance method run
  without a receiver (`C.method()`) reaches the cold path of `LoadSlot` / `IndexWriteSlot`, which falls
  back to the named lookup, so it fails exactly as before.
- **Object fields** are a `FieldMap` (`OrderedMap<Value>`: linear up to 8 fields, then the hashed
  index; `KStr` keys). Field order is not observable from scripts.
- **In-place index writes** (`IndexWrite` / `IndexWriteSlot`): `obj.f = v` with a string key, `d[k] = v`
  with a string or number key and `a[i] = v` with a number index go straight through the shared handle.
  The object case is only taken when no `set f(v)` accessor exists (`property_method`, whose "the program
  has no accessors at all" flag is cached against `method_bytecode.len()`); setters, `__setitem__`,
  big-integer indexes and errors use the generic path.
- **Callbacks through the function JIT** (Phase 2-3): `map`, `filter`, `reduce` and `sorted(xs, key)` call a plain
  function value (no captures) with `call_value_fast`, which tries `FnJit::try_call` first exactly like a static
  `Call` (same name-conflict check), then the nested interpreter. `parallel_map` workers did this already.
- **Closures through the function JIT** (`CallDynamic` -> `FnJit::try_call_caps`): only for a function
  value whose captures are all read-only and slot-bound (or that has none), called with exactly its
  arity. Read-only captures are copied when the closure is created and never written back, so the values
  passed to native code cannot go stale. The compiled unit is keyed with `CLOSURE_BIT`, separate from the
  same body called as a plain function.
- **Calls without a call scope** (`Program::scopeless`): bodies whose every instruction is `scope_free`
  (`compiler.rs`: slots, stack, arithmetic, jumps, calls, returns, field reads, slot index writes,
  builtins by id; no named load or store, `for` variable, block scope, closure, generator, `try`,
  builtin by name, tail call; none at all in debugger builds) are entered without pushing a scope when
  the caller binds nothing by name either (no implicit `args`, no named captures, `this` in a slot).
  The call-stack entry carries `SCOPELESS_CALL` and `Ret` pops no scope for it (`return_address` strips
  the mark for the debugger). Everything that unwinds (handlers, generators, nested runs) truncates the
  scope stack to a recorded length, so it needs no change. **Rule:** a new instruction that reads or
  writes a named variable must not be added to `scope_free`; a new binder that stores a name into the
  call scope must pass `free = false`.
- **Builtin shortcuts**: `str(n)` of a whole number below 9e18 writes the digits into an inline string
  (same text as `Value`'s `Display`); `delete(d, "k")` on a dict removes in place. Both are skipped while
  a debug build injects builtin panics (`KILLER_TEST_PANIC_AT`).
- **GC**: leaf containers (holding no container) are left out of the trial-deletion graph; they cannot be
  on a cycle and are freed when their holders are. The edges found while counting are reused for the
  liveness pass, and the registry is rebuilt from what the first pass saw alive (minus what it cleared), so a
  leaf that only a cleared cycle held keeps a dead registry entry until the next prune.

For a purity / memoization pass (speed plan B1): because method dispatch is static per program, the
target of `obj.m()` is determined by the receiver's class alone, and the only ways a method body can read
`this` by name are the ones that disable the slot rewrite above.

**Memoization (speed plan B1, [PURITY_RULES.md](PURITY_RULES.md)).** `Program::memo` lists the cached pure
functions; the `Call` arm looks a static call of one up in the VM's `MemoState` (`memo_call`) before the
function JIT. A miss first tries `FnJit::try_call` on the cached function (its own calls to cached functions
make it uncompilable, so tree recursion stays interpreted) and caches a native result through `begin` + `finish`;
otherwise it enters the body with the call-stack entry marked `MEMO_CALL` (bit 61; `return_address`
and `Ret` strip it with `SCOPELESS_CALL`), and `Ret` stores the result. **Rules:** anything that reads a
call-stack entry as an address must strip both marks; a new instruction is impure for `purity::scan_body`
until it is added there on purpose; `FnJit` must keep refusing all-number calls to `memo_targets`. The caches
are reset by `run`, `prepare_task_jit` and `reset_for_reuse` and keyed by `Program::memo_uid`.

### Loop variables in frame slots (speed plan A3)

A top-level `for x in ...` (and a comprehension) used to store `x` by name on every iteration (a hash store, and a hash
probe for every read in the body). The text compiler now gives it a frame slot of frame 0 and emits
`ForNextSlot { iter, idx, var, .. }` (same iteration rules as `ForNext`; its generic path stores the
slot) when nothing can tell the difference:

- **Only at top level**, and only for a plain name that is not a named top-level variable
  (`scan_globals`, `let`, `global`), not boxed, and not mentioned by name in code compiled before
  the loop (a read earlier in an enclosing loop body must keep finding the named binding).
- **No function, method or closure body reads it by name.** `compile_normalized` compiles, scans
  every function and method body (`fn_ranges`) for a named access to a slotted loop variable
  (`mentions_name`: loads, stores, field / index shortcuts, captures, `ListComp` source text) and
  compiles again with those names kept named (at most three rounds, then none is slotted). A
  function's own parameter or local of the same name is a slot and does not count.
- **No dynamic name access in the program**: `eval`, `exec`, `locals`, `globals`, `vars`, the
  debugger (`__dl` checkpoints, so `killer debug` / DAP programs never use it), `live`, history
  reads (`x@-1`), imports, `global` / `nonlocal` / `del` (`loop_slots_allowed`, a word check over
  the whole text). The REPL compiles each line on its own and asks for named loop variables
  (`set_named_loop_vars`), because a later line must see the loop variable of an earlier one.
- **Block scoping is kept.** A loop inside a block that has a runtime scope (an `if`, `while`,
  `try` or loop body) used to bind its variable in that block's scope: such a new name is handled
  like a `let` (it leaves `slot_map` when the block ends, so later reads are named again and fail
  or find the global exactly as before), and it shadows an outer slot loop variable of the same
  name. A slot made by a plain assignment (`x = ..`) is written through, as the old code did.
- **Comprehension variables** (`[e for x in xs if c]`, single-name clauses) at top level get a
  hidden slot the same way (`comp_var_slot_ok`). Their named variable used to stay visible after the
  comprehension, so the first compile also bans every such name that any instruction of the program
  mentions by name; then nothing can observe the difference.
- `ForNextSlot` is `scope_neutral`, so a loop body that only nests slot loops loses its per-iteration
  scope. Generators, `__iter__` objects, dicts, sets and strings take the same generic path as
  `ForNext`. `KILLER_NO_LOOP_SLOTS=1` turns it off; `tests/loop_slots.rs` runs every program with
  and without it.

### Slot-constant shortcuts and cheaper numbers and text (speed plan A3)

- **`LoadSlotConstOp`** (optimizer, `add_lookahead_shortcuts`): `LoadSlot(s); ConstNum(k); op`
  for `op` in `+ - * %` gets a look-ahead shortcut in front of the unchanged sequence; a number in
  the slot gives the result at once (same functions as the operators: `bigint_ops::add/sub/mul`,
  `floor_mod`, a zero divisor takes the ordinary path). Not placed when the next instruction stores
  back to the same slot (the `jit_x86` loop recognizers read `LoadSlot; ConstNum; Mul; StoreSlot`).
  The function JIT and the purity scan treat it as the `LoadSlot` it replaced. `KILLER_NO_A3=1`
  leaves it out.
- **Numbers**: `floor_mod` computes whole numbers below 2^53 with an integer remainder (the same
  value as the float formula, which called `fmod`); `Mod` and `Mul` on two numbers go first, before
  the operator-overloading and text checks they used to pass.
- **Text**: `text + text` builds one exactly sized string (inline when it fits in a `KStr`) instead
  of going through `format!`; the K-string fusions (`PrefixStrSlot`, ...) build short results on
  the stack (`TextBuf`); dict literals size their entries once.

### Calls, field reads, collection pace and exit (#91)

- **Exit without freeing** (`run_killer_source_exiting`, used by `killer_super --run` and `killer run`):
  after a successful run the values the VM still holds (globals, frame slots, the operand stack) and
  the compiled program are leaked instead of freed one by one; the process exits right after. The VM
  itself is still dropped. This is safe because no `Value` owns an operating-system resource: sockets,
  files, database connections and transactions live in registries keyed by number or name handles
  (`net_sock`, `pg_client`, `txn_registry`, the `db_*` key-value store in `production`), which this does
  not touch, and Killer objects have no destructor hook (`__del__` is an ordinary method). tests/exit_teardown.rs
  runs buffered databases, open and closed sockets, files and `__del__` objects with and without the switch. **Rule:** a new `Value` variant that owns a
  resource with a destructor that must run (a flush, a rollback, a temporary file) breaks this; it
  must instead live in a registry, or `leak_values_for_exit` must check for it. Never call the
  `_exiting` entry point from a process that keeps running. `KILLER_NO_FAST_EXIT=1` frees everything.
- **Recently run JIT units** (`FnJit::hot`): the two most recently run compiled units without named
  locals (so without the per-call outer-name conflict test) are found by comparing their key instead of
  two probes of the `compiled` map. Emptied whenever `compiled` is (`reset`, `set_memo_targets`).
  `KILLER_NO_JIT_HOT=1` turns it off.
- **Integer hashing** (`fast_hash`): `FastMap` / `FastSet` hash integer keys (instruction indexes,
  function starts, memo key words) with one multiply plus a fold of the high half; byte input (every
  string key) is plain FNV-1a as before, so string-keyed maps keep their iteration order.
- **Field answers per instruction** (`field_not_method`): whether the field name of a `GetField` /
  `LoadField` / `LoadSlotField` shortcut is a method name is fixed per program, so it is worked out
  once per instruction (`field_flags`, keyed by the program like `scope_free_at`, reset by `run`
  together with `method_names`). `KILLER_NO_FIELD_FLAGS=1` asks `method_names` every time.
- **Collection pace**: after a cycle collection the next one waits for twice as many new containers as
  are live (it was once as many), so a program that only builds data walks its containers about once
  instead of 1.75 times; cyclic garbage waits at most twice as long. `KILLER_NO_GC_PACE=1` restores
  the old pace.

### Object field sizing (#94)

- `NewObjectN` remembers, per instruction, the last object it made (a weak handle, `new_sites`,
  keyed by the program like `field_flags` and reset by `run`). The next object made there gets a
  field vector with room for exactly as many fields as that one has now (`OrderedMap::with_capacity`,
  at most the 8 of a small map), instead of the four 72-byte entries a first insert reserves: a
  two-field object allocates 144 bytes instead of 288. It is only a capacity: an object that
  gets more fields grows as before, so nothing observable changes. The weak handle keeps one
  freed object box per site allocated until the next `new` there. `KILLER_NO_FIELD_SIZING=1`
  or `KILLER_NO_IC=1` turns it off; tests/obj_sites.rs runs every program all three ways.

### Hidden classes (shapes) and leaf calls (#94b)

The design below was written first; an upper-bound prototype then decided what was built.
Measurements: bench/RESULTS.md, "#94b".

- **Shapes (designed, measured, not built).** `ObjectInstance` would get a `shape: u32` (0 = no
  shape) from a per-thread table: a root shape per class and transitions `(shape, field name) ->
  shape` per added field, so objects that add fields in the same order share a shape. The slot of
  a field is its position in the existing `FieldMap` entry vector, which stays the store, so
  printing, iteration, `keys` and JSON order cannot change. A per-instruction cache
  `(shape, slot)` would let `this.x` / `obj.x` reads and writes skip the key compare and the
  method-name / setter checks (an entry is only filled on the plain path), and the method cache
  compare the shape instead of the class name. Every miss runs today's path; an object loses its
  shape for good on a 9th or a removed field or on any mutable access to its fields outside the
  shape-aware setters; copies that leave the thread (`detached()`: `parallel_map`, `async_spawn`,
  worker VMs) and objects rebuilt from data (JSON, Ghost, checkpoints) get shape 0; accessors,
  `__getitem__` / `__setitem__`, `obj["x"]` and reflection use the field map as today.
  **Outcome:** a prototype that read and wrote fields at a cached position with no check at all
  (an upper bound: a shape check costs more than nothing) was not faster on `c.inc()` (0.99 to
  1.17 of the plain path, medians of two 15-round sets), because on a small object today's read is already one
  key compare. A class id carried in the object handle for the method cache (the shape root
  alone) measured 0.99 to 1.03 (medians, 31 rounds) and was reverted.
- **Light method call (built, `KILLER_NO_LEAF_CALLS=1` or `KILLER_NO_IC=1` turns it off).** On a
  method-cache hit (`CallMethodDynamic`) whose method has `this` in a slot, a scope-free body
  (`Program::scopeless`; so no `try`, generator, closure frame or named variable) and exactly as
  many arguments as parameters, the call moves the arguments and then `this` straight into a
  pooled frame and pushes the return address marked `SCOPELESS_CALL | LEAF_CALL` (bit 60). `Ret`
  tests that mark first and only pops the frame and returns: no handler, closure frame, scope or
  memo entry can belong to such a call. Calls made from it, errors and `try` in a caller unwind as
  before (the handlers truncate the call stack). **Rule:** anything that reads a call-stack entry
  as an address must strip `LEAF_CALL` too (`return_address` does). It is not a frameless
  executor: the body runs in the ordinary interpreter loop with an ordinary frame.

### Fused field instructions (#94c)

Look-ahead shortcuts like `LoadField` (the optimizer replaces the first instruction of a sequence
and leaves the rest where it was, so jumps and every slow path are unchanged; src/fused_fields.rs).
Measurements: bench/RESULTS.md, "#94c".

- **`SlotFieldUpdate`** in place of the `ConstStr(f)` of `this.f = this.f <op> <rhs>` with the
  receiver in a slot (`ConstStr(f)`, `LoadSlotField`/`GetField`/`CallMethodDynamic` of `f`, the
  right-hand side, `Add`/`Sub`/`Mul`, `IndexWriteSlot` of the same slot; `this.f += k` compiles to
  the same). The right-hand side is a number constant, a slot, or a field of an object in a slot.
  When the A1 fast paths are on, the receiver is an object, both reads pass the same method-name
  checks as their `LoadSlotField` instructions, the class has no `set f(v)` accessor and the field
  and the right-hand side are numbers, it computes the value `number_binop` would and writes it
  into the field entry in place, then skips the statement. Anything else (text, lists, `null`,
  missing fields, a dict or no receiver, operator overloads) runs the plain `ConstStr(f)` and the
  untouched instructions, with their errors.
- **`NullRet`** in place of the `ConstNull` of `ConstNull; Ret` (a method that ends without
  `return`): inside a light method call (#94b) it does the light `Ret` too and, when the caller's
  next instruction is the `Pop` of the unused result, skips it. Outside a light call it is the
  plain `ConstNull`. The same for `return this.f` (`SlotFieldRet`) was built and measured no
  gain, so it was not kept.
- `KILLER_NO_FUSED_FIELDS=1` (or `KILLER_NO_FUSION=1`) compiles neither; `KILLER_NO_FUSED_RET=1`
  leaves out only `NullRet`. tests/fused_fields.rs runs every program with and without them.

## Values

`src/value.rs`, `enum Value`: `Number(f64)`, `Integer(i64)` (OS-level integer), `Bool`, `Str(String)`,
`Array`/`Dict`/`Object`/`Set` (shared `Rc<RefCell<..>>` handles: assignment aliases), `Function { params,
bytecode_start, captured }`, `Class`, `Generator`, `Trit`, `Tryte`, `Signal`, `Qubit`, `Uncertain`,
`Gauss`, `Future`, `Bytes`, `Pointer`, `TaskError`, **`Cell(Rc<RefCell<Value>>)`** (a shared closure
variable; only ever stored in scopes and captures, loads and stores see through it) and
**`BigInt(Rc<BigInt>)`** (`bigint.rs`, operator rules in `bigint_ops.rs`; plain Number arithmetic and the
slot fast paths are untouched, BigInt appears only in the fallback branches). `fast_hash.rs` holds the
FNV hasher used for scopes and object fields.

## JIT

Two x86-64-only native tiers, both optional and both falling back to the interpreter:

- `jit_x86.rs` (`JitEngine`): recognises hot loop shapes in bytecode (counter, accumulator, countdown,
  sum-range...) and emits machine code into an executable page.
- `jit_fn.rs` (`FnJit`): compiles **pure numeric functions** (numbers, arrays of numbers, loops,
  calls to other such functions). Any condition native code cannot handle sets a bail flag and the
  interpreter re-runs the call; after a bail-out in deep recursion the JIT backs off.

Executable pages come from `ExecPage::alloc`, which returns `None` unless `target_arch = "x86_64"`, so
other CPUs always use the interpreter. Spawned task VMs have the JIT disabled.

`KILLER_NO_JIT=1` turns both tiers off (`vm::jit_enabled`, read once per process): every place that may run
native code asks `native_jit_allowed()` (the switch and `CapabilitySet::allow_native_jit`) - the `Call` arm
(`FnJit::try_call`), closure calls (`try_call_caps`), the memo-miss path of `memo_call`, `call_value_fast`
(task entries, `parallel_map` workers, `map` / `filter` / `reduce` / `sorted` callbacks) - and the loop back-edge
does not even count the loop for `JitEngine`. Nothing else changes, so the output is the interpreter's, which
is what the JIT must reproduce anyway. `jit_stats()["native_calls"]` counts the calls the function JIT ran
natively on this VM (0 with the switch); the speed ladder (bench/RESULTS.md) uses the switch for its
"everything off" step. A new path into either tier must go through `native_jit_allowed()`.

## Builtins

A call to a name known to the compiler becomes `CallBuiltin(name, argc)`; the VM calls
`BuiltinFunctions::call(name, args)` (`src/builtin.rs`), a large `match` on the name. Unmatched names fall
through (the `_` arm) to `lang_builtins::call`, then `net_ai::call` (which dispatches to `http_serve`,
`vec_builtins`, `rag_builtins`, `embed_builtins`, `log_builtins`), then `text_methods::call`. A name is
known to the compiler if it is in `const BUILTINS` (`src/compiler.rs`) or `net_ai::is_builtin(name)` is
true; a script function of the same name wins only for the bigint names (`big`, `factorial`, ...) and
otherwise the builtin takes the call.

### Vector search kernels (#80)

The f64 builtins `dot`, `norm`, `cosine` (speed plan A2) use `simd_ops::dot_f64` / `dot3_f64` (AVX2 + FMA or
scalar). The vector store (`vec_builtins`: `vec_add`, `vec_search`, `vec_load`) and the inference `VectorStore`
keep f32 and use the f32 kernels of `simd_ops` (`dot_f32_with`, `l2sq_f32_with`, `norm_f32_with`): AVX2 + FMA
(8 lanes, 4 partial sums, run-time detection), NEON on aarch64 (4 lanes, 4 partial sums), and the scalar loops
of the old code (`iter().map().sum()`). `simd_ops::f32_backend()` picks the set once per process;
`KILLER_NO_SIMD_SEARCH=1` forces scalar ([OPERATIONS.md](OPERATIONS.md#vector-search-kernels-80)).

* A `vec_builtins` store keeps all vectors in one `Vec<f32>` (row `i` at `data[i * dim..(i + 1) * dim]`) next to
  a list of entries (id, metadata JSON, cached norm); `vec_delete` moves the last row into the hole. The scan
  walks the rows with `chunks_exact(dim)` (measured 1.13-1.20x fewer cycles than one `Vec<f32>` per entry).
* Each store entry caches its norm, computed with the store's kernel set when it is added or loaded, so a
  search is one dot product per entry plus one query norm. The score is `dot / (norm_e * norm_q)`, or 0 when a
  norm is below 1e-8, as before. A metadata filter still parses each entry's JSON (that cost is unchanged).
* `vector_store::TopK` keeps the best k in a bounded heap (one allocation of `min(k, n)` slots, no allocation
  per entry; before, every score went into a vector that was then fully sorted). Order: higher score first,
  equal scores lower index first (as before), NaN scores after every number, lower index first (before, a
  NaN score left the sort order undefined; NaN can only come from a loaded file or from f32 overflow).
* Same answers: with the switch the scores and the order are bit for bit the old ones. The SIMD sums run in a
  different order with fused multiply-add, so a score can differ by at most `2 * (dim + 2) * f32::EPSILON`
  from the scalar one, and entries whose scores are that close can swap. Exact duplicates always score
  equal and keep index order. `vec_builtins` tests check dims 1-70, 384, 768, 1536 against the scalar path
  and the old sort.

### How to add a builtin

1. Put the code in a new module `src/my_builtins.rs` with
   `pub const NAMES: &[&str] = &[...]` and `pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>>`
   (return `None` for names you do not own). Declare it in `src/lib.rs`.
2. Hook the fallback: add `.or_else(|| crate::my_builtins::call(name, args))` in `net_ai::call` and
   `|| crate::my_builtins::NAMES.contains(&name)` in `net_ai::is_builtin` (or, for a generic everyday
   builtin, add it to `lang_builtins::call` and the `BUILTINS` list in `compiler.rs`). If the builtin must
   call Killer code, add a `vm_call` hook like `http_serve::vm_call`.
3. If it touches files, the network, processes, native code or a model, call the matching
   `security::require_file_read` / `require_file_write` / `require_network` / `require_process_spawn` /
   `require_llm` / `require_ffi` first. `tests/capabilities.rs` sweeps every `"name" =>` arm of
   `builtin.rs` under a restricted capability set; add your name to a gated-family test if it is outside
   that file.
4. Add a one-line description to `DESC` (or `NEWDESC`) in `docs/gen_stdlib_index.py` and a group in
   `NAMES_BY_GROUP`, then run `python docs/gen_stdlib_index.py` to refresh `docs/STDLIB_INDEX.md`
   (the generator reads `BUILTINS` and every module's `NAMES` table).
5. Test it: unit tests in the module (`#[cfg(test)]`) and an end-to-end program in `tests/`. Add a
   documented example to `docs/LANGUAGE.md` if users should know about it; `check_examples.py` runs it.

Note: a bare builtin name used as a value (`f = print`) only works for names in `BUILTINS`
(`LoadOrBuiltin` consults that table), not for names that only `net_ai::is_builtin` knows.

### How to add a rewriting pass with a line map

1. Write `pub fn my_pass_mapped(src: &str) -> (String, Vec<usize>)` in its own module. Return the
   rewritten text and, for each line of the output (`split('\n')`), the 0-based index of the input line
   it came from. If you only rewrite within lines, return `(0..n).collect()` (or use the same-line trick
   `testfw::lower` uses and skip the map).
2. Insert it in `compile_killer_subset` at the right place, composing the map right after the call:
   `let (out, pass) = crate::my_pass::my_pass_mapped(&text); let map = map.compose(&pass);`.
   Passes that run before step 11 must keep producing text the later passes understand (braces, one
   statement per line after normalisation).
3. Keep the pass cheap and total: it runs on hostile input too (`tests/robustness.rs` fuzzes the
   compiler; it must not panic or loop).
4. Add a line-number test to `tests/error_lines.rs` (an error after your construct must name the
   original line) and a behaviour test.

## Tooling modules

`bin/killer.rs` is the driver: a table `COMMANDS: (name, help, handler)`; add a subcommand with one row.
Handlers live in `cli_tools.rs` (`run`, `fmt`, `lint`, `repl`), `testfw.rs` (`test`) and `lsp_core.rs`
(`lsp`). `formatter.rs`, `linter.rs` (`LINT_RULES`, `lint:ignore`), `lsp_core.rs` (language server core;
`bin/killer_lsp.rs` is the thin binary), `dap.rs` (`killer_dap`, debuggee instrumented by
`compile_killer_debug`), `pkg_*.rs` + `package_manager.rs` (manifest, lockfile, resolver, registry, CLI;
`bin/killer_pkg.rs` calls `pkg_cli::run`), `limits.rs`, `closure_scan.rs`, `hints.rs`.

## HTTP client (#79)

Every HTTP client call (`http_*`, `http_request`, `llm_complete`, `llm_embed`, `llm_embed_batch`, the providers in
`src/ai/`) goes through `http_req::exec`; `http_req::fetch_bytes` fetches images hop by hop; `llm_stream` reads a
response as it arrives. All three run the same checks first: the scheme policy (`validate_url`), header validation
and the SSRF guard (`check_target_dial`, which returns the addresses it checked as a `Dial`). Then, in the default
`tls-rustls` build, `http_native` sends the request in-process; with `KILLER_HTTP_CURL=1`, without that feature,
and for a `socks*://` / `https://` proxy setting, curl does (config on stdin, as before). `http_req::download`
(`http_download`, #95) follows redirects hop by hop like `fetch_bytes` and streams the body to a temporary file next
to the destination (`.<name>.<pid>-<n>.part`), renamed over it only when complete; the curl fallback runs one curl
per hop with `output`, `max-filesize` and `write-out` in its config. `http_req::fetch_body` is `fetch_bytes` with
the method and body kept on the first hop (curl -L's rules after that: 301 / 302 / 303 turn a POST into a GET,
307 / 308 repeat it; a hop to another host or port drops `Authorization`, `Cookie` and the API-key headers); the web
lookups of `src/llm.rs` (`llm::web_fetch`: DuckDuckGo, Wikipedia, Bing, ... at most 5 redirects and 8 MiB) use it.
`http_req::post_api` (image generation in `src/image_gen.rs`, vision in `src/vision.rs`) is `fetch_body` for a
provider POST: no redirect followed (a key is never re-sent elsewhere), at most 32 MiB. None of these modules starts
a process itself (tests/http_native.rs checks the source).

- `src/http_native.rs`: URL and proxy parsing (`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY`; loopback
  never proxied), the connection (`TcpStream`, or `rustls::StreamOwned` over it), a pool of idle keep-alive
  connections keyed by scheme, host, port, proxy and TLS settings (at most 4 per key, 30 s idle limit, a non-blocking
  `peek` before reuse), request writing (Host, User-Agent `KillerLang/2.1`, `Accept-Encoding: identity`,
  Content-Length; a caller's Content-Length / Transfer-Encoding / Connection headers are dropped so they cannot
  desynchronise a kept connection) and response reading (1xx skipped; body by Content-Length, chunked, or to the end
  of the connection, which is then not kept). A request on a pooled connection that fails before any response byte
  is sent once more on a new connection; `exec`'s own retries (5xx, connection errors, backoff 200 ms doubling to
  5 s) are unchanged. The timeout is one deadline for connect, TLS, send and receive, like `curl --max-time`. A
  stream (`ReqSpec::idle_s`, set by `llm_stream`'s `idle_timeout`, default 60 s) also bounds each wait for more bytes
  (the socket read timeout is the smaller of the two), which curl gets as `--speed-limit 1 --speed-time` (#95).
- `src/http_native_tls.rs`: the rustls client config, cached per (insecure, CA file): webpki-roots, the OS store
  (Windows ROOT store through crypt32, the Unix system bundle file) and `CURL_CA_BUNDLE` / `SSL_CERT_FILE`;
  `insecure: true` uses a verifier that accepts any certificate (handshake signatures still checked). Certificate
  errors are reported as `SSL certificate problem: certificate verify failed: ...` and not retried.
- What the curl path did and this one does the same way: redirects are returned, not followed (`fetch_bytes` follows
  them itself, through the guard on every hop, and stops reading at its byte limit); `Accept-Encoding: identity`
  (the curl config carries it too, #95: no gzip decoder is built in); an http:// request through a
  proxy uses the absolute form, an https:// one a CONNECT tunnel with `Proxy-Authorization` from the proxy URL.
- Tests: `tests/http_native.rs` (local servers on 127.0.0.1, a rustls server with an openssl-made test CA, a tiny
  proxy; CLI runs for everything that needs environment variables) and the unit tests in `src/http_native.rs`.
  `http_req::curl_spawns()` counts curl starts, so a test can show that a request started none.

## Test layout

- Unit tests: `#[cfg(test)] mod tests` inside the module they test (about 2,000 in compiled code).
- Integration tests: `tests/*.rs`, each its own test binary. Most spawn the real binaries through
  `env!("CARGO_BIN_EXE_killer_super")` / `CARGO_BIN_EXE_killer`, so run `cargo test --tests` rather than
  `--lib`. Notable ones: `language_basics`, `language_semantics`, `shared_semantics` (closures),
  `error_lines`, `bigint` (with `tests/data/gen_bigint_cases.py`), `realworld` (programs in
  `parity/realworld/`), `examples_run` (every `examples/**.killer` against its `.expected`), `robustness`
  (deterministic fuzz; `KILLER_FUZZ_ITERS` and `KILLER_FUZZ_SEED` for long runs), `thread_safety`,
  `capabilities`, `packages`, `killer_cli`, `lsp_roundtrip`, `dap_session`, `formatter_corpus`, `net_ai`.
- `parity/run_parity.py` runs 166 probe programs (`parity/probes.py`) and must print 166/166;
  `parity/inventory.py` regenerates `FILE_INVENTORY.csv`.
- `docs/check_examples.py` executes every fenced `killer` block in `docs/LANGUAGE.md` and
  `docs/TUTORIAL.md` (`# expect:` lines are the expected output; `killer skip` blocks are not run);
  `docs/check_links.py` checks relative Markdown links.
- `bench/run.py` compares Killer with CPython on `bench/*.killer` / `*.py`; results in `bench/RESULTS.md`.

## How CI runs

`.github/workflows/ci.yml`:

- **check**: `cargo check --all-targets`; clippy and `cargo fmt --check` are report-only (they never fail).
- **test** (Ubuntu, Windows, macOS): `cargo test --tests`, then a debug build of `killer_super`, then
  `python parity/run_parity.py`, `python docs/check_examples.py` and `python docs/check_links.py` with
  `KILLER_BIN` pointing at that binary.
- **bench-smoke**: runs three benchmarks once; no gating (debug timings are meaningless).
- **benchmark** and **build-windows**: release builds uploaded as artifacts.

`.github/workflows/release.yml` builds `killer_super` for four targets on a `v*` tag and publishes archives
with SHA-256 files; `install.sh` and `install.ps1` download them. `.github/workflows/killer-native.yml` is a
second, narrower test workflow.

## Debug builds, timing and machine limits

Full builds take many minutes; use debug builds (`cargo build --bins`) while iterating and
`cargo test --test <name>` for one suite. Release builds use `lto = "fat"` and one codegen unit, which
makes them very slow to compile. They unwind on panic (`panic = "unwind"`) so the VM boundaries in
`src/panic_guard.rs` can turn a panic into a Killer `internal error`.
