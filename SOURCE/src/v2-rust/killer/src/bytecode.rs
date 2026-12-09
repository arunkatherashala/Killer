use crate::error::VmError;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub enum Instruction {
    ConstStr(crate::value::KStr),
    ConstNum(f64),
    ConstBool(bool),
    ConstNull,
    /// Move the named variable into a shared cell (no-op when it already is one).
    BoxVar(String),
    /// Push variable `name`, or when no such variable exists a function value for the wrapper at
    /// `start` (a builtin used as a value).
    LoadOrBuiltin {
        name: String,
        start: usize,
        arity: usize,
    },
    /// Push an arbitrary-precision integer literal (`123n`, `0xFFn`; the text without the `n`).
    ConstBigInt(String),
    ConstFunc {
        params: Vec<String>,
        bytecode_start: usize,
        captured_names: Vec<String>,
    },
    EnterScope,
    ExitScope,
    Store(String),
    StoreLocal(String),
    Load(String),
    // Fast-path variable access using compile-time integer slot index.
    // Avoids string hashing on every Load/Store in hot loops.
    StoreSlot(u16),
    /// Fast path for `slot = slot + <string term>`: expects `Add; StoreSlot(slot)` to follow.
    /// If the slot and the top of stack are both strings, appends in place and skips those two.
    AppendSlot(u16),
    /// Fast path for property reads `obj.name`: must be followed by `CallMethodDynamic { name, 0 }`.
    /// If the top of stack is an object with that field and no class defines a method called
    /// `name`, replaces the object with the field value and skips the call.
    GetField(String),
    /// One step of `for var in iterable`. `iter` holds the iterable, `idx` the next index.
    /// For an array: when `idx < len`, stores the element into `var`, advances `idx`, and jumps
    /// to `body`; otherwise jumps to `exit`. Any other iterable falls through (ip+1) into the
    /// generic compiled sequence, which does the same with `len` / `IndexRead`.
    ForNext {
        iter: u16,
        idx: u16,
        var: String,
        body: usize,
        exit: usize,
    },
    /// [`Instruction::ForNext`] whose loop variable is the frame slot `var` instead of a named
    /// binding (speed plan A3). The compiler only emits it for a top-level `for` whose variable no
    /// function, method or closure mentions and only in programs without dynamic name access (see
    /// `loop_var_slot_ok` in compiler.rs); `KILLER_NO_LOOP_SLOTS=1` turns it off.
    ForNextSlot {
        iter: u16,
        idx: u16,
        var: u16,
        body: usize,
        exit: usize,
    },
    LoadSlot(u16),
    // Fused OPTIMIZED instructions for common patterns:
    //   AddSlotConst(slot, n)  = LoadSlot + ConstNum + Add + StoreSlot
    //   SubSlotConst(slot, n)  = LoadSlot + ConstNum + Sub + StoreSlot
    //   LtSlotConst(slot, n)   = LoadSlot + ConstNum + Lt
    //   GtSlotConst(slot, n)   = LoadSlot + ConstNum + Gt
    //   GeSlotConst(slot, n)   = LoadSlot + ConstNum + Ge
    //   LeSlotConst(slot, n)   = LoadSlot + ConstNum + Le
    //   EqSlotConst(slot, n)   = LoadSlot + ConstNum + Eq
    // Each saves 3-4 instructions per iteration — critical for hot loops.
    AddSlotConst(u16, f64),
    SubSlotConst(u16, f64),
    LtSlotConst(u16, f64),
    GtSlotConst(u16, f64),
    GeSlotConst(u16, f64),
    LeSlotConst(u16, f64),
    EqSlotConst(u16, f64),
    // Fused K-STRING opcodes — eliminate intermediate str() + Add allocations.
    // Replaces the common K"prefix{var}" pattern with a single instruction.
    //
    //   PrefixStrSlot  = ConstStr(pre)  + LoadSlot + CallBuiltin("str",1) + Add   (4→1)
    //   SlotStrSuffix  = LoadSlot + CallBuiltin("str",1) + ConstStr(suf) + Add    (4→1)
    //   PrefixSlotSuffix = ConstStr(pre) + LoadSlot + CallBuiltin("str",1)        (6→1)
    //                      + Add + ConstStr(suf) + Add
    //
    // Each reduces allocations from 3 (clone pre, str(val), concat) to 1.
    PrefixStrSlot {
        slot: u16,
        pre: String,
    },
    SlotStrSuffix {
        slot: u16,
        suf: String,
    },
    PrefixSlotSuffix {
        slot: u16,
        pre: String,
        suf: String,
    },
    Add,
    Sub,
    Mul,
    Div,
    /// Floor division (`//`): pop b, pop a, push floor(a / b) for numbers.
    IntDiv,
    Mod,
    And,
    Or,
    Not,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Jump(usize),
    JumpIfFalse(usize),
    // -- Nova Galaxy: Phase A — Trit-native jump opcodes -------------------------------
    // Direct ternary branching — no is_truthy() bridge, no string compare
    JumpIfTNeg(usize),  // jump if top-of-stack is T_NEG  (-1)
    JumpIfTZero(usize), // jump if top-of-stack is T_ZERO ( 0)
    JumpIfTPos(usize),  // jump if top-of-stack is T_POS  (+1)
    // Native trit ALU ops — faster than CallBuiltin("trit_and", 2)
    TritAnd, // pop b, pop a, push trit_and(a,b)
    TritOr,  // pop b, pop a, push trit_or(a,b)
    TritNot, // pop a, push trit_not(a)
    // Inline trit constants — no CallBuiltin for T_POS()/T_NEG()/T_ZERO()
    ConstTrit(i8), // push Value::Trit(v)
    // Balanced ternary arithmetic
    TritAdd, // pop b, pop a, push clamp(a+b, -1, 1)
    TritMul, // pop b, pop a, push a*b  (±1 or 0)
    /// pop x, push `int_to_trit(x)` / `trit_from_int(x)` — no CallBuiltin
    IntToTrit,
    /// pop trit-ish value, push `trit_to_int` as Number
    TritToInt,
    // Slotted trit: LoadSlot+op+StoreSlot fused into one instruction (4→1 or 3→1)
    TritAndSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = frame[s1].min(frame[s2])
    TritOrSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = frame[s1].max(frame[s2])
    TritNotSlot {
        dst: u16,
        src: u16,
    }, // frame[dst] = -frame[src]
    TritAddSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = clamp(s1+s2, -1, 1)
    TritMulSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = clamp(s1*s2, -1, 1)
    // -- Nova Galaxy: Phase B — Signal fast-path opcodes -------------------------
    // Direct Signal operations — no string roundtrip
    SignalGetValue,                    // pop signal, push its trit value
    SignalGetConfidence,               // pop signal, push its confidence (Number)
    SignalGetReason,                   // pop signal, push its reason (Str)
    JumpIfSignalConfident(usize, f64), // jump if signal.confidence >= threshold
    JumpIfSignalUncertain(usize, f64), // jump if signal.confidence < threshold
    // -- Nova Galaxy: Phase C — Qubit probabilistic branching ------------------
    // Non-deterministic VM branching — Killer becomes probabilistic
    JumpIfQubitMeasure(usize), // measure qubit top-of-stack: jump if 1, fallthrough if 0
    QubitHadamard,             // pop qubit, push hadamard(qubit) — native gate
    QubitPauliX,               // pop qubit, push pauli_x(qubit)
    QubitMeasure,              // pop qubit, push measured bit (0 or 1) as Number
    // -- Nova Galaxy: Phase D — Fuzzy float native opcodes ---------------------
    // Float logic in one opcode — no CallBuiltin, no dispatch
    FuzzyAnd,                    // pop b, pop a, push min(a,b) as Number
    FuzzyOr,                     // pop b, pop a, push max(a,b) as Number
    FuzzyNot,                    // pop a, push 1.0 - a as Number
    JumpIfFuzzyHigh(usize, f64), // jump if top-of-stack Number >= threshold
    JumpIfFuzzyLow(usize, f64),  // jump if top-of-stack Number < threshold
    // Slotted fuzzy: LoadSlot+op+StoreSlot fused (4→1 or 3→1)
    FuzzyAndSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = min(frame[s1], frame[s2])
    FuzzyOrSlots {
        dst: u16,
        s1: u16,
        s2: u16,
    }, // frame[dst] = max(frame[s1], frame[s2])
    FuzzyNotSlot {
        dst: u16,
        src: u16,
    }, // frame[dst] = 1.0 - frame[src]
    // -- Nova Galaxy: Phase E — Tryte (6-trit word) native ALU opcodes ---------
    // 6-trit SIMD-style ops — all 6 trits in one instruction
    TryteAnd, // pop b, pop a, push element-wise min Tryte
    TryteOr,  // pop b, pop a, push element-wise max Tryte
    TryteNot, // pop a, push element-wise negated Tryte
    TryteAdd, // pop b, pop a, push balanced-ternary sum Tryte
    // -- Nova Galaxy: Phase F — GPU/SIMD TritTensor ops -------------------------
    /// Pop dst_row (usize), pop dst_col (usize), pop b_tensor, pop a_tensor
    /// Compute a.dot_row_col(dst_row, b_tensor, dst_col) → push result (i32)
    TritTensorMatMul,
    Call {
        target: usize,
        arg_count: usize,
    },
    /// Tail-call (same stack frame): pop args, reuse current `call_stack` entry, jump to `target`.
    TailCall {
        target: usize,
        arg_count: usize,
    },
    CallDynamic {
        arg_count: usize,
    },
    Ret,
    Pop,
    Print,
    PrintMultiple(usize),
    BuildArray(usize),
    BuildDict(usize),
    IndexRead,
    IndexWrite(String),
    /// Like [`Instruction::IndexWrite`], but the container is `locals_stack.last()[slot]` (slotted locals).
    IndexWriteSlot(u16),
    CallBuiltin(String, usize),
    /// Fast numeric dispatch for known builtins (id from `BUILTIN_ID_TABLE`).
    CallBuiltinId(u16, usize),
    DefineClass {
        name: String,
        parent: Option<String>,
    },
    NewObject(String),
    /// `new Class(args)` from script source: pops exactly `arg_count` arguments and runs the
    /// nearest `init` up the inheritance chain (padding omitted arguments with null).
    NewObjectN(String, usize),
    CallMethod {
        object_name: String,
        method_name: String,
        arg_count: usize,
    },
    CallMethodDynamic {
        method_name: String,
        arg_count: usize,
    },
    NewQuality,
    TryEnter {
        catch_target: usize,
        finally_target: usize,
    },
    TryExit,
    Throw,
    /// Begin a `try` region: an error raised before `body_end` (here or in anything called from
    /// here) unwinds the VM to this point and jumps to `catch_target` with the error value pushed.
    TryBegin {
        catch_target: usize,
        body_end: usize,
    },
    /// Leave the `try` region normally.
    TryEnd,
    /// `throw value`: unwind to the nearest `TryBegin`, or abort the program if there is none.
    Raise,
    /// `super.method(args)`: call `method` starting the lookup at `class` (the parent of the class
    /// the calling method is defined in), on the object below the arguments (`this`).
    CallSuper {
        class: String,
        method_name: String,
        arg_count: usize,
    },
    /// Suspend the running generator, handing the popped value to its consumer (`next`/`for`).
    Yield,
    /// First instruction of a generator function (after argument binding): lifts the call frame
    /// into a generator object and returns it to the caller without running the body.
    MakeGenerator,
    CatchEnter {
        var_name: Option<String>,
    },
    FinallyEnter,
    Halt,
    // ── v2.2: Async / concurrency / packages ────────────────────────────────
    /// Spawn a closure/function in a background OS thread.
    /// Pops a Value::Function (captured closure) from stack.
    /// Pushes a Value::Future handle (Arc<Mutex<Option<Value>>>) onto stack.
    SpawnTask,
    /// True parallel OS-thread spawn — function ref is popped from stack.
    /// Stack layout (bottom→top): func, arg0, …, argN-1.
    SpawnCall {
        arg_count: usize,
    },
    /// True parallel OS-thread spawn — function address baked at compile time (mirrors Call).
    /// Stack: arg0, …, argN-1 (no func on stack — target is the bytecode start).
    SpawnCallDirect {
        target: usize,
        arg_count: usize,
    },
    /// Block current thread until the Future on top of stack resolves.
    /// Pops Value::Future, pushes resolved Value.
    AwaitTask,
    /// Load and execute a Killer package file.
    /// All top-level definitions from that file are merged into current scope.
    ImportPkg(String),
    // ── Unique Killer features ───────────────────────────────────────────────
    /// `believe x = 72 ± 3` — pop margin, pop value, push Value::Uncertain
    BuildUncertain,
    /// `x@-1` — load historical value of a named variable (offset -1 = previous value)
    LoadHistory {
        name: String,
        offset: i64,
    },
    /// `live x = expr` — register a reactive variable with its deps and recompute range
    /// instr_start/instr_count = slice of instructions[] that re-evaluate the expr
    RegisterLive {
        name: String,
        deps: Vec<String>,
        instr_start: usize,
        instr_count: usize,
    },
    /// `kala "prompt" with x, y` — pop N values + prompt string, call kala reasoning engine
    KalaEval {
        with_count: usize,
    },
    /// `[expr for var in iterable if cond]` — list comprehension evaluated at runtime
    /// The VM re-uses the line compiler to evaluate expr/cond as strings
    ListComp {
        expr_src: String,
        var_name: String,
        iterable_src: String,
        cond_src: Option<String>,
    },
    /// `a ?? b` — null coalescing: if top-of-stack is null, replace with right-hand side
    /// Pops left; if null pushes right, else pushes left
    NullCoalesce,
    /// Short-circuit `a && b`, emitted after `a`: if `a` is a plain falsy value (not a trit) the
    /// result is `false` and execution jumps to `target`, past `b` and the closing `And`;
    /// otherwise `a` stays on the stack for the `And` that follows `b`.
    AndShort(usize),
    /// Short-circuit `a || b`: a plain truthy `a` becomes `true` and jumps past `b` and `Or`.
    OrShort(usize),
    /// Short-circuit `a ?? b`: a non-null `a` stays as the result and jumps to `target`;
    /// a null `a` is popped and `b` is evaluated.
    CoalesceShort(usize),
    /// `obj?.method(args)` / `obj?.field` — optional chain: if obj is null, short-circuit to null
    /// method_name + arg_count; if top is null, skip call and push null
    OptionalChain {
        method_name: String,
        arg_count: usize,
    },
    /// Debug instrumentation — emitted by `compile_killer_debug`.
    /// Carries the 1-based source line number. The VM pauses here when a
    /// thread-local debug channel is registered (see `vm::set_vm_debug_channel`).
    /// No-op in release / non-debug runs (zero overhead when channel is None).
    DebugLine(usize),
    /// Does nothing. The compiler leaves one where it dropped an `EnterScope` / `ExitScope` pair
    /// of a block that binds no names; the optimizer deletes it again (and remaps every address).
    Nop,
    /// First instruction of `for x in range(a)` / `range(a, b)`, placed in front of the unchanged
    /// `CallBuiltin("range", argc); StoreSlot(iter); ConstNum(0); StoreSlot(idx)` sequence.
    /// When every argument is an integral number and the range is within the usual size limit it
    /// pops them, stores `Integer(end)` in `iter` and `Integer(start)` in `idx` (no array is
    /// built) and skips the four instructions; `ForNext` then counts through the two integers.
    /// In every other case it does nothing and the ordinary sequence runs (same errors, same array).
    RangeInit {
        argc: usize,
        iter: u16,
        idx: u16,
    },
    // ---- Look-ahead shortcuts -------------------------------------------------------------
    // The optimizer puts one of these in place of the FIRST instruction of a common sequence
    // and leaves the rest of the sequence where it was. The shortcut tries the whole sequence
    // at once and, on success, skips past it. When it cannot (the value is not the expected
    // kind, ...) it does exactly what the instruction it replaced did and execution simply
    // continues with the untouched instructions, so jumps into the middle of a sequence and
    // every error path behave as before.
    /// `Load(name); GetField(field); CallMethodDynamic { field, 0 }` (`this.x`, `p.x`)
    LoadField {
        name: String,
        field: String,
    },
    /// `LoadSlot(slot); GetField(field); CallMethodDynamic { field, 0 }`
    LoadSlotField {
        slot: u16,
        field: String,
    },
    /// `Load(name); ConstStr(key); IndexRead` (`d["key"]`)
    LoadIndexStr {
        name: String,
        key: String,
    },
    /// `LoadSlot(slot); ConstStr(key); IndexRead`
    LoadSlotIndexStr {
        slot: u16,
        key: String,
    },
    /// `LoadSlot(slot); ConstNum(k); <op>` with `op` = `Add` / `Sub` / `Mul` / `Mod` (speed plan
    /// A3): a number in the slot gives the result of the three at once; anything else is a plain
    /// `LoadSlot`. Never placed where the third instruction is followed by `StoreSlot(slot)` (the
    /// loop recognizers of `jit_x86` read that shape). `KILLER_NO_A3=1` leaves it out.
    LoadSlotConstOp {
        slot: u16,
        k: f64,
        op: SlotOp,
    },
    /// In place of the `ConstStr(f)` that starts `this.f = this.f <op> <rhs>` with `this` in a
    /// slot (#94c, see [`FieldUpdate`]): when the field and the right-hand side are numbers it
    /// updates the field in place and skips the whole statement; otherwise it is the plain
    /// `ConstStr(f)`. `KILLER_NO_FUSED_FIELDS=1` leaves it out.
    SlotFieldUpdate(Box<FieldUpdate>),
    /// In place of the `ConstNull` of `ConstNull; Ret` (#94c): returning from a light method call
    /// (#94b) it does both, and also the caller's `Pop` when that is where it returns to;
    /// otherwise it is the plain `ConstNull`. `KILLER_NO_FUSED_FIELDS=1` or
    /// `KILLER_NO_FUSED_RET=1` leaves it out.
    NullRet,
    /// `LoadSlotField { slot, field }` followed by `Ret` (`return this.f`, #94c): returning from a
    /// light method call it reads the field and returns it (skipping the caller's `Pop`);
    /// otherwise it is the plain `LoadSlotField`. Off like `NullRet`.
    SlotFieldRet {
        slot: u16,
        field: String,
    },
}

/// The statement [`Instruction::SlotFieldUpdate`] stands for: `ConstStr(field)`,
/// `LoadSlotField { slot, field }` + `GetField(field)` + `CallMethodDynamic { field, 0 }`, the
/// right-hand side, `<op>`, `IndexWriteSlot(slot)`; `len` instructions in all.
#[derive(Debug, Clone)]
pub struct FieldUpdate {
    pub slot: u16,
    pub field: crate::value::KStr,
    pub rhs: FieldRhs,
    pub op: SlotOp,
    pub len: usize,
}

/// The right-hand side of a [`FieldUpdate`].
#[derive(Debug, Clone)]
pub enum FieldRhs {
    /// `ConstNum(k)`
    Const(f64),
    /// `LoadSlot(slot)`
    Slot(u16),
    /// `LoadSlotField { slot, field }` + `GetField(field)` + `CallMethodDynamic { field, 0 }`
    Field { slot: u16, field: String },
}

/// The arithmetic of [`Instruction::LoadSlotConstOp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotOp {
    Add,
    Sub,
    Mul,
    Mod,
}

#[derive(Debug, Clone)]
enum RawInstruction {
    Concrete(Instruction),
    JumpLabel(String),
    JumpIfFalseLabel(String),
    CallLabel { label: String, arg_count: usize },
}

#[derive(Debug, Clone)]
pub struct Program {
    pub instructions: Vec<Instruction>,
    pub function_arities: HashMap<usize, usize>,
    pub function_names: HashMap<usize, String>,
    pub method_bytecode: HashMap<(String, String), usize>, // (class_name, method_name) -> bytecode_start
    pub classes: HashMap<String, (Option<String>, Vec<(String, Vec<String>, Vec<crate::ast::Stmt>)>)>, // class_name -> (parent, methods)
    /// `live` variable registry: name → (deps, recompute_instr_start, recompute_instr_count)
    pub live_vars: HashMap<String, (Vec<String>, usize, usize)>,
    /// Instruction index -> original file/line. Only consulted when an error is reported, so the
    /// interpreter loop never touches it.
    pub line_table: LineTable,
    /// Call parameters are frame slots `0..arity` (`LoadSlot`/`StoreSlot`), not the named `arg0`,
    /// `arg1`, ... of the older scheme. Callers bind accordingly (see docs/call_frames.md).
    pub param_slots: bool,
    /// Debug info: names of the frame slots of each function body, `(first instruction, end, names)`
    /// where `names[i]` is the source name of slot `i` ("" when it has none, e.g. a loop temporary).
    /// Bodies nest (a closure is compiled inside its parent); the innermost range wins. Only the
    /// debugger reads it.
    pub slot_names: Vec<(usize, usize, Vec<String>)>,
    /// Starts of the methods whose `this` lives in frame slot `arity` (right after the parameters)
    /// instead of the call scope. The compiler only marks a method when every use of `this` in its
    /// body became a slot instruction (no closures, nested functions, generators or other named
    /// uses); every VM path that binds `this` asks [`Program::this_in_slot`]. See docs/call_frames.md.
    pub this_slots: crate::fast_hash::FastSet<usize>,
    /// Starts of the function and method bodies that never read or write a named variable (only
    /// slots, the stack, calls and field access; see `scope_free` in compiler.rs). A call into one
    /// that binds nothing by name needs no call scope: the VM skips pushing it and marks the call
    /// stack entry (`SCOPELESS_CALL` in vm.rs) so that `Ret` does not pop one.
    pub scopeless: crate::fast_hash::FastSet<usize>,
    /// Functions whose results are cached, by first instruction (`purity::assign_memo`, speed plan B1).
    /// Empty unless the text compiler found a pure function to cache and `KILLER_MEMO` is not `0`.
    pub memo: crate::fast_hash::FastMap<usize, crate::purity::MemoSpec>,
    /// `@memo` / `@nomemo` marks of the source, by function start.
    pub memo_marks: std::collections::HashMap<usize, crate::purity::Annotation>,
    /// Identifies this compiled program for the memo caches of a VM (unique per compilation).
    pub memo_uid: u64,
}

impl Program {
    /// True when the body starting at `start` touches no named variable (`Program::scopeless`).
    #[inline]
    pub fn scope_free(&self, start: usize) -> bool {
        !self.scopeless.is_empty() && self.scopeless.contains(&start)
    }

    /// True when the method starting at `start` reads `this` from frame slot `arity`.
    #[inline]
    pub fn this_in_slot(&self, start: usize) -> bool {
        !self.this_slots.is_empty() && self.this_slots.contains(&start)
    }

    /// Source names of the frame slots of the function whose body contains instruction `ip`.
    pub fn slot_names_at(&self, ip: usize) -> &[String] {
        self.slot_names
            .iter()
            .filter(|(start, end, _)| *start <= ip && ip < *end)
            .min_by_key(|(start, end, _)| end - start)
            .map(|(_, _, names)| names.as_slice())
            .unwrap_or(&[])
    }
}

/// Compact instruction-index -> (file, line) table. Entries are sorted by `start`; an entry
/// covers the instructions from `start` up to the next entry.
#[derive(Debug, Clone, Default)]
pub struct LineTable {
    pub files: Vec<String>,
    /// (first instruction index, index into `files`, 1-based line)
    pub entries: Vec<(u32, u32, u32)>,
}

impl LineTable {
    /// Record that the code from instruction `start` on belongs to `file:line`.
    pub fn push(&mut self, start: usize, file: &str, line: u32) {
        let file_idx = match self.files.iter().position(|f| f == file) {
            Some(i) => i as u32,
            None => {
                self.files.push(file.to_string());
                (self.files.len() - 1) as u32
            }
        };
        let start = start as u32;
        if let Some(last) = self.entries.last_mut() {
            if last.1 == file_idx && last.2 == line {
                return; // same statement continues
            }
            if last.0 == start {
                // an empty statement (no code of its own): the later one wins
                last.1 = file_idx;
                last.2 = line;
                return;
            }
        }
        self.entries.push((start, file_idx, line));
    }

    /// Original `(file, line)` of the instruction at `ip`.
    pub fn lookup(&self, ip: usize) -> Option<(&str, u32)> {
        let ip = ip as u32;
        let n = self.entries.partition_point(|e| e.0 <= ip);
        let (_, f, l) = *self.entries.get(n.checked_sub(1)?)?;
        Some((self.files.get(f as usize)?.as_str(), l))
    }
}

impl Program {
    pub fn parse(source: &str) -> Result<Self, VmError> {
        let mut raw_instructions: Vec<RawInstruction> = Vec::new();
        let mut labels: HashMap<String, usize> = HashMap::new();
        let mut function_arities_by_name: HashMap<String, usize> = HashMap::new();

        for (index, raw_line) in source.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            if let Some(rest) = line.strip_prefix("LABEL ") {
                let name = rest.trim();
                if name.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: LABEL requires name",
                        index + 1
                    )));
                }
                if labels.contains_key(name) {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: duplicate label `{name}`",
                        index + 1
                    )));
                }
                labels.insert(name.to_string(), raw_instructions.len());
                continue;
            }

            if let Some(rest) = line.strip_prefix("FUNC ") {
                let mut parts = rest.split_whitespace();
                let name = parts.next().unwrap_or("").trim();
                if name.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: FUNC requires name",
                        index + 1
                    )));
                }

                let arity = if let Some(arity_text) = parts.next() {
                    arity_text.parse::<usize>().map_err(|_| {
                        VmError::parse_error_simple(format!(
                            "Line {}: FUNC arity must be a non-negative integer",
                            index + 1
                        ))
                    })?
                } else {
                    0
                };

                if parts.next().is_some() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: FUNC format is `FUNC <name> [arity]`",
                        index + 1
                    )));
                }

                if labels.contains_key(name) {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: duplicate function `{name}`",
                        index + 1
                    )));
                }
                labels.insert(name.to_string(), raw_instructions.len());
                function_arities_by_name.insert(name.to_string(), arity);
                continue;
            }

            if let Some(rest) = line.strip_prefix("CONST_STR ") {
                let text = rest.trim();
                let cleaned = text
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .ok_or_else(|| {
                        VmError::parse_error_simple(format!("Line {}: CONST_STR requires quoted string", index + 1))
                    })?;
                raw_instructions.push(RawInstruction::Concrete(Instruction::ConstStr(
                    cleaned.to_string().into(),
                )));
                continue;
            }

            if let Some(rest) = line.strip_prefix("CONST_NUM ") {
                let value = rest.trim().parse::<f64>().map_err(|_| {
                    VmError::parse_error_simple(format!("Line {}: invalid number for CONST_NUM", index + 1))
                })?;
                raw_instructions.push(RawInstruction::Concrete(Instruction::ConstNum(value)));
                continue;
            }

            if let Some(rest) = line.strip_prefix("CONST_BOOL ") {
                let bool_text = rest.trim().to_ascii_lowercase();
                let value = match bool_text.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => {
                        return Err(VmError::parse_error_simple(format!(
                            "Line {}: CONST_BOOL must be true or false",
                            index + 1
                        )))
                    }
                };
                raw_instructions.push(RawInstruction::Concrete(Instruction::ConstBool(value)));
                continue;
            }

            if let Some(rest) = line.strip_prefix("STORE ") {
                let name = rest.trim();
                if name.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: STORE requires variable name",
                        index + 1
                    )));
                }
                raw_instructions.push(RawInstruction::Concrete(Instruction::Store(name.to_string())));
                continue;
            }

            if let Some(rest) = line.strip_prefix("LOAD ") {
                let name = rest.trim();
                if name.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: LOAD requires variable name",
                        index + 1
                    )));
                }
                raw_instructions.push(RawInstruction::Concrete(Instruction::Load(name.to_string())));
                continue;
            }

            if let Some(rest) = line.strip_prefix("JUMP_IF_FALSE ") {
                let target_text = rest.trim();
                if target_text.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: JUMP_IF_FALSE requires target",
                        index + 1
                    )));
                }
                if let Ok(target) = target_text.parse::<usize>() {
                    raw_instructions.push(RawInstruction::Concrete(Instruction::JumpIfFalse(target)));
                } else {
                    raw_instructions.push(RawInstruction::JumpIfFalseLabel(target_text.to_string()));
                }
                continue;
            }

            if let Some(rest) = line.strip_prefix("JUMP ") {
                let target_text = rest.trim();
                if target_text.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: JUMP requires target",
                        index + 1
                    )));
                }
                if let Ok(target) = target_text.parse::<usize>() {
                    raw_instructions.push(RawInstruction::Concrete(Instruction::Jump(target)));
                } else {
                    raw_instructions.push(RawInstruction::JumpLabel(target_text.to_string()));
                }
                continue;
            }

            if let Some(rest) = line.strip_prefix("CALL ") {
                let mut parts = rest.split_whitespace();
                let target_text = parts.next().unwrap_or("").trim();
                if target_text.is_empty() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: CALL requires target",
                        index + 1
                    )));
                }

                let arg_count = if let Some(arg_text) = parts.next() {
                    arg_text.parse::<usize>().map_err(|_| {
                        VmError::parse_error_simple(format!(
                            "Line {}: CALL arg_count must be a non-negative integer",
                            index + 1
                        ))
                    })?
                } else {
                    0
                };

                if parts.next().is_some() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: CALL format is `CALL <target> [arg_count]`",
                        index + 1
                    )));
                }

                if let Ok(target) = target_text.parse::<usize>() {
                    raw_instructions.push(RawInstruction::Concrete(Instruction::Call { target, arg_count }));
                } else {
                    raw_instructions.push(RawInstruction::CallLabel {
                        label: target_text.to_string(),
                        arg_count,
                    });
                }
                continue;
            }

            match line {
                "ENTER_SCOPE" => raw_instructions.push(RawInstruction::Concrete(Instruction::EnterScope)),
                "EXIT_SCOPE" => raw_instructions.push(RawInstruction::Concrete(Instruction::ExitScope)),
                "ADD" => raw_instructions.push(RawInstruction::Concrete(Instruction::Add)),
                "SUB" => raw_instructions.push(RawInstruction::Concrete(Instruction::Sub)),
                "MUL" => raw_instructions.push(RawInstruction::Concrete(Instruction::Mul)),
                "DIV" => raw_instructions.push(RawInstruction::Concrete(Instruction::Div)),
                "IDIV" | "INTDIV" | "FLOOR_DIV" => raw_instructions.push(RawInstruction::Concrete(Instruction::IntDiv)),
                "AND" => raw_instructions.push(RawInstruction::Concrete(Instruction::And)),
                "OR" => raw_instructions.push(RawInstruction::Concrete(Instruction::Or)),
                "EQ" => raw_instructions.push(RawInstruction::Concrete(Instruction::Eq)),
                "NE" => raw_instructions.push(RawInstruction::Concrete(Instruction::Ne)),
                "GT" => raw_instructions.push(RawInstruction::Concrete(Instruction::Gt)),
                "GE" => raw_instructions.push(RawInstruction::Concrete(Instruction::Ge)),
                "LT" => raw_instructions.push(RawInstruction::Concrete(Instruction::Lt)),
                "LE" => raw_instructions.push(RawInstruction::Concrete(Instruction::Le)),
                "RET" => raw_instructions.push(RawInstruction::Concrete(Instruction::Ret)),
                "POP" => raw_instructions.push(RawInstruction::Concrete(Instruction::Pop)),
                "PRINT" => raw_instructions.push(RawInstruction::Concrete(Instruction::Print)),
                "HALT" => raw_instructions.push(RawInstruction::Concrete(Instruction::Halt)),
                _ => {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: unknown instruction `{}`",
                        index + 1,
                        line
                    )))
                }
            }
        }

        let mut instructions = Vec::new();
        for raw in raw_instructions {
            let instruction = match raw {
                RawInstruction::Concrete(value) => value,
                RawInstruction::JumpLabel(label) => {
                    let target = labels
                        .get(&label)
                        .ok_or_else(|| VmError::parse_error_simple(format!("Unknown label `{label}` for JUMP")))?;
                    Instruction::Jump(*target)
                }
                RawInstruction::JumpIfFalseLabel(label) => {
                    let target = labels.get(&label).ok_or_else(|| {
                        VmError::parse_error_simple(format!("Unknown label `{label}` for JUMP_IF_FALSE"))
                    })?;
                    Instruction::JumpIfFalse(*target)
                }
                RawInstruction::CallLabel { label, arg_count } => {
                    let target = labels
                        .get(&label)
                        .ok_or_else(|| VmError::parse_error_simple(format!("Unknown label `{label}` for CALL")))?;
                    Instruction::Call {
                        target: *target,
                        arg_count,
                    }
                }
            };
            instructions.push(instruction);
        }

        let mut function_arities: HashMap<usize, usize> = HashMap::new();
        for (name, arity) in &function_arities_by_name {
            if let Some(target) = labels.get(name) {
                function_arities.insert(*target, *arity);
            }
        }

        let mut function_names = HashMap::new();
        for (name, target) in labels.iter() {
            if let Some(_arity) = function_arities_by_name.get(name) {
                function_names.insert(*target, name.clone());
            }
        }

        Ok(Self {
            instructions,
            function_arities,
            function_names,
            method_bytecode: HashMap::new(),
            classes: HashMap::new(),
            live_vars: HashMap::new(),
            line_table: LineTable::default(),
            param_slots: false,
            slot_names: Vec::new(),
            this_slots: Default::default(),
            scopeless: Default::default(),
            memo: Default::default(),
            memo_marks: Default::default(),
            memo_uid: 0,
        })
    }
}
