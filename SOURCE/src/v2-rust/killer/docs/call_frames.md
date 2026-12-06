# Call frames: how a call binds its parameters

This note describes how a call to a Killer function gets its arguments, how closures see the
variables they captured, and who else depends on that. It is the design behind "Round 6" in
`bench/RESULTS.md`.

## Before (the named scheme, still available)

A call pushed a runtime scope (a hash map `name -> value`, marked `frame`) and a locals frame (a
`Vec<Value>` addressed by slot number). The caller's arguments were bound into the *scope* under the
synthetic names `arg0`, `arg1`, ...; the compiler turned every use of a parameter `x` into
`Load("arg0")` / `Store("arg0")`, i.e. a hash probe through the scope chain. A closure's captured
variables were copied into the same scope by name on entry (`Captures::each` + `store_local`) and
written back by name at `Ret` (`Captures::refresh_with`).

## Now (`Program::param_slots`)

When the program is compiled by the text compiler (`compile_killer_subset`) the parameters of a
function with `n` parameters are the frame slots `0..n`:

* The compiler reserves them (`first_free_slot`: local slots start at `n`) and emits `LoadSlot(i)` /
  `StoreSlot(i)` / `IndexWriteSlot(i)` for parameter `i` (`param_ld` / `param_st` in `compiler.rs`).
  Everything that already exists for slots (fused `LoadSlotField`, `AddSlotConst`, string fast paths,
  the function JIT) now applies to parameters too.
* Callers bind in the VM through two helpers: `bind_call_args` (arguments on the value stack: `Call`,
  `TailCall`, `CallDynamic`, `new C(..)`, method inline cache) and `bind_args_owned` (arguments in a
  `Vec`: method calls, `super` calls, static methods, callbacks and tasks run from Rust through
  `call_value_nested` / `call_method_nested`). Both fill slots `0..arity` of the fresh frame, pad
  missing arguments with `null` and drop extra ones (they stay visible through `args` when the program
  mentions it). Frames come from `frame_pool` and go back to it at `Ret` / `TailCall`.
* `args`, captured variables, shared (`Value::Cell`) variables and every name that is not a
  parameter or a plain local stay in the named scope exactly as before.
* The flag lives on the `Program` (`param_slots`), so every binder reads `program.param_slots`; there
  is no VM-wide mode that could go stale. Programs built by the AST compiler (`compile_statements`),
  the assembler and tests keep `param_slots = false` and the old scheme, which still works
  end to end. `KILLER_NO_PARAM_SLOTS=1` selects it for the text compiler too, which is how
  `tests/slots_diff.rs` compares both ways.
* `call_function_sync` (the legacy mini-interpreter used by a few array methods) has no frame of its
  own, so for slot programs it delegates to `call_value_nested_inner`.

### Who needs the names

| Consumer | How it gets parameter names now |
|----------|--------------------------------|
| `killer debug` `locals` | `debug_locals(names)` labels each slot with `Program::slot_names_at(ip)`: debug info the compiler records per function body (parameters, read-only captures, locals; `slot N` only for temporaries) |
| DAP `variables` | the `__dl` checkpoint also reports the frame's slots as `__slot:NAME` from the same debug info (`__slotN` for an unnamed slot) |
| closures capturing a parameter | the compiler emits `LoadSlot(i)` then a named `Store` before `ConstFunc`, as it did with `Load("argN")` |
| generators | `MakeGenerator` already moves the whole locals frame (slots included) into the generator and back on every resume |
| error messages | unchanged: they name the source variable from the line table, not `argN` |
| `eval` / `exec` | compile their own `Program` and run in a fresh VM |
| spawned tasks | run `call_value_nested` with the shared `Arc<Program>`, so they read the same flag |

### Function JIT

`jit_fn.rs` receives `param_slots` (`FnJit::set_param_slots`, set in `run`). With it set,
`LoadSlot(i)` for `i < arity` reads the pushed argument (`arg_disp`), `IndexWriteSlot(i)` on an array
argument is supported, and any store to a parameter slot (`StoreSlot`, `AddSlotConst`, ...) makes the
function ineligible (the old code rejected `Store("argN")` too), so it falls back to the interpreter.

## Captured variables (Round 7)

A closure value (`Value::Function`) carries `Captures`: the variables of the enclosing function it uses,
copied by value when `ConstFunc` runs (shared, assigned variables are `Value::Cell`s and are never copied).
The map is now an ordered list.

Before Round 7 every call copied each capture into the call scope by name and `Ret` copied every capture
back by name (`closure_frames` + `Captures::refresh_with`), so a closure could keep private state
(`n = n + 1` without sharing). The compiler now decides per closure, from the text of its body
(`closure_scan::captures_readonly`), whether the body can ever assign, rebind or delete a captured name:

* an assignment (plain, compound, `++`/`--`, destructuring, `a.b = ..`, `a[i] = ..`) whose left side
  mentions the name, also inside nested closures and one-line blocks; `for`/comprehension targets;
  `catch`, `with .. as`, `del`, `let`/`const`/`var`, `fn`, `class`, `import`, `global` lines that mention it;
  any use of `eval`, `exec`, `debug`, `debugger`, `locals`, `globals`, `vars`, `yield` or `nonlocal`
  in the body: the closure keeps the old scheme (write-back at `Ret`).
* otherwise `ConstFunc` gets the marker `@ro` in `captured_names` and the closure's `Captures` is
  read-only: calls push no `closure_frames` entry and `Ret` does no write-back.
* for a read-only closure that captured parameters or slot locals of its parent by value (and only when
  `param_slots` is on), the first `n` captures (marker `@slots:n`) are bound to frame slots
  `arity .. arity + n` instead of names: the compiler registers them in the body's `slot_map` (local slots
  start after them) and reads them with `LoadSlot`. The VM appends them to the frame right after
  `bind_call_args` / `bind_args_owned` (`Captures::extend_slots`); the three call sites are the dynamic
  call, the field-call path and `call_value_nested`. Names that are cells, loop variables or the closure's
  own name (`@self:`) stay in the call scope.

`KILLER_NO_RO_CAPTURES=1` turns both off, `KILLER_NO_CAP_SLOTS=1` only the slots (tests/capture_diff.rs
runs every program three ways). Only the text compiler emits the markers; the AST compiler's closures and
functions built by Rust (`Default` captures) behave as before. Closures are never entered through the
function JIT (it only compiles static `Call` targets), so capture slots cannot be mis-read by it.
Spawned tasks get a detached copy that keeps the flags (`Captures::new_like`).

## `this` (speed plan A1)

In slot mode an instance method reserves frame slot `arity` (right after its parameters) for its
receiver. After the body is compiled, `this_slot_rewrite` (`compiler.rs`) turns every `Load("this")`
(including the implicit `return this` of `init`) and `IndexWrite("this")` into `LoadSlot(arity)` /
`IndexWriteSlot(arity)`, but only when those are the only mentions of `this` and the body contains no
closure (`ConstFunc` captures by name), no nested function body, no generator and no debugger
checkpoint; otherwise the body is left alone and `this` stays a named binding of the call scope. The
method starts that were rewritten are listed in `Program::this_slots` (remapped through the optimizer's
index map like `method_bytecode`); the optimizer then turns `LoadSlot; GetField; CallMethodDynamic` into
the usual `LoadSlotField` shortcut.

Every binder of `this` (`new C(..)` / `NewObjectN`, the AST constructor path, the method inline cache,
the generic method call, `super` calls, `call_method_nested` for dunders / `toString` / getters and
setters) binds the parameters first and then calls `bind_this`: the receiver is pushed as slot `arity`
for a listed method, stored by name otherwise. A static call of an instance method (`C.method()`) binds
no receiver: the unset slot's error path (`is_this_slot`) falls back to the named lookup, so the error
is the old one. `killer debug` / DAP programs are never rewritten (they contain checkpoints).
`KILLER_NO_IC=1` compiles without the rewrite.
