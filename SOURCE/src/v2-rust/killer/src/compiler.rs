use std::collections::{HashMap, HashSet};

use crate::bytecode::{Instruction, Program};
use crate::error::VmError;

/// Array methods that mutate the receiver; compiled as store-back assignment.
const MUTATING_ARRAY_METHODS: &[&str] = &["push", "pop", "shift", "unshift"];

// Helper function to collect variables from a pattern
fn collect_pattern_vars(pattern: &crate::ast::Pattern, vars: &mut HashSet<String>) {
    use crate::ast::Pattern;
    match pattern {
        Pattern::Identifier(name) => {
            vars.insert(name.clone());
        }
        Pattern::Array(patterns) => {
            for p in patterns {
                collect_pattern_vars(p, vars);
            }
        }
        Pattern::Object(pairs) => {
            for (_key, pattern) in pairs {
                collect_pattern_vars(pattern, vars);
            }
        }
    }
}

// Helper function to collect all variable references from statements
fn collect_var_references(stmts: &[crate::ast::Stmt]) -> HashSet<String> {
    let mut vars = HashSet::new();
    for stmt in stmts {
        collect_stmt_vars(stmt, &mut vars);
    }
    vars
}

fn collect_stmt_vars(stmt: &crate::ast::Stmt, vars: &mut HashSet<String>) {
    use crate::ast::Stmt;
    match stmt {
        Stmt::Let { pattern, value } | Stmt::Quality { pattern, value } | Stmt::Assign { pattern, value } => {
            collect_pattern_vars(pattern, vars);
            collect_expr_vars(value, vars);
        }
        Stmt::IndexAssign {
            object: _,
            index,
            value,
        } => {
            collect_expr_vars(index, vars);
            collect_expr_vars(value, vars);
        }
        Stmt::Print(args) => {
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Stmt::Expr(expr) => {
            collect_expr_vars(expr, vars);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expr_vars(condition, vars);
            for s in then_branch {
                collect_stmt_vars(s, vars);
            }
            for s in else_branch {
                collect_stmt_vars(s, vars);
            }
        }
        Stmt::While { condition, body } | Stmt::DoWhile { condition, body } => {
            collect_expr_vars(condition, vars);
            for s in body {
                collect_stmt_vars(s, vars);
            }
        }
        Stmt::For { iterable, body, .. } => {
            collect_expr_vars(iterable, vars);
            for s in body {
                collect_stmt_vars(s, vars);
            }
        }
        Stmt::Return(Some(expr)) => {
            collect_expr_vars(expr, vars);
        }
        Stmt::Try {
            try_body,
            catch_body,
            finally_body,
            ..
        } => {
            for s in try_body {
                collect_stmt_vars(s, vars);
            }
            for s in catch_body {
                collect_stmt_vars(s, vars);
            }
            for s in finally_body {
                collect_stmt_vars(s, vars);
            }
        }
        Stmt::Throw(expr) => {
            collect_expr_vars(expr, vars);
        }
        Stmt::Switch {
            expression,
            cases,
            default,
        } => {
            collect_expr_vars(expression, vars);
            for (case_expr, case_stmts) in cases {
                collect_expr_vars(case_expr, vars);
                for s in case_stmts {
                    collect_stmt_vars(s, vars);
                }
            }
            for s in default {
                collect_stmt_vars(s, vars);
            }
        }
        Stmt::Match { expression, arms } => {
            collect_expr_vars(expression, vars);
            for arm in arms {
                collect_match_pattern_vars(&arm.pattern, vars);
                if let Some(guard) = &arm.guard {
                    collect_expr_vars(guard, vars);
                }
                for s in &arm.body {
                    collect_stmt_vars(s, vars);
                }
            }
        }
        Stmt::LiveDecl { name, expr } => {
            vars.insert(name.clone());
            collect_expr_vars(expr, vars);
        }
        Stmt::BelieveDecl { name, value, margin } => {
            vars.insert(name.clone());
            collect_expr_vars(value, vars);
            collect_expr_vars(margin, vars);
        }
        Stmt::KalaCall { prompt, with_vars } => {
            collect_expr_vars(prompt, vars);
            for v in with_vars {
                vars.insert(v.clone());
            }
        }
        _ => {}
    }
}

fn collect_match_pattern_vars(pat: &crate::ast::MatchPattern, vars: &mut HashSet<String>) {
    use crate::ast::MatchPattern;
    match pat {
        MatchPattern::Identifier(name) if name != "_" => {
            vars.insert(name.clone());
        }
        MatchPattern::Array(pats) => {
            for p in pats {
                collect_match_pattern_vars(p, vars);
            }
        }
        MatchPattern::Object(pairs) => {
            for (_, p) in pairs {
                collect_match_pattern_vars(p, vars);
            }
        }
        _ => {}
    }
}

fn collect_expr_vars(expr: &crate::ast::Expr, vars: &mut HashSet<String>) {
    use crate::ast::Expr;
    match expr {
        Expr::Identifier(name) => {
            vars.insert(name.clone());
        }
        Expr::Binary { left, op: _, right } => {
            collect_expr_vars(left, vars);
            collect_expr_vars(right, vars);
        }
        Expr::Ternary {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_expr_vars(condition, vars);
            collect_expr_vars(then_expr, vars);
            collect_expr_vars(else_expr, vars);
        }
        Expr::PrefixInc(name) | Expr::PrefixDec(name) | Expr::PostfixInc(name) | Expr::PostfixDec(name) => {
            vars.insert(name.clone());
        }
        Expr::Call { callee: _, args } => {
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Expr::BuiltinCall { name: _, args } => {
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Expr::CallExpr { callee, args } => {
            collect_expr_vars(callee, vars);
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Expr::MethodCall {
            object,
            method: _,
            args,
        } => {
            collect_expr_vars(object, vars);
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Expr::Array(elements) => {
            for elem in elements {
                collect_expr_vars(elem, vars);
            }
        }
        Expr::Index { object, index } => {
            collect_expr_vars(object, vars);
            collect_expr_vars(index, vars);
        }
        Expr::Dict(pairs) => {
            for (key, value) in pairs {
                collect_expr_vars(key, vars);
                collect_expr_vars(value, vars);
            }
        }
        Expr::Range { start, end, step } => {
            collect_expr_vars(start, vars);
            collect_expr_vars(end, vars);
            if let Some(s) = step {
                collect_expr_vars(s, vars);
            }
        }
        Expr::New { class_name: _, args } => {
            for arg in args {
                collect_expr_vars(arg, vars);
            }
        }
        Expr::FunctionExpr { params, body } => {
            // Don't collect vars from nested function bodies - they have their own scope
            // But we need to track that this function is defined
            let inner_vars = collect_var_references(body);
            // Only include variables that are NOT parameters
            for var in inner_vars {
                if !params.contains(&var) {
                    vars.insert(var);
                }
            }
        }
        Expr::History { name, .. } => {
            vars.insert(name.clone());
        }
        _ => {}
    }
}

#[derive(Debug, Default)]
struct LoopContext {
    loop_start: usize,
    break_jumps: Vec<usize>,
    scope_depth_at_start: usize,
}

#[derive(Debug, Default)]
struct CompilerState {
    instructions: Vec<Instruction>,
    /// Frame slots currently held by list-comprehension temporaries (offsets above `next_slot`).
    lc_temps: u16,
    /// Call parameters live in frame slots `0..arity` (see docs/call_frames.md); false = the old named `argN`.
    param_slots: bool,
    /// Debug info: `(body start, body end, slot names)` per function (see `Program::slot_names`).
    slot_names: Vec<(usize, usize, Vec<String>)>,
    /// Methods whose `this` is frame slot `arity` (see `Program::this_slots`).
    this_slots: Vec<usize>,
    function_arities: HashMap<usize, usize>,
    functions: HashMap<String, FunctionMeta>,
    /// Names of the function definitions currently being compiled (outermost first); nested
    /// non-capturing functions are registered under `outer/inner` so two outers may reuse a name.
    fn_scope: Vec<String>,
    pending_calls: Vec<PendingCall>,
    /// Bytecode start of the function wrapper made for each builtin used as a value.
    builtin_wrappers: HashMap<String, usize>,
    pending_spawn_calls: Vec<PendingCall>, // v2.2: SpawnCallDirect forward refs
    function_counter: usize,
    /// Track top-level variable names so function bodies can reference them
    /// via named Store/Load (outer_vars in CompileContext).
    known_top_level_vars: std::collections::HashSet<String>,
    /// Top-level variables that functions mention: stored by name so functions can see them
    /// (see `scan_globals`).
    global_vars: std::collections::HashSet<String>,
    /// Loop variable names that must stay named: some function body reads them by name (found by a
    /// first compile, see `compile_normalized`).
    banned_loop_vars: std::collections::HashSet<String>,
    /// Names of the top-level loop variables compiled into slots.
    loop_slotted: std::collections::HashSet<String>,
    /// Names of the top-level comprehension variables compiled into slots.
    comp_slotted: std::collections::HashSet<String>,
    /// `[start, end)` of every function and method body.
    fn_ranges: Vec<(usize, usize)>,
    /// Top-level `for` variables may live in frame slots (`ForNextSlot`, see `loop_var_slot_ok`).
    loop_slots: bool,
    /// Names whose slot was made by a top-level (unscoped) slot loop variable -> that slot.
    loop_origin: HashMap<String, u16>,
    /// Indexes of the generic-path `StoreSlot`s of slot loop variables (see `plain_assigned`).
    loop_fallback_stores: HashSet<usize>,
    /// Functions rebound by a decorator: calls go through the variable, not the original code.
    decorated: std::collections::HashSet<String>,
    /// `@memo` / `@nomemo` before a `fn` (function start before optimization -> mark).
    memo_marks: Vec<(usize, crate::purity::Annotation)>,
    /// Parameter names of every `fn` in the file (pre-scanned), for keyword arguments.
    signatures: HashMap<String, Vec<String>>,
    /// `static fn` methods: (class, method) -> (bytecode start, arity)
    static_methods: HashMap<(String, String), (usize, usize)>,
    /// Class metadata: class_name → (parent, [(method_name, params)])
    /// Used to populate Program.classes and method_bytecode.
    class_defs: HashMap<String, (Option<String>, Vec<(String, Vec<String>)>)>,
    /// Method bytecode map: (class_name, method_name) → bytecode_start index.
    method_bytecode: HashMap<(String, String), usize>,
    /// `live` variable registry: name → (deps, recompute_instr_start, recompute_instr_count)
    live_vars: HashMap<String, (Vec<String>, usize, usize)>,
    /// (first instruction index, line number in the rewritten text) of every statement compiled;
    /// becomes `Program::line_table` once mapped back to the user's files.
    line_marks: Vec<(usize, usize)>,
    /// Loop / comprehension variables currently in scope. They are stored by name (not in a
    /// slot), so a call `g(x)` on one must still be compiled as a call through the variable.
    named_locals: Vec<String>,
    /// Blocks that currently have a runtime scope (`EnterScope`), outermost first. The blocks of
    /// the function being compiled are the topmost `runtime_scope_depth` entries.
    open_blocks: Vec<OpenBlock>,
    /// Non-zero while compiling the body of a `while` loop: its blocks keep their scopes, because the
    /// native loop recognizers (jit_x86 `on_loop_back`) look at the exact instruction layout of
    /// `while` loops and must see the same code as before.
    in_while_body: usize,
}

/// A block whose `EnterScope` is already emitted but whose end is not yet compiled.
#[derive(Debug)]
struct OpenBlock {
    /// Index of its `EnterScope`.
    enter: usize,
    /// Indexes of the `ExitScope` instructions that `return` / `break` / `continue` inside it
    /// emitted to leave this particular block.
    early_exits: Vec<usize>,
}

/// True for instructions that can neither create a name in the innermost scope nor look at it, so
/// a block made only of them behaves the same with or without a runtime scope of its own.
/// Anything not listed (stores by name, `for` loops, `try`, closures, debugger hooks, imports ...)
/// keeps its scope.
fn scope_neutral(ins: &Instruction) -> bool {
    use Instruction as I;
    match ins {
        I::ConstStr(_)
        | I::ConstNum(_)
        | I::ConstBool(_)
        | I::ConstNull
        | I::Load(_)
        | I::LoadSlot(_)
        | I::StoreSlot(_)
        | I::AppendSlot(_)
        | I::GetField(_)
        | I::Add
        | I::Sub
        | I::Mul
        | I::Div
        | I::IntDiv
        | I::Mod
        | I::And
        | I::Or
        | I::Not
        | I::Eq
        | I::Ne
        | I::Gt
        | I::Ge
        | I::Lt
        | I::Le
        | I::Jump(_)
        | I::JumpIfFalse(_)
        | I::AndShort(_)
        | I::OrShort(_)
        | I::CoalesceShort(_)
        | I::Call { .. }
        | I::CallDynamic { .. }
        | I::CallMethodDynamic { .. }
        | I::NewObjectN(..)
        | I::Ret
        | I::Pop
        | I::Print
        | I::PrintMultiple(_)
        | I::BuildArray(_)
        | I::BuildDict(_)
        | I::IndexRead
        | I::IndexWriteSlot(_)
        | I::ExitScope
        | I::Nop
        | I::NullCoalesce => true,
        // a slot loop variable binds no name (its generic path stores the slot, see `ForNextSlot`)
        I::ForNextSlot { .. } | I::RangeInit { .. } | I::AddSlotConst(..) | I::CallBuiltinId(..) => true,
        // `Math[k] = v` and friends bind a variable (see the VM's `IndexWrite`)
        I::IndexWrite(name) => !matches!(name.as_str(), "Math" | "Physics" | "Array"),
        // builtins never touch the scopes, except the debugger checkpoint
        I::CallBuiltin(name, _) => !name.starts_with("__"),
        _ => false,
    }
}

/// `KILLER_NO_FUSION=1` compiles without the code-shrinking shortcuts (no-scope blocks, lazy
/// `range` loops, fused instructions) so a program can be run both ways and the results compared
/// (see tests/fusion_diff.rs).
fn fusion_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("KILLER_NO_FUSION").is_some())
}
/// Parameters in frame slots, unless `KILLER_NO_PARAM_SLOTS` is set (the differential tests in
/// tests/slots_diff.rs run every program both ways).
fn param_slots_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_PARAM_SLOTS").is_none())
}
thread_local! {
    /// Set by the REPL: every line is compiled on its own and only named variables outlive it.
    static NAMED_LOOP_VARS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Compile top-level `for` variables by name on this thread (the REPL: a later line must still see
/// the loop variable of an earlier one).
pub fn set_named_loop_vars(on: bool) {
    NAMED_LOOP_VARS.with(|c| c.set(on));
}

/// Top-level `for` variables may live in frame slots (`Instruction::ForNextSlot`), unless
/// `KILLER_NO_LOOP_SLOTS` is set (tests/loop_slots.rs runs every program both ways), the REPL
/// asked for names, or the program can reach variables by name at run time: `eval` / `exec`,
/// `locals` / `globals` / `vars`, the debugger, `live` variables, history reads (`x@-1`) and
/// imports or `global` / `nonlocal` declarations.
fn loop_slots_allowed(lines: &[(usize, String)]) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("KILLER_NO_LOOP_SLOTS").is_none()) || NAMED_LOOP_VARS.with(|c| c.get()) {
        return false;
    }
    const DYNAMIC: &[&str] = &[
        "eval",
        "exec",
        "locals",
        "globals",
        "vars",
        "debug",
        "debugger",
        "__dl",
        "live",
        "import",
        "require",
        "include",
        "use",
        "from",
        "global",
        "nonlocal",
        "del",
        "delete_var",
        "unset",
    ];
    for (_, line) in lines {
        if line.contains("@-") || line.contains("@ -") {
            return false;
        }
        let mut word = String::new();
        for c in line.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                if DYNAMIC.contains(&word.as_str()) {
                    return false;
                }
                word.clear();
            }
        }
    }
    true
}

/// A `for` loop variable that can be a frame slot: top level only (a function's own loop variables
/// stay named), a plain name that no function / method / closure body reads by name (so no call
/// made from the loop can see it; `banned_loop_vars`), not a named top-level variable already.
fn loop_var_slot_ok(var: &str, state: &CompilerState, context: &CompileContext) -> bool {
    state.loop_slots
        && !context.in_function
        && is_valid_name(var)
        && !var.starts_with("__")
        && !state.banned_loop_vars.contains(var)
        && !state.global_vars.contains(var)
        && !state.known_top_level_vars.contains(var)
        && !context.global_decls.contains(var)
        && !context.closure.boxed.contains_key(var)
        && (context.slot_map.contains_key(var) || !mentions_name(&state.instructions, var))
}

/// A comprehension variable that can be a hidden frame slot (speed plan A3): top level, a single
/// plain name, and (checked after a first compile, `banned_loop_vars`) no instruction anywhere in the
/// program names it, because the named variable used to stay visible after the comprehension.
fn comp_var_slot_ok(var: &str, state: &CompilerState, context: &CompileContext) -> bool {
    state.loop_slots
        && !context.in_function
        && is_valid_name(var)
        && !var.starts_with("__")
        && !state.banned_loop_vars.contains(var)
        && !state.global_vars.contains(var)
        && !state.known_top_level_vars.contains(var)
        && !context.global_decls.contains(var)
        && !context.closure.boxed.contains_key(var)
}

/// Slot `slot` (made by a top-level slot loop variable) was also assigned by a plain assignment:
/// some `StoreSlot(slot)` is not the generic-path store of a `ForNextSlot`.
fn plain_assigned(state: &CompilerState, slot: u16) -> bool {
    state.instructions.iter().enumerate().any(|(i, ins)| {
        matches!(ins, Instruction::StoreSlot(s) if *s == slot) && !state.loop_fallback_stores.contains(&i)
    })
}

/// Some instruction already compiled reads, writes or captures the variable `name` by name (code
/// before a loop, or earlier in a loop body that runs again: it must keep seeing the named binding).
fn mentions_name(code: &[Instruction], name: &str) -> bool {
    use Instruction as I;
    code.iter().any(|ins| match ins {
        I::Load(n)
        | I::Store(n)
        | I::StoreLocal(n)
        | I::BoxVar(n)
        | I::IndexWrite(n)
        | I::LoadField { name: n, .. }
        | I::LoadIndexStr { name: n, .. }
        | I::LoadOrBuiltin { name: n, .. }
        | I::LoadHistory { name: n, .. } => n == name,
        I::ForNext { var, .. } => var == name,
        I::ConstFunc { captured_names, .. } => captured_names.iter().any(|c| c == name),
        I::CallMethod { object_name, .. } => object_name == name,
        // evaluated from source text at run time
        I::ListComp {
            expr_src,
            iterable_src,
            cond_src,
            ..
        } => [Some(expr_src), Some(iterable_src), cond_src.as_ref()]
            .into_iter()
            .flatten()
            .any(|t| t.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name)),
        I::RegisterLive { deps, .. } => deps.iter().any(|d| d == name),
        _ => false,
    })
}

/// Closures whose body never assigns a captured name skip the write-back at `Ret`, unless
/// `KILLER_NO_RO_CAPTURES` is set (tests/capture_diff.rs runs every program both ways).
fn ro_captures_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_RO_CAPTURES").is_none())
}
/// Read-only by-value captures live in frame slots after the parameters, unless
/// `KILLER_NO_CAP_SLOTS` is set (tests/capture_diff.rs compares both).
fn cap_slots_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_CAP_SLOTS").is_none())
}
/// Read parameter `idx` of the function being compiled.
fn param_ld(slots: bool, idx: usize) -> Instruction {
    if slots {
        Instruction::LoadSlot(idx as u16)
    } else {
        Instruction::Load(format!("arg{}", idx))
    }
}
/// Write parameter `idx` (value on the stack).
fn param_st(slots: bool, idx: usize) -> Instruction {
    if slots {
        Instruction::StoreSlot(idx as u16)
    } else {
        Instruction::Store(format!("arg{}", idx))
    }
}
/// `this` in a frame slot (speed plan A1): rewrite the body `[start, end)` of an instance method so that
/// it reads `this` from frame slot `slot` (the binders put the receiver right after the parameters, see
/// `Program::this_slots`). Only when every mention of `this` is a plain `Load("this")` (also the
/// implicit `return this` of `init`) or an `obj.f = v` write `IndexWrite("this")`, and nothing in the
/// body could look `this` up by name later: no closures (`ConstFunc` captures by name), no nested
/// function bodies, no generators, no debugger checkpoints. Returns false (body unchanged) otherwise.
fn this_slot_rewrite(state: &mut CompilerState, start: usize, end: usize, slot: u16) -> bool {
    let end = end.min(state.instructions.len());
    if state.function_arities.keys().any(|&k| k > start && k < end) {
        return false;
    }
    let mut uses = Vec::new();
    for (i, ins) in state.instructions[start..end].iter().enumerate() {
        match ins {
            Instruction::Load(n) | Instruction::IndexWrite(n) if n == "this" => uses.push(start + i),
            Instruction::ConstFunc { .. }
            | Instruction::MakeGenerator
            | Instruction::Yield
            | Instruction::DebugLine(_) => return false,
            Instruction::CallBuiltin(name, _) if name == "__dl" => return false,
            other => {
                if format!("{other:?}").contains("\"this\"") {
                    return false;
                }
            }
        }
    }
    for i in uses {
        let ins = &mut state.instructions[i];
        *ins = match ins {
            Instruction::Load(_) => Instruction::LoadSlot(slot),
            _ => Instruction::IndexWriteSlot(slot),
        };
    }
    true
}

/// An instruction that neither reads nor writes a named variable, nor binds or inspects the innermost
/// scope: slot and stack operations, arithmetic and comparisons, jumps, calls (callees push their own
/// scope), returns, literals, field reads, slot index writes and builtins called by id. Everything else
/// (named loads and stores, `for` loop variables, block scopes, closures, generators, `try`, builtins
/// called by name, imports, debugger checkpoints, tail calls) is not.
fn scope_free(ins: &Instruction) -> bool {
    use Instruction as I;
    matches!(
        ins,
        I::ConstStr(_)
            | I::ConstNum(_)
            | I::ConstBool(_)
            | I::ConstNull
            | I::ConstTrit(_)
            | I::ConstBigInt(_)
            | I::LoadSlot(_)
            | I::StoreSlot(_)
            | I::AppendSlot(_)
            | I::LoadSlotField { .. }
            | I::LoadSlotIndexStr { .. }
            | I::LoadSlotConstOp { .. }
            | I::SlotFieldUpdate(_)
            | I::NullRet
            | I::AddSlotConst(..)
            | I::SubSlotConst(..)
            | I::LtSlotConst(..)
            | I::GtSlotConst(..)
            | I::GeSlotConst(..)
            | I::LeSlotConst(..)
            | I::EqSlotConst(..)
            | I::PrefixStrSlot { .. }
            | I::SlotStrSuffix { .. }
            | I::PrefixSlotSuffix { .. }
            | I::Add
            | I::Sub
            | I::Mul
            | I::Div
            | I::IntDiv
            | I::Mod
            | I::And
            | I::Or
            | I::AndShort(_)
            | I::OrShort(_)
            | I::CoalesceShort(_)
            | I::Not
            | I::Eq
            | I::Ne
            | I::Gt
            | I::Ge
            | I::Lt
            | I::Le
            | I::Jump(_)
            | I::JumpIfFalse(_)
            | I::Call { .. }
            | I::CallDynamic { .. }
            | I::Ret
            | I::Pop
            | I::BuildArray(_)
            | I::BuildDict(_)
            | I::IndexRead
            | I::IndexWriteSlot(_)
            | I::CallBuiltinId(..)
            | I::NewObjectN(..)
            | I::CallMethodDynamic { .. }
            | I::GetField(_)
            | I::CallSuper { .. }
            | I::Raise
            | I::Nop
    )
}

/// `Program::scopeless`: the recorded function and method bodies (`slot_names` ranges, already in final
/// instruction numbering) whose every instruction is [`scope_free`]. A nested body lies inside its
/// parent's range (behind a jump); the parent then also has to be scope-free as a whole, which is
/// conservative. Off with `KILLER_NO_IC`.
fn scopeless_bodies(
    code: &[Instruction],
    bodies: &[(usize, usize, Vec<String>)],
    arities: &HashMap<usize, usize>,
) -> crate::fast_hash::FastSet<usize> {
    let mut out = crate::fast_hash::FastSet::default();
    // debugger builds list the call stack's return addresses: keep every call scoped there
    let debug = code
        .iter()
        .any(|i| matches!(i, Instruction::DebugLine(_)) || matches!(i, Instruction::CallBuiltin(n, _) if n == "__dl"));
    if !crate::vm::fast_ic_enabled() || debug {
        return out;
    }
    for (start, end, _) in bodies {
        let (start, end) = (*start, (*end).min(code.len()));
        if start < end && arities.contains_key(&start) && code[start..end].iter().all(scope_free) {
            out.insert(start);
        }
    }
    out
}

/// First free frame slot of a function with `nparams` parameters.
fn first_free_slot(state: &CompilerState, nparams: usize) -> u16 {
    if state.param_slots {
        nparams as u16
    } else {
        0
    }
}
fn scope_elision_enabled() -> bool {
    !fusion_off()
}
fn lazy_range_enabled() -> bool {
    !fusion_off()
}

/// Number of arguments (1 or 2) when `src` is exactly one call `range(...)`, else `None`.
fn range_call_argc(src: &str) -> Option<usize> {
    let s = src.trim();
    let inner = s.strip_prefix("range(")?.strip_suffix(')')?;
    let mut depth = 0i32;
    let mut commas = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return None; // the `)` that closes `range(` is not the last one
                }
            }
            ',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    if depth != 0 || quote.is_some() || inner.trim().is_empty() {
        return None;
    }
    (commas <= 1).then_some(commas + 1)
}

/// After the iterable of a `for` loop was compiled: when it was a plain `range(a)` / `range(a, b)`
/// call, put a `RangeInit` in front of the `range` builtin call (see `Instruction::RangeInit`).
fn mark_lazy_range(state: &mut CompilerState, iter_src: &str, iter_slot: u16, idx_slot: u16) {
    if !lazy_range_enabled() {
        return;
    }
    let Some(argc) = range_call_argc(iter_src) else { return };
    // `range(..)` is compiled as a call that `patch_pending_calls` later turns into the builtin
    // (or, when the script defines its own `range`, into a call of that function: the
    // `RangeInit` is then turned into a `Nop` there)
    let at = state.instructions.len();
    let is_pending_range = at > 0
        && matches!(state.instructions.last(), Some(Instruction::Call { target: usize::MAX, arg_count }) if *arg_count == argc)
        && matches!(state.pending_calls.last(), Some(p) if p.function_name == "range" && p.arg_count == argc && p.instruction_index == at - 1);
    if is_pending_range {
        let call = state.instructions.pop().expect("checked");
        state.instructions.push(Instruction::RangeInit {
            argc,
            iter: iter_slot,
            idx: idx_slot,
        });
        state.instructions.push(call);
        if let Some(p) = state.pending_calls.last_mut() {
            p.instruction_index = at;
        }
    }
}

/// Emit one `ExitScope` that leaves the block at `depth` (1 = outermost block of the function).
fn emit_exit_scope(state: &mut CompilerState, scope_depth_now: usize, depth: usize) {
    let at = state.instructions.len();
    state.instructions.push(Instruction::ExitScope);
    if let Some(first) = state.open_blocks.len().checked_sub(scope_depth_now) {
        if let Some(block) = state.open_blocks.get_mut(first + depth - 1) {
            block.early_exits.push(at);
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct FunctionMeta {
    start: usize,
    arity: usize,
}

#[derive(Debug, Clone)]
struct PendingCall {
    instruction_index: usize,
    function_name: String,
    arg_count: usize,
    line_no: usize,
}

#[derive(Debug, Default)]
struct CompileContext {
    loop_stack: Vec<LoopContext>,
    in_function: bool,
    /// Set while compiling a function body; enables self tail-call (`TailCall`) lowering.
    current_function_name: Option<String>,
    params: HashMap<String, usize>,
    // Compile-time slot table for fast variable access.
    // Maps variable name → integer slot index (u16) for the current function scope.
    // Only plain local variables use slots; special names (arg0, __temp_, etc.) use named Store/Load.
    slot_map: HashMap<String, u16>,
    next_slot: u16,
    /// Names of variables from an enclosing scope (e.g. top-level vars visible to functions).
    /// Assignment to these emits `Store(name)` so the VM updates the outer named scope.
    outer_vars: std::collections::HashSet<String>,
    /// Names declared `global` inside the current function: assignment writes the top-level variable.
    global_decls: std::collections::HashSet<String>,
    /// True while compiling the last statement of a function body (its value is the implicit return).
    tail_position: bool,
    /// The function body ended in a bare expression whose value was left on the stack.
    tail_value: bool,
    /// Set by an `if` in tail position: the next block compiled treats its last statement as the
    /// function's return value (see `compile_if_statement`).
    tail_block: bool,
    runtime_scope_depth: usize,
    /// The function being compiled contains `yield` (it is a generator).
    in_generator: bool,
    /// `try ... finally` blocks being compiled in this function, innermost last.
    finally_stack: Vec<FinallyEntry>,
    /// Exception-handler frames pushed by the `try` blocks around the code being compiled.
    try_depth: usize,
    /// Shared-variable (closure) bookkeeping for this function; see `closure_scan`.
    closure: ClosureInfo,
    /// Names created in a frame slot by `let` (block-scoped); plain assignments stay function-scoped.
    let_new: Vec<String>,
    /// `(slot, name)` of the locals that went out of scope at the end of a block, for the debug info
    /// (see `record_slot_names`).
    slot_log: Vec<(u16, String)>,
}

/// Which variables of a function live in shared cells and which ones it received from an
/// enclosing function.
#[derive(Debug, Default, Clone)]
struct ClosureInfo {
    /// Boxed locals: name -> line of their first assignment (0 for parameters).
    boxed: HashMap<String, usize>,
    /// Names this function captured from its enclosing function.
    captured: std::collections::HashSet<String>,
    /// `state.named_locals` length when this function started: loop variables above it are its own.
    loop_base: usize,
}

/// A `finally` body that must also run when `return` / `break` / `continue` leaves its `try`.
#[derive(Debug, Clone)]
struct FinallyEntry {
    /// The `{ ... }` block of the `finally` clause.
    body: Vec<(usize, String)>,
    /// `loop_stack` depth where the `try` sits: a `break` / `continue` leaves it only when the
    /// loop it targets is at least this deep.
    loop_depth: usize,
    /// `try_depth` before the `try` pushed its handler frames.
    depth_before: usize,
}

pub fn compile_killer_subset(source: &str) -> Result<Program, VmError> {
    // Windows editors and `Set-Content -Encoding UTF8` prepend a byte-order mark; it is not source text.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    // Every rewriting pass returns its text plus a per-line map back to its input; composing them
    // (see `sourcemap`) tells us the original file and line of each line the compiler sees.
    crate::limits::check_source(source)?;
    let (imported, map) = crate::imports::resolve_mapped(source).map_err(VmError::parse_error_simple)?;
    if imported.len() != source.len() {
        crate::limits::check_source(&imported)?;
    }
    compile_imported(&imported, &map).map_err(|e| match e {
        // a `"...` left open breaks the lines after it in confusing ways: name the real cause
        VmError::ParseError { .. } => match crate::hints::unterminated_string(&imported) {
            Some((line, quote)) => remap_error(
                VmError::parse_error_simple(format!(
                    "Line {}: {}",
                    line,
                    crate::hints::unterminated_string_message(quote)
                )),
                &map,
            ),
            None => e,
        },
        other => other,
    })
}

/// The passes of [`compile_killer_subset`] after imports were resolved (`map` maps `imported` to the user's files).
fn compile_imported(imported: &str, map: &crate::sourcemap::SourceMap) -> Result<Program, VmError> {
    // `@lang { ... }` bodies are taken verbatim from the untouched text before any other pass can
    // strip `//` / `--`, re-indent or rewrite quotes in them (same line count, so `map` is unchanged)
    // A block that never closes is an error here, never a fallback to another parser.
    let imported =
        crate::polyglot_front::extract(imported).map_err(|m| remap_error(VmError::parse_error_simple(m), map))?;
    // `x // 2` would silently become `x` (`//` starts a comment): make that mistake an error
    if let Some(line) = crate::hints::silent_floor_division(&imported) {
        return Err(remap_error(
            VmError::parse_error_simple(format!("Line {}: {}", line, crate::hints::FLOOR_DIVISION_MESSAGE)),
            map,
        ));
    }
    // `i--` would silently become `i` (`--` starts a comment): make that mistake an error too
    if let Some(line) = crate::hints::silent_decrement(&imported) {
        return Err(remap_error(
            VmError::parse_error_simple(format!("Line {}: {}", line, crate::hints::DECREMENT_MESSAGE)),
            map,
        ));
    }
    // `test "name" { }` blocks become functions (same line count, so `map` is unchanged)
    let imported = crate::testfw::lower(&imported);
    // `const NAME = value`: assigning it again is a compile error; the word `const` is removed (same line count)
    let imported = crate::controlflow::check_consts(&imported).map_err(|e| remap_error(e, map))?;
    // `private fn name()` / `private field` inside a class: mangled inside the class, an error elsewhere (same line count)
    let imported = crate::controlflow::check_private(&imported).map_err(|e| remap_error(e, map))?;
    let checked = crate::typecheck::process(&imported).map_err(|e| remap_error(e, map))?;
    let (lowered, pass) = crate::controlflow::lower_mapped(&checked);
    let map = map.compose(&pass);
    let (lifted, pass) = crate::lambda::lift_mapped(&lowered);
    let map = map.compose(&pass);
    let (sugared, pass) = crate::sugar::preprocess_mapped(&lifted, &|l| parse_polyglot_header(l).is_some());
    let map = map.compose(&pass);
    let source = sugared.as_str();

    // Phase 0: Convert indentation-based syntax → brace-delimited syntax,
    // and strip `--` / `//` comments.  Must run before preprocess_polyglot so that
    // subsequent stages always see `{}`-delimited blocks.
    let (indented, pass) = preprocess_indentation_mapped(source);
    let map = map.compose(&pass);
    // Pre-process @lang{} blocks BEFORE normalize_lines() splits braces.
    // This preserves embedded language code (Go, Rust, etc.) that uses { }.
    let (preprocessed, pass) = preprocess_polyglot_mapped(&indented);
    let map = map.compose(&pass);
    let preprocessed = preprocess_ui_sugar(&preprocessed); // one output line per input line
    let lines = normalize_lines(&preprocessed);
    compile_normalized(&lines, &map).map_err(|e| remap_error(e, &map))
}

/// Rewrite the line numbers inside a compile error from the compiler's text to the user's files.
fn remap_error(error: VmError, map: &crate::sourcemap::SourceMap) -> VmError {
    match error {
        VmError::ParseError {
            message,
            location,
            suggestion,
        } => {
            // `a // 2` is a comment, which leaves the line broken in confusing ways: name the cause
            let hint = message
                .strip_prefix("Line ")
                .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| map.loc(n))
                .and_then(|l| map.source_line(l))
                .and_then(crate::hints::floor_division_hint);
            let mut message = crate::sourcemap::remap_message(&message, map);
            if let Some(h) = hint {
                message = match message.find(": ") {
                    Some(i) if message.starts_with("Line ") => format!("{}: {}", &message[..i], h),
                    _ => format!("{message} ({h})"),
                };
            }
            VmError::ParseError {
                message,
                location,
                suggestion,
            }
        }
        VmError::Rich {
            inner,
            source_context,
            stack_frames,
        } => VmError::Rich {
            inner: Box::new(remap_error(*inner, map)),
            source_context,
            stack_frames,
        },
        other => other,
    }
}

/// Compile the normalized lines (`(line number in the rewritten text, statement)`).
fn compile_normalized(lines: &[(usize, String)], map: &crate::sourcemap::SourceMap) -> Result<Program, VmError> {
    let global_vars = scan_globals(lines);
    let mut banned = std::collections::HashSet::new();
    let mut loop_slots = loop_slots_allowed(lines);
    // Top-level loop variables go to frame slots unless a function or method body reads the name by
    // name (it would read the global): such names are found after a compile and the program is
    // compiled again with them named (a few rounds at most; then no loop variable is slotted).
    let mut round = 0;
    let mut state = loop {
        let mut state = CompilerState {
            param_slots: param_slots_enabled(),
            global_vars: global_vars.clone(),
            loop_slots: loop_slots && round < 3,
            banned_loop_vars: banned.clone(),
            signatures: scan_signatures(lines),
            ..Default::default()
        };
        let mut cursor = 0usize;
        let mut context = CompileContext::default();
        compile_block(lines, &mut cursor, &mut state, &mut context, false, false)?;
        let read_by_functions: Vec<String> = state
            .loop_slotted
            .iter()
            .filter(|n| {
                state
                    .fn_ranges
                    .iter()
                    .any(|&(a, b)| mentions_name(&state.instructions[a.min(b)..b.min(state.instructions.len())], n))
            })
            .cloned()
            .chain(
                state
                    .comp_slotted
                    .iter()
                    .filter(|n| mentions_name(&state.instructions, n))
                    .cloned(),
            )
            .collect();
        if read_by_functions.is_empty() || !state.loop_slots {
            break state;
        }
        banned.extend(read_by_functions);
        loop_slots = state.loop_slots;
        round += 1;
    };

    // Auto-invoke `main()` if it was defined and nothing in the top-level code
    // already called it explicitly.  This matches the common pattern of Killer
    // programs that define kfn main() without an explicit call at the bottom.
    if let Some(meta) = state.functions.get("main").cloned() {
        // Function bodies are laid out behind a `Jump` that skips them; calls to `main` from
        // inside its own body (recursion) do not count as an explicit top-level call.
        let main_end = match meta.start.checked_sub(1).and_then(|i| state.instructions.get(i)) {
            Some(Instruction::Jump(end)) => *end,
            _ => usize::MAX,
        };
        let outside_main = |i: usize| !(i >= meta.start && i < main_end);
        let called_explicitly = state
            .pending_calls
            .iter()
            .any(|p| p.function_name == "main" && outside_main(p.instruction_index))
            || state.instructions.iter().enumerate().any(|(i, ins)| {
                matches!(ins, Instruction::Call { target, .. } if *target == meta.start) && outside_main(i)
            });
        if meta.arity == 0 && !called_explicitly {
            state.instructions.push(Instruction::Call {
                target: meta.start,
                arg_count: 0,
            });
        }
    }

    patch_pending_calls(&mut state)?;
    state.instructions.push(Instruction::Halt);

    // OPTIMIZATION: Apply bytecode optimization pass.
    // Get the old→new index map so we can remap function_arities keys and
    // Call targets (the optimizer patches Jump/JumpIfFalse/Call automatically,
    // but function_arities is a separate HashMap keyed by old fn-start indices).
    let param_slots = state.param_slots;
    let (optimized, old_to_new) = crate::optimizer::optimize_bytecode_with_map(&state.instructions);
    let n_old = state.instructions.len();

    // Remap function_arities: keys are old fn-start IPs, must become new IPs.
    let function_arities = state
        .function_arities
        .into_iter()
        .map(|(old_ip, arity)| (old_to_new[old_ip.min(n_old)], arity))
        .collect();

    // Named functions, so the VM can expose them as first-class values.
    let function_names: HashMap<usize, String> = state
        .functions
        .iter()
        // nested functions are keyed `outer/inner`; the VM exposes the plain name. The plain and the
        // scoped entry share one start, so without stripping the scope the map kept whichever won the
        // hash-iteration race and a function value could vanish (`Undefined variable __lambda_1`).
        .map(|(name, meta)| {
            (
                old_to_new[meta.start.min(n_old)],
                name.rsplit('/').next().unwrap_or(name).to_string(),
            )
        })
        .collect();

    // Remap method_bytecode indices through the optimization map too
    let method_bytecode = state
        .method_bytecode
        .into_iter()
        .map(|(key, old_ip)| (key, old_to_new[old_ip.min(n_old)]))
        .collect();

    // Convert class_defs to Program.classes format:
    // class_name → (parent, Vec<(method_name, params, body_stmts)>)
    // We use empty body_stmts since methods are compiled to bytecode already.
    let classes: HashMap<String, (Option<String>, Vec<(String, Vec<String>, Vec<crate::ast::Stmt>)>)> = state
        .class_defs
        .into_iter()
        .map(|(name, (parent, methods))| {
            let method_list = methods
                .into_iter()
                .map(|(mname, params)| {
                    (mname, params, Vec::new()) // empty AST body — bytecode is in method_bytecode
                })
                .collect();
            (name, (parent, method_list))
        })
        .collect();

    let this_slots = state
        .this_slots
        .iter()
        .map(|&old_ip| old_to_new[old_ip.min(n_old)])
        .collect();
    // instruction -> original file/line, for runtime error messages (consulted only on errors)
    let slot_names: Vec<(usize, usize, Vec<String>)> = state
        .slot_names
        .iter()
        .map(|(start, end, names)| {
            (
                old_to_new[(*start).min(n_old)],
                old_to_new[(*end).min(n_old)],
                names.clone(),
            )
        })
        .collect();
    let mut line_table = crate::bytecode::LineTable::default();
    for (idx, line_no) in &state.line_marks {
        if let Some(l) = map.loc(*line_no) {
            let file = map.file_name(l.file);
            line_table.push(old_to_new[(*idx).min(n_old)], file, l.line);
        }
    }

    let scopeless = scopeless_bodies(&optimized, &slot_names, &function_arities);
    let memo_marks = state
        .memo_marks
        .iter()
        .map(|(old_ip, a)| (old_to_new[(*old_ip).min(n_old)], *a))
        .collect();
    static NEXT_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut program = Program {
        instructions: optimized,
        function_arities,
        function_names,
        method_bytecode,
        classes,
        live_vars: state.live_vars,
        line_table,
        scopeless,
        param_slots,
        slot_names,
        this_slots,
        memo: Default::default(),
        memo_marks,
        memo_uid: NEXT_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    };
    // speed plan B1: cache the results of pure tree-recursive / `@memo` functions
    crate::purity::assign_memo(&mut program);
    Ok(program)
}

/// Compile AST statements to bytecode
pub fn compile_statements(statements: &[crate::ast::Stmt]) -> Result<Program, VmError> {
    let mut state = CompilerState::default();
    let mut context = CompileContext::default();
    let mut classes = std::collections::HashMap::new();

    // First pass: collect all function definitions and class definitions
    for stmt in statements {
        if let crate::ast::Stmt::Function {
            name,
            params,
            body: _,
            ai_annotations: _,
        } = stmt
        {
            let func_arity = params.len();
            // Just record function exists - don't compile yet
            state.functions.insert(
                name.clone(),
                FunctionMeta {
                    start: 0, // Will be patched in second pass
                    arity: func_arity,
                },
            );
        } else if let crate::ast::Stmt::Class { name, extends, methods } = stmt {
            // Collect class definition
            classes.insert(name.clone(), (extends.clone(), methods.clone()));
        }
    }

    // Second pass: compile main code, skipping function definitions
    for stmt in statements {
        match stmt {
            crate::ast::Stmt::Function { .. } => {
                // Skip function definitions in main code
                // They'll be compiled in third pass
            }
            _ => {
                compile_stmt(stmt, &mut state, &mut context)?;
            }
        }
    }

    // Prevent execution from falling through into appended function/method bytecode.
    state.instructions.push(Instruction::Halt);

    // Third pass: compile function bodies at the end
    for stmt in statements {
        if let crate::ast::Stmt::Function {
            name,
            params,
            body,
            ai_annotations: _,
        } = stmt
        {
            let func_start = state.instructions.len();
            let func_arity = params.len();

            // Update function metadata with actual start position
            state.functions.insert(
                name.clone(),
                FunctionMeta {
                    start: func_start,
                    arity: func_arity,
                },
            );
            state.function_arities.insert(func_start, func_arity);

            context.current_function_name = Some(name.clone());

            // Create a new parameter context for this function
            let saved_params = context.params.clone();
            let saved_slot_map = context.slot_map.clone();
            let saved_next_slot = context.next_slot;
            context.params.clear();
            context.slot_map.clear();
            context.next_slot = 0;

            // Register parameters with their index
            for (idx, param) in params.iter().enumerate() {
                context.params.insert(param.clone(), idx);
            }

            // Compile function body
            for (i, stmt_body) in body.iter().enumerate() {
                let is_last = i + 1 == body.len();
                if is_last {
                    compile_tail_stmt_as_return(stmt_body, &mut state, &mut context)?;
                    continue;
                }
                compile_stmt(stmt_body, &mut state, &mut context)?;
            }

            // Add implicit return if needed
            if !matches!(state.instructions.last(), Some(Instruction::Ret)) {
                state.instructions.push(Instruction::ConstNum(0.0));
                state.instructions.push(Instruction::Ret);
            }

            // Restore parameter context and slot map
            context.params = saved_params;
            context.slot_map = saved_slot_map;
            context.next_slot = saved_next_slot;
            context.current_function_name = None;
        }
    }

    // Patch all pending function calls with correct targets
    patch_pending_calls(&mut state)?;

    // Calculate where methods will start
    let _method_start_index = state.instructions.len();
    let mut method_bytecode_map: HashMap<(String, String), usize> = HashMap::new();

    // If there are methods, emit JUMP to skip over them
    let skip_methods_index = if !classes.iter().any(|(_, (_, methods))| !methods.is_empty()) {
        None
    } else {
        Some(state.instructions.len())
    };

    if skip_methods_index.is_some() {
        state.instructions.push(Instruction::Jump(0)); // Placeholder, will be patched
    }

    // Fourth pass: compile method bodies
    for (class_name, (_, methods)) in &classes {
        for (method_name, params, method_body) in methods {
            let method_start = state.instructions.len();
            method_bytecode_map.insert((class_name.clone(), method_name.clone()), method_start);

            // Create a new parameter context for this method
            let saved_params = context.params.clone();
            let saved_slot_map = context.slot_map.clone();
            let saved_next_slot = context.next_slot;
            context.params.clear();
            context.slot_map.clear();
            context.next_slot = 0;

            // Register parameters with their index
            for (idx, param) in params.iter().enumerate() {
                context.params.insert(param.clone(), idx);
            }

            // Compile method body
            for (i, stmt_method) in method_body.iter().enumerate() {
                let is_last = i + 1 == method_body.len();
                if is_last {
                    compile_tail_stmt_as_return(stmt_method, &mut state, &mut context)?;
                    continue;
                }
                compile_stmt(stmt_method, &mut state, &mut context)?;
            }

            // Add implicit return if needed
            if !matches!(state.instructions.last(), Some(Instruction::Ret)) {
                state.instructions.push(Instruction::ConstNum(0.0));
                state.instructions.push(Instruction::Ret);
            }

            // Restore parameter context and slot map
            context.params = saved_params;
            context.slot_map = saved_slot_map;
            context.next_slot = saved_next_slot;
        }
    }

    // Patch the JUMP to skip methods to point after all methods
    if let Some(idx) = skip_methods_index {
        let target_ip = state.instructions.len();
        if let Instruction::Jump(ref mut target) = &mut state.instructions[idx] {
            *target = target_ip;
        }
    }

    state.instructions.push(Instruction::Halt);

    let mut function_names = std::collections::HashMap::new();
    for (name, func_meta) in &state.functions {
        function_names.insert(func_meta.start, name.rsplit('/').next().unwrap_or(name).to_string());
    }

    Ok(Program {
        instructions: state.instructions,
        function_arities: state.function_arities,
        function_names,
        method_bytecode: method_bytecode_map,
        classes,
        live_vars: state.live_vars,
        line_table: Default::default(),
        param_slots: false,
        slot_names: Vec::new(),
        this_slots: Default::default(),
        scopeless: Default::default(),
        memo: Default::default(),
        memo_marks: Default::default(),
        memo_uid: 0,
    })
}

/// Default Killer pipeline: **line-oriented** compiler ([`compile_killer_subset`]).
/// Used by `run_killer_source`, package import, and MCP. Supports `kfn`, control flow, and many
/// expression forms; the returned [`Program::classes`] map is **always empty** on this path.
#[inline]
pub fn compile_killer_default(source: &str) -> Result<Program, VmError> {
    compile_killer_subset(source)
}

/// Debug-instrumented compile: identical to `compile_killer_default` but injects
/// `__dl(N)` checkpoints before every non-blank, non-comment top-level line.
/// At runtime the VM pauses at each `__dl(N)` call when a debug channel is active
/// (see `vm::set_vm_debug_channel`).  Uses this alongside `vm::set_vm_debug_channel`
/// to power the DAP step-debugger.
pub fn compile_killer_debug(source: &str) -> Result<Program, VmError> {
    // checkpoints go only before statements (see `dap::instrument`), so the program stays valid
    compile_killer_subset(&crate::dap::instrument(source))
}

/// **Full AST** pipeline: compile [`crate::ast::Stmt`] trees (built programmatically or from a
/// future token parser). Produces bytecode with **classes**, **methods**, and **function** layout
/// via [`compile_statements`].
pub fn compile_killer_ast(statements: &[crate::ast::Stmt]) -> Result<Program, VmError> {
    compile_statements(statements)
}

/// Indent + polyglot preprocessing (same order as [`compile_killer_subset`]). Exposed for
/// [`crate::stmt_parser::parse_killer_program`].
pub fn preprocess_killer_source(source: &str) -> Result<String, VmError> {
    let source = &crate::polyglot_front::extract(source).map_err(VmError::parse_error_simple)?;
    let sugared = crate::sugar::preprocess(source, &|l| parse_polyglot_header(l).is_some());
    let indented = preprocess_indentation(&sugared);
    let preprocessed = preprocess_polyglot(&indented);
    Ok(preprocess_ui_sugar(&preprocessed))
}

/// If `callee` is the function currently being compiled, emit [`Instruction::TailCall`] instead of `Call`+`Ret`.
fn try_compile_self_tail_call(
    callee: &str,
    args: &[crate::ast::Expr],
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<bool, VmError> {
    // a generator's frame is kept alive between resumes, so it can never be recycled by a tail call
    if context.current_function_name.as_deref() != Some(callee)
        || context.in_generator
        || !context.closure.boxed.is_empty()
    {
        return Ok(false);
    }
    let target_ip = {
        let Some(meta) = state.functions.get(callee) else {
            return Ok(false);
        };
        meta.start
    };
    for arg in args {
        compile_expr(arg, state, context)?;
    }
    state.instructions.push(Instruction::TailCall {
        target: target_ip,
        arg_count: args.len(),
    });
    Ok(true)
}

fn compile_tail_stmt_as_return(
    stmt: &crate::ast::Stmt,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    use crate::ast::Stmt;

    match stmt {
        Stmt::Return(None) => {
            state.instructions.push(Instruction::ConstNum(0.0));
            state.instructions.push(Instruction::Ret);
        }
        Stmt::Return(Some(expr)) => {
            if let crate::ast::Expr::Call { callee, args } = expr.as_ref() {
                if try_compile_self_tail_call(callee, args, state, context)? {
                    return Ok(());
                }
            }
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Ret);
        }
        Stmt::Expr(expr) => {
            if let crate::ast::Expr::Call { callee, args } = expr {
                if try_compile_self_tail_call(callee, args, state, context)? {
                    return Ok(());
                }
            }
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Ret);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
        } => {
            compile_expr(condition, state, context)?;
            let jump_false_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

            compile_branch_tail_as_return(then_branch, state, context)?;

            let jump_end_idx = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX));
            let else_target = state.instructions.len();
            state.instructions[jump_false_idx] = Instruction::JumpIfFalse(else_target);

            if else_branch.is_empty() {
                state.instructions.push(Instruction::ConstNum(0.0));
                state.instructions.push(Instruction::Ret);
            } else {
                compile_branch_tail_as_return(else_branch, state, context)?;
            }

            let end_target = state.instructions.len();
            state.instructions[jump_end_idx] = Instruction::Jump(end_target);
        }
        _ => {
            compile_stmt(stmt, state, context)?;
            if !matches!(state.instructions.last(), Some(Instruction::Ret)) {
                state.instructions.push(Instruction::ConstNum(0.0));
                state.instructions.push(Instruction::Ret);
            }
        }
    }

    Ok(())
}

fn compile_branch_tail_as_return(
    branch: &[crate::ast::Stmt],
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    if branch.is_empty() {
        state.instructions.push(Instruction::ConstNum(0.0));
        state.instructions.push(Instruction::Ret);
        return Ok(());
    }

    for (i, stmt) in branch.iter().enumerate() {
        let is_last = i + 1 == branch.len();
        if is_last {
            compile_tail_stmt_as_return(stmt, state, context)?;
        } else {
            compile_stmt(stmt, state, context)?;
        }
    }

    Ok(())
}

// Compile pattern-based assignment/destructuring
fn compile_pattern_assignment(
    pattern: &crate::ast::Pattern,
    state: &mut CompilerState,
    context: &mut CompileContext,
    temp_var: Option<&str>, // Temporary variable holding the value to destructure
) -> Result<(), VmError> {
    use crate::ast::Pattern;

    match pattern {
        Pattern::Identifier(name) => {
            // Simple assignment: value is already on stack
            if let Some(&idx) = context.params.get(name) {
                state.instructions.push(param_st(state.param_slots, idx));
            } else if name.starts_with("__") || context.closure.boxed.contains_key(name) {
                // Internal temp variable (or a variable shared with closures) — keep as named store
                state.instructions.push(Instruction::Store(name.clone()));
            } else {
                // Assign slot on first encounter, reuse on subsequent
                let slot = if let Some(&s) = context.slot_map.get(name) {
                    s
                } else {
                    let s = context.next_slot;
                    context.slot_map.insert(name.clone(), s);
                    context.next_slot = s.saturating_add(1);
                    s
                };
                state.instructions.push(Instruction::StoreSlot(slot));
            }
        }
        Pattern::Array(patterns) => {
            // Destructuring: [a, b, c] = value
            // If temp_var is None, store value in a temp first
            let temp = if let Some(t) = temp_var {
                t.to_string()
            } else {
                let t = format!("__destruct_temp_{}", state.instructions.len());
                state.instructions.push(Instruction::Store(t.clone()));
                t
            };

            for (i, elem_pattern) in patterns.iter().enumerate() {
                // Load the array from temp
                state.instructions.push(Instruction::Load(temp.clone()));
                // Push the index
                state.instructions.push(Instruction::ConstNum(i as f64));
                // Get element via IndexRead
                state.instructions.push(Instruction::IndexRead);
                // Recursively assign to the element pattern
                compile_pattern_assignment(elem_pattern, state, context, None)?;
            }
        }
        Pattern::Object(pairs) => {
            // Destructuring: {x, y, z} = value
            // If temp_var is None, store value in a temp first
            let temp = if let Some(t) = temp_var {
                t.to_string()
            } else {
                let t = format!("__destruct_temp_{}", state.instructions.len());
                state.instructions.push(Instruction::Store(t.clone()));
                t
            };

            for (key, elem_pattern) in pairs {
                // Load the object from temp
                state.instructions.push(Instruction::Load(temp.clone()));
                // Push the key
                state.instructions.push(Instruction::ConstStr(key.clone().into()));
                // Get field via IndexRead
                state.instructions.push(Instruction::IndexRead);
                // Recursively assign to the element pattern
                compile_pattern_assignment(elem_pattern, state, context, None)?;
            }
        }
    }

    Ok(())
}

fn compile_stmt(
    stmt: &crate::ast::Stmt,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    use crate::ast::Stmt;

    match stmt {
        Stmt::Let { pattern, value } => {
            compile_expr(value, state, context)?;
            compile_pattern_assignment(pattern, state, context, None)?;
        }
        Stmt::Quality { pattern, value } => {
            compile_expr(value, state, context)?;
            // Emit NewQuality instruction to wrap value in DataQuality
            state.instructions.push(Instruction::NewQuality);
            compile_pattern_assignment(pattern, state, context, None)?;
        }
        Stmt::Assign { pattern, value } => {
            compile_expr(value, state, context)?;
            compile_pattern_assignment(pattern, state, context, None)?;
        }
        Stmt::IndexAssign { object, index, value } => {
            compile_expr(index, state, context)?;
            compile_expr(value, state, context)?;
            state.instructions.push(Instruction::IndexWrite(object.clone()));
        }
        Stmt::Print(args) => {
            // Compile all arguments first
            for arg in args {
                compile_expr(arg, state, context)?;
            }
            // Then emit print with argument count
            state.instructions.push(Instruction::PrintMultiple(args.len()));
        }
        Stmt::Expr(expr) => {
            // Special handling for mutating array methods on identifiers
            // e.g., arr.push(x) should update arr, not just return a value
            if let crate::ast::Expr::MethodCall { object, method, args } = expr {
                if let crate::ast::Expr::Identifier(obj_name) = &**object {
                    // Check if this is a mutating array method
                    if MUTATING_ARRAY_METHODS.contains(&method.as_str()) {
                        // Compile as assignment: obj = obj.method(args)
                        // Load object
                        compile_expr(object, state, context)?;
                        // Load arguments
                        for arg in args {
                            compile_expr(arg, state, context)?;
                        }
                        // Call method
                        state.instructions.push(Instruction::CallMethodDynamic {
                            method_name: method.clone(),
                            arg_count: args.len(),
                        });
                        // Store result back to the object variable
                        state.instructions.push(Instruction::Store(obj_name.clone()));
                        return Ok(());
                    }
                }
            }
            // Default behavior for non-mutating expressions
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Pop);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
        } => {
            compile_expr(condition, state, context)?;
            let jump_false_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

            for stmt in then_branch {
                compile_stmt(stmt, state, context)?;
            }

            if !else_branch.is_empty() {
                let jump_end_idx = state.instructions.len();
                state.instructions.push(Instruction::Jump(usize::MAX));
                let else_target = state.instructions.len();
                state.instructions[jump_false_idx] = Instruction::JumpIfFalse(else_target);

                for stmt in else_branch {
                    compile_stmt(stmt, state, context)?;
                }
                let end_target = state.instructions.len();
                state.instructions[jump_end_idx] = Instruction::Jump(end_target);
            } else {
                let end_target = state.instructions.len();
                state.instructions[jump_false_idx] = Instruction::JumpIfFalse(end_target);
            }
        }
        Stmt::While { condition, body } => {
            let loop_start = state.instructions.len();

            compile_expr(condition, state, context)?;
            let jump_false_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

            context.loop_stack.push(LoopContext {
                loop_start,
                break_jumps: Vec::new(),
                scope_depth_at_start: context.runtime_scope_depth,
            });

            for stmt in body {
                compile_stmt(stmt, state, context)?;
            }

            state.instructions.push(Instruction::Jump(loop_start));
            let loop_end = state.instructions.len();
            state.instructions[jump_false_idx] = Instruction::JumpIfFalse(loop_end);

            if let Some(loop_ctx) = context.loop_stack.pop() {
                for break_idx in loop_ctx.break_jumps {
                    state.instructions[break_idx] = Instruction::Jump(loop_end);
                }
            }
        }
        Stmt::DoWhile { body, condition } => {
            let loop_start = state.instructions.len();

            context.loop_stack.push(LoopContext {
                loop_start,
                break_jumps: Vec::new(),
                scope_depth_at_start: context.runtime_scope_depth,
            });

            for stmt in body {
                compile_stmt(stmt, state, context)?;
            }

            compile_expr(condition, state, context)?;
            let jump_end_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
            state.instructions.push(Instruction::Jump(loop_start));

            let loop_end = state.instructions.len();
            state.instructions[jump_end_idx] = Instruction::JumpIfFalse(loop_end);

            if let Some(loop_ctx) = context.loop_stack.pop() {
                for break_idx in loop_ctx.break_jumps {
                    state.instructions[break_idx] = Instruction::Jump(loop_end);
                }
            }
        }
        Stmt::For {
            variable,
            iterable,
            is_for_of,
            body,
        } => {
            // For now, compile for-in to a while loop over array indices
            // for (x in arr) { ... } becomes:
            //   __arr = iterable
            //   __idx = 0
            //   while (__idx < len(__arr)) { x = __arr[__idx]; ... ; __idx = __idx + 1 }
            let iter_var = format!("__iter_{}", state.instructions.len());
            let idx_var = format!("__idx_{}", state.instructions.len());
            let saved_params = context.params.clone();

            // Compile iterable expression (should push array/range onto stack)
            compile_expr(iterable, state, context)?;

            // for...in iterates keys/indexes, for...of iterates values.
            if !*is_for_of {
                state
                    .instructions
                    .push(Instruction::CallBuiltin("iterKeys".to_string(), 1));
            }

            // Store the array in a variable
            state.instructions.push(Instruction::Store(iter_var.clone()));

            // Initialize loop index to 0
            state.instructions.push(Instruction::ConstNum(0.0));
            state.instructions.push(Instruction::Store(idx_var.clone()));

            let loop_start = state.instructions.len();

            // Load current index
            state.instructions.push(Instruction::Load(idx_var.clone()));
            // Load the array to compare against
            state.instructions.push(Instruction::Load(iter_var.clone()));
            // Get length of array
            state.instructions.push(Instruction::CallBuiltin("len".to_string(), 1));
            // Compare: __idx < len(__iter)
            state.instructions.push(Instruction::Lt);

            let jump_false_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

            context.loop_stack.push(LoopContext {
                loop_start,
                break_jumps: Vec::new(),
                scope_depth_at_start: context.runtime_scope_depth,
            });

            // Get current element: x = __iter[__idx]
            state.instructions.push(Instruction::Load(iter_var.clone()));
            state.instructions.push(Instruction::Load(idx_var.clone()));
            state.instructions.push(Instruction::IndexRead);
            state.instructions.push(Instruction::Store(variable.clone()));

            // Execute body
            for stmt in body {
                compile_stmt(stmt, state, context)?;
            }

            // Increment index: __idx = __idx + 1
            state.instructions.push(Instruction::Load(idx_var.clone()));
            state.instructions.push(Instruction::ConstNum(1.0));
            state.instructions.push(Instruction::Add);
            state.instructions.push(Instruction::Store(idx_var.clone()));

            // Jump back to loop start
            state.instructions.push(Instruction::Jump(loop_start));
            let loop_end = state.instructions.len();
            state.instructions[jump_false_idx] = Instruction::JumpIfFalse(loop_end);

            // Patch break jumps
            if let Some(loop_ctx) = context.loop_stack.pop() {
                for break_idx in loop_ctx.break_jumps {
                    state.instructions[break_idx] = Instruction::Jump(loop_end);
                }
            }

            context.params = saved_params;
        }
        Stmt::ForC {
            init,
            condition,
            update,
            body,
        } => {
            // C-style for (init; condition; update) { body }
            // Compiles to:
            //   init
            //   loop_start: if (!condition) goto loop_end
            //   body
            //   update
            //   goto loop_start
            //   loop_end:

            let saved_params = context.params.clone();

            // Compile init if present
            if let Some(init_stmt) = init {
                compile_stmt(init_stmt, state, context)?;
            }

            let loop_start = state.instructions.len();

            // Compile condition check and jump if false
            let jump_false_idx = if let Some(cond_expr) = condition {
                compile_expr(cond_expr, state, context)?;
                let idx = state.instructions.len();
                state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
                idx
            } else {
                usize::MAX // No condition, always execute (infinite loop unless break)
            };

            context.loop_stack.push(LoopContext {
                loop_start,
                break_jumps: Vec::new(),
                scope_depth_at_start: context.runtime_scope_depth,
            });

            // Compile body
            for stmt in body {
                compile_stmt(stmt, state, context)?;
            }

            // Compile update expression if present
            if let Some(upd_expr) = update {
                compile_expr(upd_expr, state, context)?;
                // Pop the result off stack since it's just for side effects
                state.instructions.push(Instruction::Pop);
            }

            // Jump back to condition check
            state.instructions.push(Instruction::Jump(loop_start));
            let loop_end = state.instructions.len();

            // Patch the condition jump and break jumps
            if jump_false_idx != usize::MAX {
                state.instructions[jump_false_idx] = Instruction::JumpIfFalse(loop_end);
            }

            if let Some(loop_ctx) = context.loop_stack.pop() {
                for break_idx in loop_ctx.break_jumps {
                    state.instructions[break_idx] = Instruction::Jump(loop_end);
                }
            }

            context.params = saved_params;
        }
        Stmt::Function {
            name: _,
            params,
            body: _,
            ai_annotations: _,
        } => {
            // Don't compile function body inline - just store metadata
            // Functions will be compiled in the second pass
            let _func_arity = params.len();

            // Just record that we've seen a function definition
            // The actual compilation happens later via a two-pass system
            // For now, we'll defer and handle in patch phase
        }
        Stmt::Return(expr_opt) => {
            if let Some(expr) = expr_opt {
                compile_expr(expr, state, context)?;
            } else {
                state.instructions.push(Instruction::ConstNull);
            }
            state.instructions.push(Instruction::Ret);
        }
        Stmt::Break => {
            if let Some(loop_ctx) = context.loop_stack.last_mut() {
                let break_idx = state.instructions.len();
                loop_ctx.break_jumps.push(break_idx);
                state.instructions.push(Instruction::Jump(usize::MAX));
            } else {
                return Err(VmError::parse_error_simple(
                    "break statement outside of loop".to_string(),
                ));
            }
        }
        Stmt::Continue => {
            if let Some(loop_ctx) = context.loop_stack.last() {
                state.instructions.push(Instruction::Jump(loop_ctx.loop_start));
            } else {
                return Err(VmError::parse_error_simple(
                    "continue statement outside of loop".to_string(),
                ));
            }
        }
        Stmt::Try {
            try_body,
            catch_var,
            catch_body,
            finally_body,
        } => {
            // Placeholder indices for jumps
            let try_enter_idx = state.instructions.len();
            state.instructions.push(Instruction::TryEnter {
                catch_target: usize::MAX,
                finally_target: usize::MAX,
            });

            // Compile try body
            for stmt in try_body {
                compile_stmt(stmt, state, context)?;
            }

            // Push exit instruction
            state.instructions.push(Instruction::TryExit);

            // Jump to skip catch and go to finally/end (if no exception)
            let skip_catch_idx = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX));

            // Store the target addresses for catch and finally
            let catch_target = state.instructions.len();
            let finally_target = if finally_body.is_empty() {
                usize::MAX
            } else {
                0 // Will be set after catch
            };

            // Fix try_enter instruction
            if let Instruction::TryEnter {
                catch_target: ref mut ct,
                finally_target: ref mut ft,
            } = &mut state.instructions[try_enter_idx]
            {
                *ct = catch_target;
                *ft = finally_target;
            }

            // Compile catch body if present
            if !catch_body.is_empty() {
                state.instructions.push(Instruction::CatchEnter {
                    var_name: Some(catch_var.clone()),
                });
                for stmt in catch_body {
                    compile_stmt(stmt, state, context)?;
                }
                state.instructions.push(Instruction::TryExit);
            }

            // Now set the jump target to after catch block
            let jump_target = state.instructions.len();
            if let Instruction::Jump(ref mut target) = &mut state.instructions[skip_catch_idx] {
                *target = jump_target;
            }

            // Compile finally body if present
            if !finally_body.is_empty() {
                let finally_idx = state.instructions.len();
                state.instructions.push(Instruction::FinallyEnter);
                for stmt in finally_body {
                    compile_stmt(stmt, state, context)?;
                }
                state.instructions.push(Instruction::TryExit);

                // Fix finally target in try_enter
                if let Instruction::TryEnter {
                    catch_target: _,
                    finally_target: ref mut ft,
                } = &mut state.instructions[try_enter_idx]
                {
                    *ft = finally_idx;
                }
            }
        }
        Stmt::Throw(expr) => {
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Throw);
        }
        Stmt::Yield(expr) => {
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Yield);
        }
        Stmt::Switch {
            expression,
            cases,
            default,
        } => {
            let mut jump_end_indices = Vec::new();
            let mut next_case_jumps = Vec::new();

            for (case_expr, case_body) in cases {
                compile_expr(expression, state, context)?;
                compile_expr(case_expr, state, context)?;
                state.instructions.push(Instruction::Eq);

                let jump_false_idx = state.instructions.len();
                state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
                next_case_jumps.push(jump_false_idx);

                for stmt in case_body {
                    compile_stmt(stmt, state, context)?;
                }
                let jump_end_idx = state.instructions.len();
                state.instructions.push(Instruction::Jump(usize::MAX));
                jump_end_indices.push(jump_end_idx);

                let next_case_target = state.instructions.len();
                if let Instruction::JumpIfFalse(ref mut t) = state.instructions[jump_false_idx] {
                    *t = next_case_target;
                }
            }

            for stmt in default {
                compile_stmt(stmt, state, context)?;
            }

            let end_target = state.instructions.len();
            for idx in jump_end_indices {
                if let Instruction::Jump(ref mut t) = state.instructions[idx] {
                    *t = end_target;
                }
            }
            let _ = next_case_jumps;
        }
        // ── match expression (pattern-matching) ────────────────────────────
        Stmt::Match { expression, arms } => {
            // Store the scrutinee in a temp variable (slot)
            compile_expr(expression, state, context)?;
            let scrutinee_var = format!("__match_scrutinee_{}", state.instructions.len());
            state.instructions.push(Instruction::Store(scrutinee_var.clone()));

            let mut jump_end_indices = Vec::new();

            for arm in arms {
                // Emit pattern test: push bool onto stack
                compile_match_pattern_test(&arm.pattern, &scrutinee_var, state, context)?;

                // If there's a guard, AND it with the pattern test result
                if let Some(guard) = &arm.guard {
                    let skip_guard = state.instructions.len();
                    state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

                    compile_expr(guard, state, context)?;

                    let past_guard = state.instructions.len();
                    state.instructions.push(Instruction::Jump(usize::MAX)); // jump to bind

                    // If pattern failed, push false and skip guard
                    let fail_target = state.instructions.len();
                    if let Instruction::JumpIfFalse(ref mut t) = state.instructions[skip_guard] {
                        *t = fail_target;
                    }
                    state.instructions.push(Instruction::ConstBool(false));

                    let bind_target = state.instructions.len();
                    if let Instruction::Jump(ref mut t) = state.instructions[past_guard] {
                        *t = bind_target;
                    }
                }

                let jump_false_idx = state.instructions.len();
                state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

                // Pattern matched — bind variables from the pattern
                compile_match_pattern_bind(&arm.pattern, &scrutinee_var, state, context)?;

                // Compile arm body
                for stmt in &arm.body {
                    compile_stmt(stmt, state, context)?;
                }

                let jump_end_idx = state.instructions.len();
                state.instructions.push(Instruction::Jump(usize::MAX));
                jump_end_indices.push(jump_end_idx);

                let next_arm = state.instructions.len();
                if let Instruction::JumpIfFalse(ref mut t) = state.instructions[jump_false_idx] {
                    *t = next_arm;
                }
            }

            let end_target = state.instructions.len();
            for idx in jump_end_indices {
                if let Instruction::Jump(ref mut t) = state.instructions[idx] {
                    *t = end_target;
                }
            }
        }
        Stmt::Class {
            name,
            extends,
            methods: _,
        } => {
            // Emit DefineClass instruction with parent info
            state.instructions.push(Instruction::DefineClass {
                name: name.clone(),
                parent: extends.clone(),
            });

            // TODO: Store method definitions - will be compiled separately
            // For now, just mark the class as defined
        }
        // v2.2: async/await/spawn/import -----------------------------------------
        Stmt::AsyncFunction { name, params, body } => {
            // Async function: compiled like a regular function.
            // The SpawnTask opcode wraps the call in an OS thread at call-site.
            compile_stmt(
                &crate::ast::Stmt::Function {
                    name: name.clone(),
                    params: params.clone(),
                    body: body.clone(),
                    ai_annotations: vec![],
                },
                state,
                context,
            )?;
        }
        Stmt::Spawn(expr) => {
            // Compile the inner expression (function ref or call).
            // For AST-level Spawn we still use SpawnTask (expression already evaluated).
            // True parallel SpawnCall is emitted by the text compiler's emit_spawn_call().
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::SpawnTask);
            // pop the future — fire-and-forget spawn statements discard the handle
            state.instructions.push(Instruction::Pop);
        }
        Stmt::Import { path, .. } => {
            state.instructions.push(Instruction::ImportPkg(path.clone()));
        }
        Stmt::Export(_names) => {
            // Export declarations are handled at module boundary; no bytecode emitted.
        }
        Stmt::LiveDecl { name, expr } => {
            let deps = collect_expr_identifiers(expr);
            let instr_start = state.instructions.len();
            compile_expr(expr, state, context)?;
            let instr_count = state.instructions.len() - instr_start;
            state
                .live_vars
                .insert(name.clone(), (deps.clone(), instr_start, instr_count));
            state.instructions.push(Instruction::RegisterLive {
                name: name.clone(),
                deps,
                instr_start,
                instr_count,
            });
            state.instructions.push(Instruction::Store(name.clone()));
        }
        Stmt::BelieveDecl { name, value, margin } => {
            compile_expr(value, state, context)?;
            compile_expr(margin, state, context)?;
            state.instructions.push(Instruction::BuildUncertain);
            state.instructions.push(Instruction::Store(name.clone()));
        }
        Stmt::KalaCall { prompt, with_vars } => {
            for var in with_vars {
                state.instructions.push(Instruction::Load(var.clone()));
            }
            compile_expr(prompt, state, context)?;
            state.instructions.push(Instruction::KalaEval {
                with_count: with_vars.len(),
            });
            state.instructions.push(Instruction::Print);
        }
    }

    Ok(())
}

// ── Match-pattern helpers ──────────────────────────────────────────────────

/// Emit instructions that push `true`/`false` depending on whether `scrutinee`
/// matches `pattern`.  Does NOT bind variables.
fn compile_match_pattern_test(
    pattern: &crate::ast::MatchPattern,
    scrutinee: &str,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    use crate::ast::MatchPattern;
    match pattern {
        MatchPattern::Wildcard | MatchPattern::Identifier(_) => {
            // Always matches
            state.instructions.push(Instruction::ConstBool(true));
        }
        MatchPattern::Literal(expr) => {
            state.instructions.push(Instruction::Load(scrutinee.to_string()));
            compile_expr(expr, state, context)?;
            state.instructions.push(Instruction::Eq);
        }
        MatchPattern::Array(pats) => {
            // Check: is array AND len == pats.len(), then check each element
            state.instructions.push(Instruction::Load(scrutinee.to_string()));
            state.instructions.push(Instruction::CallBuiltin("len".to_string(), 1));
            state.instructions.push(Instruction::ConstNum(pats.len() as f64));
            state.instructions.push(Instruction::Eq);

            for (i, sub_pat) in pats.iter().enumerate() {
                if matches!(sub_pat, MatchPattern::Wildcard | MatchPattern::Identifier(_)) {
                    continue; // These always match
                }
                // AND with element test
                let temp = format!("__match_elem_{}_{}", state.instructions.len(), i);
                state.instructions.push(Instruction::Load(scrutinee.to_string()));
                state.instructions.push(Instruction::ConstNum(i as f64));
                state.instructions.push(Instruction::IndexRead);
                state.instructions.push(Instruction::Store(temp.clone()));
                compile_match_pattern_test(sub_pat, &temp, state, context)?;
                state.instructions.push(Instruction::And);
            }
        }
        MatchPattern::Object(pairs) => {
            // For object patterns: just push true (structural matching)
            // Each field-level sub-pattern is tested recursively
            state.instructions.push(Instruction::ConstBool(true));
            for (key, sub_pat) in pairs {
                if matches!(sub_pat, MatchPattern::Wildcard | MatchPattern::Identifier(_)) {
                    continue;
                }
                let temp = format!("__match_field_{}_{}", state.instructions.len(), key);
                state.instructions.push(Instruction::Load(scrutinee.to_string()));
                state.instructions.push(Instruction::ConstStr(key.clone().into()));
                state.instructions.push(Instruction::IndexRead);
                state.instructions.push(Instruction::Store(temp.clone()));
                compile_match_pattern_test(sub_pat, &temp, state, context)?;
                state.instructions.push(Instruction::And);
            }
        }
    }
    Ok(())
}

/// Emit instructions that bind variables from a matched pattern, assuming the
/// pattern already tested true.
fn compile_match_pattern_bind(
    pattern: &crate::ast::MatchPattern,
    scrutinee: &str,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    use crate::ast::MatchPattern;
    match pattern {
        MatchPattern::Wildcard | MatchPattern::Literal(_) => { /* no bindings */ }
        MatchPattern::Identifier(name) => {
            if name != "_" {
                state.instructions.push(Instruction::Load(scrutinee.to_string()));
                let slot = if let Some(&s) = context.slot_map.get(name) {
                    s
                } else {
                    let s = context.next_slot;
                    context.slot_map.insert(name.clone(), s);
                    context.next_slot = s.saturating_add(1);
                    s
                };
                state.instructions.push(Instruction::StoreSlot(slot));
            }
        }
        MatchPattern::Array(pats) => {
            for (i, sub_pat) in pats.iter().enumerate() {
                let temp = format!("__match_bind_{}_{}", state.instructions.len(), i);
                state.instructions.push(Instruction::Load(scrutinee.to_string()));
                state.instructions.push(Instruction::ConstNum(i as f64));
                state.instructions.push(Instruction::IndexRead);
                state.instructions.push(Instruction::Store(temp.clone()));
                compile_match_pattern_bind(sub_pat, &temp, state, context)?;
            }
        }
        MatchPattern::Object(pairs) => {
            for (key, sub_pat) in pairs {
                let temp = format!("__match_bind_{}_{}", state.instructions.len(), key);
                state.instructions.push(Instruction::Load(scrutinee.to_string()));
                state.instructions.push(Instruction::ConstStr(key.clone().into()));
                state.instructions.push(Instruction::IndexRead);
                state.instructions.push(Instruction::Store(temp.clone()));
                compile_match_pattern_bind(sub_pat, &temp, state, context)?;
            }
        }
    }
    Ok(())
}

fn compile_expr(
    expr: &crate::ast::Expr,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    use crate::ast::{BinaryOp, Expr};

    match expr {
        Expr::Number(n) => {
            state.instructions.push(Instruction::ConstNum(*n));
        }
        Expr::String(s) => {
            state.instructions.push(Instruction::ConstStr(s.clone().into()));
        }
        Expr::KString(s) => {
            if s.contains('{') {
                compile_kstring(s, 0, state, context)?;
            } else {
                state.instructions.push(Instruction::ConstStr(s.clone().into()));
            }
        }
        Expr::Bool(b) => {
            state.instructions.push(Instruction::ConstBool(*b));
        }
        Expr::Null => {
            state.instructions.push(Instruction::ConstNull);
        }
        Expr::Identifier(name) => {
            // Check if this is a function parameter - if so, reference it as arg{index}
            if let Some(&idx) = context.params.get(name) {
                state.instructions.push(param_ld(state.param_slots, idx));
            } else if let Some(&slot) = context.slot_map.get(name) {
                // Fast path: known local variable → integer-indexed slot access
                state.instructions.push(Instruction::LoadSlot(slot));
            } else {
                // Load regular variable (global, builtin, etc.)
                state.instructions.push(Instruction::Load(name.clone()));
            }
        }
        Expr::Binary { left, op, right } => {
            // Constant folding: both operands are number literals → compute at compile time
            if let (Expr::Number(l), Expr::Number(r)) = (left.as_ref(), right.as_ref()) {
                let folded = match op {
                    BinaryOp::Add => Some(l + r),
                    BinaryOp::Sub => Some(l - r),
                    BinaryOp::Mul => Some(l * r),
                    BinaryOp::Div if *r != 0.0 => Some(l / r),
                    BinaryOp::Mod if *r != 0.0 => Some(crate::bigint_ops::floor_mod(*l, *r)),
                    BinaryOp::Pow => Some(l.powf(*r)),
                    BinaryOp::IntDiv if *r != 0.0 => Some((l / r).floor()),
                    _ => None,
                };
                // a whole-number result too big for an exact float is left to run time (exact big integer)
                let promotes = match op {
                    BinaryOp::Add => crate::bigint_ops::would_promote('+', *l, *r),
                    BinaryOp::Sub => crate::bigint_ops::would_promote('-', *l, *r),
                    BinaryOp::Mul => crate::bigint_ops::would_promote('*', *l, *r),
                    BinaryOp::Pow => matches!(crate::bigint_ops::pow(*l, *r), crate::value::Value::BigInt(_)),
                    _ => false,
                };
                if let (Some(result), false) = (folded, promotes) {
                    state.instructions.push(Instruction::ConstNum(result));
                    return Ok(());
                }
            }
            if matches!(op, BinaryOp::And | BinaryOp::Or) {
                let sym = if matches!(op, BinaryOp::And) { "&&" } else { "||" };
                compile_short_circuit(sym, state, |st, rhs| {
                    compile_expr(if rhs { right } else { left }, st, context)
                })?;
                return Ok(());
            }
            compile_expr(left, state, context)?;
            compile_expr(right, state, context)?;
            match op {
                BinaryOp::Add => state.instructions.push(Instruction::Add),
                BinaryOp::Sub => state.instructions.push(Instruction::Sub),
                BinaryOp::Mul => state.instructions.push(Instruction::Mul),
                BinaryOp::Div => state.instructions.push(Instruction::Div),
                BinaryOp::IntDiv => state.instructions.push(Instruction::IntDiv),
                BinaryOp::Mod => state.instructions.push(Instruction::Mod),
                BinaryOp::Pow => state.instructions.push(Instruction::CallBuiltin("pow".to_string(), 2)),
                BinaryOp::Eq => state.instructions.push(Instruction::Eq),
                BinaryOp::Ne => state.instructions.push(Instruction::Ne),
                BinaryOp::Gt => state.instructions.push(Instruction::Gt),
                BinaryOp::Ge => state.instructions.push(Instruction::Ge),
                BinaryOp::Lt => state.instructions.push(Instruction::Lt),
                BinaryOp::Le => state.instructions.push(Instruction::Le),
                BinaryOp::And => state.instructions.push(Instruction::And),
                BinaryOp::Or => state.instructions.push(Instruction::Or),
            }
        }
        Expr::Ternary {
            condition,
            then_expr,
            else_expr,
        } => {
            compile_expr(condition, state, context)?;
            let jump_false_idx = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

            compile_expr(then_expr, state, context)?;
            let jump_end_idx = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX));

            let else_target = state.instructions.len();
            state.instructions[jump_false_idx] = Instruction::JumpIfFalse(else_target);
            compile_expr(else_expr, state, context)?;

            let end_target = state.instructions.len();
            state.instructions[jump_end_idx] = Instruction::Jump(end_target);
        }
        Expr::PrefixInc(name) => {
            let (ld, st) = match context.params.get(name) {
                Some(&idx) => (param_ld(state.param_slots, idx), param_st(state.param_slots, idx)),
                None => (Instruction::Load(name.clone()), Instruction::Store(name.clone())),
            };
            state.instructions.push(ld.clone());
            state.instructions.push(Instruction::ConstNum(1.0));
            state.instructions.push(Instruction::Add);
            state.instructions.push(st);
            state.instructions.push(ld);
        }
        Expr::PrefixDec(name) => {
            let (ld, st) = match context.params.get(name) {
                Some(&idx) => (param_ld(state.param_slots, idx), param_st(state.param_slots, idx)),
                None => (Instruction::Load(name.clone()), Instruction::Store(name.clone())),
            };
            state.instructions.push(ld.clone());
            state.instructions.push(Instruction::ConstNum(1.0));
            state.instructions.push(Instruction::Sub);
            state.instructions.push(st);
            state.instructions.push(ld);
        }
        Expr::PostfixInc(name) => {
            let (ld, st) = match context.params.get(name) {
                Some(&idx) => (param_ld(state.param_slots, idx), param_st(state.param_slots, idx)),
                None => (Instruction::Load(name.clone()), Instruction::Store(name.clone())),
            };
            state.instructions.push(ld.clone());
            state.instructions.push(ld);
            state.instructions.push(Instruction::ConstNum(1.0));
            state.instructions.push(Instruction::Add);
            state.instructions.push(st);
        }
        Expr::PostfixDec(name) => {
            let (ld, st) = match context.params.get(name) {
                Some(&idx) => (param_ld(state.param_slots, idx), param_st(state.param_slots, idx)),
                None => (Instruction::Load(name.clone()), Instruction::Store(name.clone())),
            };
            state.instructions.push(ld.clone());
            state.instructions.push(ld);
            state.instructions.push(Instruction::ConstNum(1.0));
            state.instructions.push(Instruction::Sub);
            state.instructions.push(st);
        }
        Expr::Call { callee, args } => {
            // Check if this is a known named function
            if state.functions.contains_key(callee) {
                // Known named function - compile as before with pending call
                for arg in args {
                    compile_expr(arg, state, context)?;
                }
                let call_idx = state.instructions.len();
                state.pending_calls.push(PendingCall {
                    instruction_index: call_idx,
                    function_name: callee.clone(),
                    arg_count: args.len(),
                    line_no: 0,
                });
                state.instructions.push(Instruction::Call {
                    target: usize::MAX,
                    arg_count: args.len(),
                });
            } else {
                // Unknown function - could be a variable containing a function
                // Load the variable (should be a function value)
                state.instructions.push(Instruction::Load(callee.clone()));

                // Compile all arguments
                for arg in args {
                    compile_expr(arg, state, context)?;
                }

                // Emit dynamic call instruction
                state
                    .instructions
                    .push(Instruction::CallDynamic { arg_count: args.len() });
            }
        }
        Expr::BuiltinCall { name, args } => {
            for arg in args {
                compile_expr(arg, state, context)?;
            }
            state
                .instructions
                .push(Instruction::CallBuiltin(name.clone(), args.len()));
        }
        Expr::CallExpr { callee, args } => {
            // Compile the callee expression (should evaluate to a Value::Function)
            compile_expr(callee, state, context)?;

            // Compile all arguments
            for arg in args {
                compile_expr(arg, state, context)?;
            }

            // Emit dynamic call instruction - pops function from stack and calls it
            state
                .instructions
                .push(Instruction::CallDynamic { arg_count: args.len() });
        }
        Expr::MethodCall { object, method, args } => {
            // Compile object first
            compile_expr(object, state, context)?;
            // Then compile arguments
            for arg in args {
                compile_expr(arg, state, context)?;
            }
            // Emit dynamic method call instruction
            state.instructions.push(Instruction::CallMethodDynamic {
                method_name: method.clone(),
                arg_count: args.len(),
            });
        }
        Expr::Array(elements) => {
            // Check if any elements are spreads
            let has_spreads = elements.iter().any(|e| matches!(e, Expr::Spread(_)));

            if !has_spreads {
                // Simple case: no spreads, use regular BuildArray
                for elem in elements {
                    compile_expr(elem, state, context)?;
                }
                state.instructions.push(Instruction::BuildArray(elements.len()));
            } else {
                // Complex case: spreads present, need to accumulate and concatenate
                // Strategy: accumulate regular elements, concatenate when we hit spreads or end
                let mut accumulated = Vec::new();
                let mut is_first_value = true;

                for elem in elements {
                    match elem {
                        Expr::Spread(spread_expr) => {
                            // First, handle accumulated regular values if any
                            if !accumulated.is_empty() {
                                // Compile accumulated elements into an array
                                for e in &accumulated {
                                    compile_expr(e, state, context)?;
                                }
                                state.instructions.push(Instruction::BuildArray(accumulated.len()));
                                accumulated.clear();

                                // Compile the spread expression
                                compile_expr(spread_expr, state, context)?;

                                // Concat the accumulated array with the spread
                                state
                                    .instructions
                                    .push(Instruction::CallBuiltin("concat".to_string(), 2));

                                // If we already had a prior result, concat again to merge them
                                if !is_first_value {
                                    state
                                        .instructions
                                        .push(Instruction::CallBuiltin("concat".to_string(), 2));
                                }
                                is_first_value = false;
                            } else if is_first_value {
                                // First element is a spread with no accumulated values
                                compile_expr(spread_expr, state, context)?;
                                is_first_value = false;
                            } else {
                                // We have a prior result on stack, just concat this spread
                                compile_expr(spread_expr, state, context)?;
                                state
                                    .instructions
                                    .push(Instruction::CallBuiltin("concat".to_string(), 2));
                            }
                        }
                        _ => {
                            // Regular element, accumulate it
                            accumulated.push(elem.clone());
                        }
                    }
                }

                // Handle final accumulated values
                if !accumulated.is_empty() {
                    for e in &accumulated {
                        compile_expr(e, state, context)?;
                    }
                    state.instructions.push(Instruction::BuildArray(accumulated.len()));

                    if !is_first_value {
                        // We have a prior result on stack, concat with it
                        state
                            .instructions
                            .push(Instruction::CallBuiltin("concat".to_string(), 2));
                    }
                }
            }
        }
        Expr::Index { object, index } => {
            compile_expr(object, state, context)?;
            compile_expr(index, state, context)?;
            state.instructions.push(Instruction::IndexRead);
        }
        Expr::Dict(pairs) => {
            for (key, value) in pairs {
                compile_expr(key, state, context)?;
                compile_expr(value, state, context)?;
            }
            state.instructions.push(Instruction::BuildDict(pairs.len()));
        }
        Expr::Range { start, end, step } => {
            // Compile range as a call to range() built-in
            compile_expr(start, state, context)?;
            compile_expr(end, state, context)?;

            let arg_count = if let Some(step_expr) = step {
                compile_expr(step_expr, state, context)?;
                3
            } else {
                2
            };

            state
                .instructions
                .push(Instruction::CallBuiltin("range".to_string(), arg_count));
        }
        Expr::New { class_name, args } => {
            // Compile arguments first (for constructor)
            for arg in args {
                compile_expr(arg, state, context)?;
            }
            // Emit NewObject instruction
            state.instructions.push(Instruction::NewObject(class_name.clone()));
        }
        Expr::This => {
            // Load the special "this" variable
            state.instructions.push(Instruction::Load("this".to_string()));
        }
        Expr::FunctionExpr { params, body } => {
            // Compile anonymous function: fn(params) { body }
            // Store it as a function value with a unique ID
            let _fn_id = state.function_counter;
            state.function_counter += 1;

            // Find variables referenced in the function body that are NOT parameters
            let referenced_vars = collect_var_references(body);
            let captured_names: Vec<String> = referenced_vars
                .into_iter()
                .filter(|var| !params.contains(var))
                .collect();

            // Emit a Jump instruction to skip over the function body
            let skip_jump_idx = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX)); // Will be patched

            // Record where function bytecode starts
            let fn_start_idx = state.instructions.len();
            state.function_arities.insert(fn_start_idx, params.len());

            // Setup function context
            let mut fn_context = CompileContext {
                loop_stack: Vec::new(),
                in_function: true,
                current_function_name: None,
                params: params.iter().enumerate().map(|(i, p)| (p.clone(), i)).collect(),
                slot_map: HashMap::new(),
                next_slot: first_free_slot(state, params.len()),
                outer_vars: std::collections::HashSet::new(),
                global_decls: Default::default(),
                tail_position: false,
                tail_value: false,
                tail_block: false,
                runtime_scope_depth: 0,
                in_generator: false,
                finally_stack: Vec::new(),
                try_depth: 0,
                closure: Default::default(),
                let_new: Vec::new(),
                slot_log: Vec::new(),
            };

            // Compile function body
            for stmt in body {
                compile_stmt(stmt, state, &mut fn_context)?;
            }

            // Add implicit return null if no return statement
            if !matches!(state.instructions.last(), Some(Instruction::Ret)) {
                state.instructions.push(Instruction::ConstNull);
                state.instructions.push(Instruction::Ret);
            }

            // Patch the skip jump to jump past the function body
            let after_fn_idx = state.instructions.len();
            state.instructions[skip_jump_idx] = Instruction::Jump(after_fn_idx);

            // Now emit the ConstFunc instruction to push function value onto stack
            state.instructions.push(Instruction::ConstFunc {
                params: params.clone(),
                bytecode_start: fn_start_idx,
                captured_names,
            });
        }
        Expr::Spread(_) => {
            // Spread should only appear in array, dict, or function call context
            // It should be handled at those higher levels, not as a standalone expression
            return Err(VmError::parse_error_simple(
                "Spread operator can only be used in array, object, or function call literals".to_string(),
            ));
        }
        Expr::Await(inner) => {
            compile_expr(inner, state, context)?;
            state.instructions.push(Instruction::AwaitTask);
        }
        Expr::History { name, offset } => {
            state.instructions.push(Instruction::LoadHistory {
                name: name.clone(),
                offset: *offset,
            });
        }
        Expr::Assign { name, value } => {
            // Assignment expression: evaluate value, store in variable, and leave value on stack
            compile_expr(value, state, context)?;
            state.instructions.push(Instruction::Store(name.clone()));
            // Load the value again so it's available as expression result
            state.instructions.push(Instruction::Load(name.clone()));
        }
    }

    Ok(())
}

/// Net `[` depth outside of `"` string literals (handles `\"` while inside a string).
fn square_bracket_depth(line: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_string {
            if ch == '\\' {
                chars.next();
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// Net `(` depth outside `"` string literals (handles `\"` while inside a string).
fn paren_depth_net(line: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_string {
            if ch == '\\' {
                chars.next();
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// Running `(` / `[` depth of text that grows by appending (see [`paren_depth_net`]): each appended
/// chunk is scanned once, so merging thousands of continuation lines stays linear.
#[derive(Default)]
struct BracketDepth {
    paren: i32,
    square: i32,
    in_string: bool,
    skip_next: bool,
}

impl BracketDepth {
    /// Byte-wise outside strings (every delimiter is ASCII); inside a string it jumps to the next quote or
    /// backslash with `str::find` (memchr), remembering where the next quote is so many escapes stay linear.
    fn feed(&mut self, text: &str) {
        let b = text.as_bytes();
        let mut next_quote: Option<usize> = None;
        let mut i = 0;
        while i < b.len() {
            if self.skip_next {
                self.skip_next = false;
                i += text[i..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
            if self.in_string {
                let q = match next_quote {
                    Some(q) if q >= i => q,
                    _ => {
                        let q = text[i..].find('"').map_or(b.len(), |p| i + p);
                        next_quote = Some(q);
                        q
                    }
                };
                i = text[i..q].find('\\').map_or(q, |p| i + p);
                if i == b.len() {
                    break;
                }
                if b[i] == b'\\' {
                    self.skip_next = true;
                } else {
                    self.in_string = false;
                }
                i += 1;
                continue;
            }
            match b[i] {
                b'"' => self.in_string = true,
                b'(' => self.paren += 1,
                b')' => self.paren -= 1,
                b'[' => self.square += 1,
                b']' => self.square -= 1,
                _ => {}
            }
            i += 1;
        }
    }
}

/// Merge continuation lines until `(` `)` and `[` `]` are both balanced (function signatures
/// split across lines, including generic `[T]` before `(`).
fn merge_multiline_signature_header(lines: &[(usize, String)], start: usize) -> Result<(String, usize), VmError> {
    let mut merged = lines[start].1.trim().to_string();
    let mut i = start;
    let mut depth = BracketDepth::default();
    depth.feed(&merged);
    loop {
        let (pd, bd) = (depth.paren, depth.square);
        if pd == 0 && bd == 0 {
            return Ok((merged, i));
        }
        if pd < 0 {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unmatched `)` in signature",
                lines[start].0
            )));
        }
        if bd < 0 {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unmatched `]` in signature",
                lines[start].0
            )));
        }
        i += 1;
        if i >= lines.len() {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unclosed `(` or `[` in function signature",
                lines[start].0
            )));
        }
        merged.push(' ');
        merged.push_str(lines[i].1.trim());
        depth.feed(" ");
        depth.feed(lines[i].1.trim());
    }
}

/// True when a line plausibly continues an `if` / `while` / `for` header before `{`
/// (e.g. `&& b`, `|| c`, or a split expression).
fn is_likely_expr_continuation_line(raw: &str) -> bool {
    let t = raw.trim_start();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("&&") || t.starts_with("||") {
        return true;
    }
    // Integer division split across lines (`a` then `// b`).
    if t.starts_with("//") {
        return true;
    }
    if t.starts_with("==") || t.starts_with("!=") || t.starts_with("<=") || t.starts_with(">=") {
        return true;
    }
    if t.starts_with('(') || t.starts_with('[') || t.starts_with(')') || t.starts_with(']') {
        return true;
    }
    if t.starts_with(',') || t.starts_with('.') {
        return true;
    }
    matches!(
        t.as_bytes()[0],
        b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|' | b'^'
    )
}

/// Merge physical lines for `if` / `while` / `for … in/of …` until `()` and `[]` balance
/// and the next normalized line is `{`. Allows multi-line conditions with or without parens.
fn merge_multiline_control_header_until_brace(
    lines: &[(usize, String)],
    start: usize,
) -> Result<(String, usize), VmError> {
    merge_multiline_control_header_from(lines, start, &lines[start].1)
}

/// Like [`merge_multiline_control_header_until_brace`] with the text of line `start` given
/// separately (an `else if` header is compiled as `if ...` without copying the line table).
fn merge_multiline_control_header_from(
    lines: &[(usize, String)],
    start: usize,
    first: &str,
) -> Result<(String, usize), VmError> {
    let line_no = lines[start].0;
    let mut merged = first.trim().to_string();
    let mut i = start;
    let mut depth = BracketDepth::default();
    depth.feed(&merged);
    loop {
        let (pd, bd) = (depth.paren, depth.square);
        if pd < 0 {
            return Err(VmError::parse_error_simple(format!(
                "Line {line_no}: unmatched `)` in condition",
            )));
        }
        if bd < 0 {
            return Err(VmError::parse_error_simple(format!(
                "Line {line_no}: unmatched `]` in condition",
            )));
        }
        if pd == 0 && bd == 0 {
            if i + 1 >= lines.len() {
                return Err(VmError::parse_error_simple(format!(
                    "Line {line_no}: condition must be followed by `{{`",
                )));
            }
            let next_trim = lines[i + 1].1.trim();
            if next_trim == "{" {
                return Ok((merged, i));
            }
            if is_likely_expr_continuation_line(&lines[i + 1].1) {
                i += 1;
                merged.push(' ');
                merged.push_str(lines[i].1.trim());
                depth.feed(" ");
                depth.feed(lines[i].1.trim());
                continue;
            }
            let found = lines[i + 1].1.trim();
            let found: String = found.chars().take(48).collect();
            return Err(VmError::parse_error_simple(format!(
                "Line {line_no}: expected `{{` after condition (found `{found}`)",
            )));
        }
        i += 1;
        if i >= lines.len() {
            return Err(VmError::parse_error_simple(format!(
                "Line {line_no}: unclosed `(` or `[` in condition",
            )));
        }
        merged.push(' ');
        merged.push_str(lines[i].1.trim());
        depth.feed(" ");
        depth.feed(lines[i].1.trim());
    }
}

/// When true, the offside preprocessor must not emit a synthetic `{` after this line: the
/// `if` / `while` / `for` header continues on following source lines.
fn control_flow_skip_synthetic_open_brace(content: &str, raw_lines: &[(usize, &str)], line_index: usize) -> bool {
    let t = content.trim();
    let is_if_like = t.starts_with("if ")
        || t.starts_with("if(")
        || t.starts_with("else if ")
        || t.starts_with("else if(")
        || t.starts_with("elif ");
    let is_while = t.starts_with("while ") || t.starts_with("while(");
    let is_for = t.starts_with("for ") && (t.contains(" in ") || t.contains(" of "));
    if !(is_if_like || is_while || is_for) {
        return false;
    }
    if paren_depth_net(t) != 0 || square_bracket_depth(t) != 0 {
        return true;
    }
    let n = raw_lines.len();
    let mut j = line_index + 1;
    while j < n {
        let (_, lc) = raw_lines[j];
        let lt = lc.trim();
        if lt.is_empty() || lt.starts_with("--") || lt.starts_with("//") {
            j += 1;
            continue;
        }
        let lc_trimmed = strip_trailing_line_comment(lc).trim();
        if lc_trimmed.is_empty() {
            j += 1;
            continue;
        }
        return is_likely_expr_continuation_line(lc);
    }
    false
}

/// Split `a = 1; b = 2` into separate simple statements for one logical line.
/// Semicolons inside `"..."` or `` `...` `` are not separators (so `print("a;b")` stays one stmt).
/// Empty segments are dropped.
///
/// The pieces are slices of `input` between the separating semicolons; string and backtick contents are
/// skipped with `str::find` (memchr) instead of being copied character by character.
fn split_statements_on_semicolon(input: &str) -> Vec<String> {
    let b = input.as_bytes();
    let mut out = Vec::new();
    let piece = |out: &mut Vec<String>, s: &str| {
        let t = s.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    };
    let mut start = 0;
    let mut i = 0;
    // the next `"` at or after `i` once known, so a string with many escapes is not searched again from each
    let mut next_quote: Option<usize> = None;
    while i < b.len() {
        match b[i] {
            b'"' => {
                // inside the string up to its closing quote; a backslash escapes the next character
                i += 1;
                loop {
                    let q = match next_quote {
                        Some(q) if q >= i => q,
                        _ => {
                            let q = input[i..].find('"').map_or(b.len(), |p| i + p);
                            next_quote = Some(q);
                            q
                        }
                    };
                    match input[i..q].find('\\') {
                        Some(k) => {
                            i += k + 1;
                            if let Some(c) = input[i..].chars().next() {
                                i += c.len_utf8();
                            }
                        }
                        None => {
                            i = (q + 1).min(b.len());
                            break;
                        }
                    }
                }
            }
            b'`' => i = input[i + 1..].find('`').map_or(b.len(), |p| i + 1 + p + 1),
            b';' => {
                piece(&mut out, &input[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    piece(&mut out, &input[start..]);
    out
}

#[cfg(test)]
mod split_statements_tests {
    use super::split_statements_on_semicolon;

    /// The character-by-character splitter used before (kept as the reference).
    fn reference(input: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = String::new();
        let mut in_string = false;
        let mut in_backtick = false;
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            if in_backtick {
                current.push(ch);
                if ch == '`' {
                    in_backtick = false;
                }
                continue;
            }
            if in_string {
                current.push(ch);
                if ch == '"' {
                    in_string = false;
                } else if ch == '\\' {
                    if let Some(&n) = chars.peek() {
                        current.push(n);
                        chars.next();
                    }
                }
                continue;
            }
            match ch {
                '"' => {
                    in_string = true;
                    current.push(ch);
                }
                '`' => {
                    in_backtick = true;
                    current.push(ch);
                }
                ';' => {
                    let t = current.trim().to_string();
                    if !t.is_empty() {
                        out.push(t);
                    }
                    current.clear();
                }
                _ => current.push(ch),
            }
        }
        let t = current.trim().to_string();
        if !t.is_empty() {
            out.push(t);
        }
        out
    }

    #[test]
    fn matches_the_character_splitter_on_random_text() {
        let alphabet = [';', '"', '`', '\\', ' ', 'a', 'é', '→', '\t'];
        let mut seed: u64 = 0x5851_f42d_4c95_7f2d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20000 {
            let len = (next() % 24) as usize;
            let text: String = (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect();
            assert_eq!(split_statements_on_semicolon(&text), reference(&text), "{text:?}");
        }
    }
}

fn compile_block(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
    stop_on_closing_brace: bool,
    needs_runtime_scope: bool,
) -> Result<(), VmError> {
    // Save slot map and next_slot to implement block scoping (shadowing)
    let saved_slot_map = context.slot_map.clone();
    let saved_next_slot = context.next_slot;
    let let_mark = context.let_new.len();
    // an `if` in tail position asks its branch blocks to return their last expression
    let tail_block = std::mem::take(&mut context.tail_block);
    let block_is_tail = (stop_on_closing_brace && !needs_runtime_scope) || tail_block;

    // Push runtime scope barrier for true blocks
    if needs_runtime_scope {
        context.runtime_scope_depth += 1;
        state.open_blocks.push(OpenBlock {
            enter: state.instructions.len(),
            early_exits: Vec::new(),
        });
        state.instructions.push(Instruction::EnterScope);
    }

    // Pending decorators collected before the next fn definition
    let mut pending_decorators: Vec<String> = Vec::new();
    // `@memo` / `@nomemo` seen before the next fn definition
    let mut pending_memo: Option<crate::purity::Annotation> = None;

    while *cursor < lines.len() {
        let (line_no, raw_line) = &lines[*cursor];
        let line_no = *line_no;
        let line = raw_line.trim();

        if line == "}" {
            if stop_on_closing_brace {
                *cursor += 1;
                // Pop runtime scope barrier
                if needs_runtime_scope {
                    let exit_at = state.instructions.len();
                    state.instructions.push(Instruction::ExitScope);
                    context.runtime_scope_depth -= 1;
                    if let Some(block) = state.open_blocks.pop() {
                        // a block that binds no names does not need a scope: turn its enter / exits
                        // into no-ops (the optimizer deletes them)
                        if scope_elision_enabled()
                            && state.in_while_body == 0
                            && state.instructions[block.enter + 1..exit_at].iter().all(scope_neutral)
                        {
                            state.instructions[block.enter] = Instruction::Nop;
                            state.instructions[exit_at] = Instruction::Nop;
                            for at in block.early_exits {
                                state.instructions[at] = Instruction::Nop;
                            }
                        }
                    }
                }
                restore_block_scope(context, saved_slot_map, saved_next_slot, let_mark);
                return Ok(());
            }
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unexpected `}}`",
                line_no
            )));
        }

        if line == "{" {
            *cursor += 1;
            compile_block(lines, cursor, state, context, true, true)?;
            continue;
        }

        state.line_marks.push((state.instructions.len(), line_no));

        // `@memo` / `@nomemo`: compiler annotations for the next fn (speed plan B1), never decorators
        if line == "@memo" || line == "@nomemo" {
            pending_memo = Some(if line == "@memo" {
                crate::purity::Annotation::Memo
            } else {
                crate::purity::Annotation::NoMemo
            });
            *cursor += 1;
            continue;
        }

        // @decorator — collect for the next fn definition
        if line.starts_with('@') && !line.starts_with("@lang{") {
            let decorator = line[1..].trim().to_string();
            if !decorator.is_empty() && (is_valid_name(&decorator) || decorator.contains('(')) {
                pending_decorators.push(decorator);
                *cursor += 1;
                continue;
            }
        }

        if line.starts_with("fn ")
            || line.starts_with("kfn ")
            || line.starts_with("async fn ")
            || line.starts_with("async kfn ")
        {
            // Extract function name before compiling
            let fn_name = extract_fn_name(line);
            let def_at = state.instructions.len();
            compile_fn_definition(lines, cursor, state, Some(&mut *context)).map_err(|e| {
                let msg = e.to_string();
                if msg.starts_with("Line ") {
                    e
                } else {
                    VmError::parse_error_simple(format!("Line {}: {}", line_no, msg))
                }
            })?;
            // the definition starts with the `Jump` over its body; the body follows it
            if let Some(mark) = pending_memo.take() {
                if matches!(state.instructions.get(def_at), Some(Instruction::Jump(_))) {
                    state.memo_marks.push((def_at + 1, mark));
                }
            }
            // Apply pending decorators: fn_name = decorator(fn_name) for each
            if !pending_decorators.is_empty() {
                for decorator in pending_decorators.drain(..).rev() {
                    if let Some(fn_name) = &fn_name {
                        // Emit: load decorator, load fn, call(1), store fn_name
                        let call_expr = format!("{}({})", decorator, fn_name);
                        compile_expr_str(&call_expr, line_no, state, context)?;
                        state.instructions.push(Instruction::Store(fn_name.clone()));
                        state.decorated.insert(fn_name.clone());
                    }
                }
            }
            continue;
        }

        // class ClassName { kfn methods... }
        // class Child extends Parent { ... }
        if line.starts_with("class ") {
            compile_class_definition(lines, cursor, state).map_err(|e| {
                let msg = e.to_string();
                if msg.starts_with("Line ") {
                    e
                } else {
                    VmError::parse_error_simple(format!("Line {}: {}", line_no, msg))
                }
            })?;
            continue;
        }

        // v2.2: import statement — `import path` or `import "path.killer"`
        if let Some(rest) = line.strip_prefix("import ") {
            let path = rest.trim().trim_matches('"').to_string();
            state.instructions.push(Instruction::ImportPkg(path));
            *cursor += 1;
            continue;
        }

        if line.starts_with("if ") || line.starts_with("if(") {
            let tail =
                block_is_tail && context.in_function && !context.in_generator && if_chain_is_tail_value(lines, *cursor);
            compile_if_statement(lines, cursor, state, context, tail)?;
            continue;
        }

        if line == "try" {
            compile_try_statement(lines, cursor, state, context)?;
            continue;
        }

        if line.starts_with("while ") || line.starts_with("while(") {
            compile_while_statement(lines, cursor, state, context)?;
            continue;
        }

        // for x in expr { ... }  /  for x of expr { ... }  — line compiler: both iterate values by index
        // (same codegen; prefer `of` to match JS/Python style for values)
        if line.starts_with("for ") && (line.contains(" in ") || line.contains(" of ")) {
            compile_for_each_line_statement(lines, cursor, state, context)?;
            continue;
        }

        // -- Nova Galaxy Engine v1: @lang { ... } polyglot block --------------
        // Supported syntaxes:
        //   Statement  (no return value):  @python { print(10*5) }
        //   Assignment (captures stdout):  result = @python { print(10*5) }
        //   Multi-line:                    result = @python {
        //                                      x = 10 * 5
        //                                      print(x)
        //                                  }
        // NOTE: normalize_lines() splits on { and }, so "@python {" arrives
        // as two tokens: the "@python" line, then a "{" line.
        {
            // Detect BOTH forms (after normalize_lines splits on braces):
            //   Form A: line == "@lang"           →  statement (no assign)
            //   Form B: line == "name = @lang"    →  assigns result to name
            let polyglot_match: Option<(Option<String>, &str)> = if let Some(rest) = line.strip_prefix('@') {
                if rest.chars().next().map(|c| c.is_alphabetic()).unwrap_or(false) {
                    Some((None, rest))
                } else {
                    None
                }
            } else if let Some(eq_pos) = line.find('=') {
                let before = line[..eq_pos].trim();
                let after = line[eq_pos + 1..].trim();
                if is_valid_name(before) && after.starts_with('@') {
                    let rest = &after[1..];
                    if rest.chars().next().map(|c| c.is_alphabetic()).unwrap_or(false) {
                        Some((Some(before.to_string()), rest))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((assign_target, polyglot_line)) = polyglot_match {
                // Extract pure lang name (e.g., "python" from "python" or "python {")
                let lang_end = polyglot_line
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(polyglot_line.len());
                let lang = &polyglot_line[..lang_end];
                let rest_after_lang = polyglot_line[lang_end..].trim();

                // Advance past the @lang line
                *cursor += 1;

                // After normalize_lines splits braces, the next line will be "{"
                // Skip the opening brace line
                if *cursor < lines.len() && lines[*cursor].1.trim() == "{" {
                    *cursor += 1;
                }

                // If there was inline content before "{" (shouldn't happen after
                // normalize_lines, but handle gracefully)
                let mut code_body = String::new();
                if !rest_after_lang.is_empty() && rest_after_lang != "{" {
                    code_body.push_str(rest_after_lang);
                    code_body.push('\n');
                }

                // Collect body lines until closing "}"
                while *cursor < lines.len() {
                    let (_, body_line) = &lines[*cursor];
                    if body_line.trim() == "}" {
                        *cursor += 1;
                        break;
                    }
                    code_body.push_str(body_line.trim());
                    code_body.push('\n');
                    *cursor += 1;
                }

                // Emit: push lang string, push code string, call polyglot_exec
                state.instructions.push(Instruction::ConstStr(lang.to_string().into()));
                state
                    .instructions
                    .push(Instruction::ConstStr(code_body.trim_end().to_string().into()));
                state
                    .instructions
                    .push(Instruction::CallBuiltin("polyglot_exec".to_string(), 2));

                // Store result if assigned, otherwise pop (statement form)
                if let Some(target) = assign_target {
                    let slot = if let Some(&s) = context.slot_map.get(&target) {
                        s
                    } else {
                        let s = context.next_slot;
                        context.slot_map.insert(target.clone(), s);
                        context.next_slot = s.saturating_add(1);
                        s
                    };
                    state.instructions.push(Instruction::StoreSlot(slot));
                } else {
                    state.instructions.push(Instruction::Pop);
                }
                continue;
            }
        }

        let (stmt_line, end_phys) = merge_multiline_signature_header(lines, *cursor)?;
        let pieces = split_statements_on_semicolon(&stmt_line);
        if pieces.is_empty() {
            *cursor = end_phys + 1;
            continue;
        }
        let is_fn_body = block_is_tail;
        let next_is_close = lines.get(end_phys + 1).is_some_and(|(_, l)| l.trim() == "}");
        let last_piece = pieces.len().saturating_sub(1);
        for (index, piece) in pieces.iter().enumerate() {
            context.tail_position = is_fn_body && next_is_close && index == last_piece;
            context.tail_value = false;
            let compiled = compile_simple_statement(piece, line_no, state, context);
            context.tail_position = false;
            compiled?;
            // a tail statement that did not leave a value clears the flag for the next statement
        }
        *cursor = end_phys + 1;
    }

    if stop_on_closing_brace {
        return Err(VmError::parse_error_simple("Missing closing `}` for block".to_string()));
    }

    restore_block_scope(context, saved_slot_map, saved_next_slot, let_mark);

    Ok(())
}

/// Debug info for the function body `start..end`: the source name of each frame slot (parameters
/// when they live in slots, then the read-only captures `caps`, then the locals, including the
/// block-scoped ones that already went out of scope). A slot reused by several names gets `a|b`.
fn record_slot_names(
    state: &mut CompilerState,
    start: usize,
    end: usize,
    params: &[String],
    caps: &[String],
    context: &CompileContext,
) {
    let mut names: Vec<String> = Vec::new();
    let mut put = |slot: usize, name: &str| {
        if names.len() <= slot {
            names.resize(slot + 1, String::new());
        }
        let cur = &mut names[slot];
        if cur.is_empty() {
            *cur = name.to_string();
        } else if !cur.split('|').any(|n| n == name) {
            cur.push('|');
            cur.push_str(name);
        }
    };
    let base = if state.param_slots { params.len() } else { 0 };
    if state.param_slots {
        for (i, p) in params.iter().enumerate() {
            put(i, p);
        }
    }
    for (j, c) in caps.iter().enumerate() {
        put(base + j, c);
    }
    let mut locals: Vec<(u16, &String)> = context.slot_map.iter().map(|(n, &s)| (s, n)).collect();
    locals.extend(context.slot_log.iter().map(|(s, n)| (*s, n)));
    locals.sort();
    for (s, n) in locals {
        if !n.starts_with("__") {
            put(s as usize, n);
        }
    }
    if names.iter().any(|n| !n.is_empty()) {
        state.slot_names.push((start, end, names));
    }
}

/// Leave a block: names bound by `let` inside it go out of scope (shadowing), while variables
/// created by plain assignment stay visible for the rest of the function (Python rule). Their
/// slots must not be reused, so `next_slot` stays above them.
fn restore_block_scope(
    context: &mut CompileContext,
    saved_slot_map: HashMap<String, u16>,
    saved_next_slot: u16,
    let_mark: usize,
) {
    let lets: HashSet<String> = context
        .let_new
        .split_off(let_mark.min(context.let_new.len()))
        .into_iter()
        .collect();
    let mut map = saved_slot_map;
    let mut next = saved_next_slot;
    for (name, &slot) in context.slot_map.iter() {
        if !map.contains_key(name) && !lets.contains(name) {
            map.insert(name.clone(), slot);
            next = next.max(slot.saturating_add(1));
        }
    }
    for (name, &slot) in context.slot_map.iter() {
        if map.get(name) != Some(&slot) {
            context.slot_log.push((slot, name.clone()));
        }
    }
    context.slot_map = map;
    context.next_slot = next;
}

/// Store the value on top of the stack into variable `name`, creating a local if needed
/// (same placement rules as plain assignment).
fn emit_store_variable(name: &str, state: &mut CompilerState, context: &mut CompileContext) {
    if let Some(&param_index) = context.params.get(name) {
        state.instructions.push(param_st(state.param_slots, param_index));
    } else if name.starts_with("__")
        || context.global_decls.contains(name)
        || (!context.in_function && state.global_vars.contains(name))
    {
        state.instructions.push(Instruction::Store(name.to_string()));
    } else if let Some(&slot) = context.slot_map.get(name) {
        state.instructions.push(Instruction::StoreSlot(slot));
    } else if (context.in_function && context.outer_vars.contains(name))
        || (!context.in_function && state.known_top_level_vars.contains(name))
    {
        state.instructions.push(Instruction::Store(name.to_string()));
    } else {
        let s = context.next_slot;
        context.next_slot = context.next_slot.saturating_add(1);
        context.slot_map.insert(name.to_string(), s);
        state.instructions.push(Instruction::StoreSlot(s));
    }
}

/// Index just past the `}` that closes the block whose `{` is at `open` (or `lines.len()`).
/// True when the function body `lines` contains a `yield` statement of its own (a `yield` inside a
/// nested `fn` belongs to that function).
fn body_has_yield(lines: &[(usize, String)]) -> bool {
    let mut depth = 0i32;
    // brace depths at which a nested function body was opened
    let mut nested: Vec<i32> = Vec::new();
    for (_, raw) in lines {
        let line = raw.trim();
        if nested.is_empty() && (line == "yield" || line.starts_with("yield ") || line.starts_with("yield(")) {
            return true;
        }
        let is_fn_header = line.starts_with("fn ")
            || line.starts_with("kfn ")
            || line.starts_with("static fn ")
            || line.starts_with("function ");
        let mut in_str = false;
        let mut opened_here = false;
        let mut prev = '\0';
        for c in line.chars() {
            if in_str {
                if c == '"' && prev != '\\' {
                    in_str = false;
                }
            } else if c == '"' {
                in_str = true;
            } else if c == '{' {
                if is_fn_header && !opened_here {
                    nested.push(depth);
                    opened_here = true;
                }
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if nested.last() == Some(&depth) {
                    nested.pop();
                }
            }
            prev = c;
        }
        // a header whose `{` is on the next line
        if is_fn_header && !opened_here && !line.contains('{') {
            // handled by the lone "{" line below: treat the next "{" as a function opener
            nested.push(i32::MIN);
        }
        if line == "{" && nested.last() == Some(&i32::MIN) {
            nested.pop();
            nested.push(depth - 1);
        }
    }
    false
}

pub(crate) fn skip_braced_block(lines: &[(usize, String)], open: usize) -> usize {
    let mut depth = 0i32;
    let mut j = open;
    while j < lines.len() {
        match lines[j].1.trim() {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
        j += 1;
    }
    lines.len()
}

/// Before `return` / `break` / `continue` leaves a `try ... finally`: pop the handler frames of
/// the tries being left and run each `finally` body inline, innermost first. Only the `finally`
/// blocks of tries nested at loop depth `min_loop_depth` or deeper are run (0 = all, for `return`).
fn emit_finally_unwind(
    state: &mut CompilerState,
    context: &mut CompileContext,
    min_loop_depth: usize,
) -> Result<(), VmError> {
    let full_stack = context.finally_stack.clone();
    let saved_depth = context.try_depth;
    let mut depth = saved_depth;
    let mut result = Ok(());
    for index in (0..full_stack.len()).rev() {
        let entry = &full_stack[index];
        if entry.loop_depth < min_loop_depth {
            break;
        }
        for _ in entry.depth_before..depth {
            state.instructions.push(Instruction::TryEnd);
        }
        depth = entry.depth_before;
        // the body runs outside this `try` (and the ones inside it), so a `return` in the
        // `finally` body does not run itself again
        context.finally_stack.truncate(index);
        context.try_depth = depth;
        let mut cursor = 0usize;
        let open_line = entry.body.first().map(|l| l.0).unwrap_or(0);
        result = expect_open_brace(&entry.body, &mut cursor, open_line, "finally")
            .and_then(|_| compile_block(&entry.body, &mut cursor, state, context, true, true));
        if result.is_err() {
            break;
        }
    }
    context.finally_stack = full_stack;
    context.try_depth = saved_depth;
    result
}

/// `try { } catch e { } finally { }` (either `catch` or `finally` may be omitted).
///
/// Layout, with both parts present (`finally` wraps the whole `try`/`catch` so it also runs when
/// the catch body itself throws, and then re-raises):
///
/// ```text
///   TryBegin(F)            ; outer: guards try + catch bodies
///   TryBegin(C)            ; inner: guards the try body
///   <try body>
///   TryEnd
///   Jump after_catch
/// C: <store error in e>
///   <catch body>
/// after_catch:
///   TryEnd
///   Jump normal
/// F: Store __exc ; <finally body> ; Load __exc ; Raise
/// normal: <finally body>
/// ```
/// A `return`, `break` or `continue` that leaves the `try` runs the `finally` body inline first
/// (see `emit_finally_unwind`).
fn compile_try_statement(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let line_no = lines[*cursor].0;
    *cursor += 1;
    let try_open = *cursor;
    expect_open_brace(lines, cursor, line_no, "try")?;

    // Look past the try body (and an optional catch block) to see whether a `finally` follows.
    let mut after = skip_braced_block(lines, try_open);
    let has_catch_block = after < lines.len() && lines[after].1.trim().starts_with("catch");
    if has_catch_block {
        after = skip_braced_block(lines, after + 1);
    }
    let have_finally = after < lines.len() && lines[after].1.trim() == "finally";
    if !has_catch_block && !have_finally {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: `try` needs a `catch` or `finally` block",
            line_no
        )));
    }

    let depth_before = context.try_depth;
    if have_finally {
        let finally_open = after + 1;
        let finally_end = skip_braced_block(lines, finally_open);
        context.finally_stack.push(FinallyEntry {
            body: lines[finally_open..finally_end].to_vec(),
            loop_depth: context.loop_stack.len(),
            depth_before,
        });
    }

    let outer_idx = state.instructions.len();
    if have_finally {
        state.instructions.push(Instruction::TryBegin {
            catch_target: usize::MAX,
            body_end: usize::MAX,
        });
        context.try_depth += 1;
    }

    let inner_idx = state.instructions.len();
    state.instructions.push(Instruction::TryBegin {
        catch_target: usize::MAX,
        body_end: usize::MAX,
    });
    context.try_depth += 1;
    compile_block(lines, cursor, state, context, true, true)?;
    context.try_depth -= 1;
    let inner_end = state.instructions.len();
    state.instructions.push(Instruction::TryEnd);

    if has_catch_block {
        let header = lines[*cursor].1.trim().to_string();
        let catch_line = lines[*cursor].0;
        *cursor += 1;
        let var = header["catch".len()..]
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .trim()
            .to_string();
        if !var.is_empty() && !is_valid_name(&var) {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: invalid catch variable `{}`",
                catch_line, var
            )));
        }
        expect_open_brace(lines, cursor, catch_line, "catch")?;
        let jump_after_catch = state.instructions.len();
        state.instructions.push(Instruction::Jump(usize::MAX));
        let catch_ip = state.instructions.len();
        state.instructions[inner_idx] = Instruction::TryBegin {
            catch_target: catch_ip,
            body_end: inner_end,
        };
        if var.is_empty() {
            state.instructions.push(Instruction::Pop);
        } else {
            emit_store_variable(&var, state, context);
        }
        compile_block(lines, cursor, state, context, true, true)?;
        let end_of_catch = state.instructions.len();
        state.instructions[jump_after_catch] = Instruction::Jump(end_of_catch);
    } else {
        // no catch: this guard only exists so the structure is uniform; it never catches
        state.instructions[inner_idx] = Instruction::TryBegin {
            catch_target: usize::MAX,
            body_end: inner_end,
        };
    }

    if have_finally {
        // the `finally` body is compiled outside the `try`: a `return` in it must not run it again
        context.finally_stack.pop();
        context.try_depth = depth_before;
        let outer_end = state.instructions.len();
        state.instructions.push(Instruction::TryEnd);
        let jump_normal = state.instructions.len();
        state.instructions.push(Instruction::Jump(usize::MAX));
        let handler_ip = state.instructions.len();
        state.instructions[outer_idx] = Instruction::TryBegin {
            catch_target: handler_ip,
            body_end: outer_end,
        };
        let temp = format!("__exc_{}", handler_ip);
        state.instructions.push(Instruction::Store(temp.clone()));

        let fin_line = lines[*cursor].0;
        *cursor += 1; // `finally`
        expect_open_brace(lines, cursor, fin_line, "finally")?;
        let body_start = *cursor;
        compile_block(lines, cursor, state, context, true, true)?;
        state.instructions.push(Instruction::Load(temp));
        state.instructions.push(Instruction::Raise);
        let normal = state.instructions.len();
        state.instructions[jump_normal] = Instruction::Jump(normal);
        // the same finally body again for the no-error path
        let after_body = *cursor;
        *cursor = body_start;
        compile_block(lines, cursor, state, context, true, true)?;
        debug_assert_eq!(*cursor, after_body);
    }
    Ok(())
}

/// True when the `if` at `start` is a complete `if / else if / else` chain that is the last
/// statement of its block (the next line closes the block). Only then are its branch values the
/// block's value; a chain without a final `else` could fall through without a value.
fn if_chain_is_tail_value(lines: &[(usize, String)], start: usize) -> bool {
    let mut i = start;
    loop {
        // header (possibly spread over several lines) up to its `{`
        while i < lines.len() && lines[i].1.trim() != "{" {
            i += 1;
        }
        if i >= lines.len() {
            return false;
        }
        i = skip_braced_block(lines, i);
        let Some((_, next)) = lines.get(i) else { return false };
        let next = next.trim();
        if next == "else" {
            if lines.get(i + 1).is_none_or(|(_, l)| l.trim() != "{") {
                return false;
            }
            let end = skip_braced_block(lines, i + 1);
            return lines.get(end).is_some_and(|(_, l)| l.trim() == "}");
        }
        if next.starts_with("else if ") || next.starts_with("else if(") {
            i += 1;
            continue;
        }
        return false;
    }
}

/// Compile one branch block of a tail-position `if`: its last bare expression is left on the
/// stack as the value; a branch that ends otherwise (assignment, loop, `return`) yields null.
fn compile_tail_branch(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    context.tail_block = true;
    context.tail_value = false;
    compile_block(lines, cursor, state, context, true, true)?;
    if !context.tail_value {
        state.instructions.push(Instruction::ConstNull);
    }
    Ok(())
}

fn compile_if_statement(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
    tail: bool,
) -> Result<(), VmError> {
    // An `else if` chain is compiled in a loop (not by recursion, and without copying the line
    // table per link), so a chain of thousands of branches is linear and cannot overflow the stack.
    let mut header_override: Option<String> = None;
    let mut end_jumps: Vec<usize> = Vec::new();
    let end_pending_false;
    loop {
        let start = *cursor;
        let line_no = lines[start].0;
        let (line_merged, end_phys) = match &header_override {
            Some(h) => merge_multiline_control_header_from(lines, start, h)?,
            None => merge_multiline_control_header_until_brace(lines, start)?,
        };
        let condition = extract_keyword_condition(&line_merged, "if", line_no)?;

        *cursor = end_phys + 1;
        expect_open_brace(lines, cursor, line_no, "if")?;

        state.line_marks.push((state.instructions.len(), line_no));
        compile_expr_str(condition, line_no, state, context)?;
        let jump_false_index = state.instructions.len();
        state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

        if tail {
            compile_tail_branch(lines, cursor, state, context)?;
        } else {
            compile_block(lines, cursor, state, context, true, true)?;
        }

        if *cursor < lines.len() {
            let trimmed = lines[*cursor].1.trim();
            if trimmed == "else" {
                *cursor += 1;
                expect_open_brace(lines, cursor, line_no, "else")?;

                end_jumps.push(state.instructions.len());
                state.instructions.push(Instruction::Jump(usize::MAX));

                let else_target = state.instructions.len();
                state.instructions[jump_false_index] = Instruction::JumpIfFalse(else_target);

                if tail {
                    compile_tail_branch(lines, cursor, state, context)?;
                } else {
                    compile_block(lines, cursor, state, context, true, true)?;
                }
                end_pending_false = None;
                break;
            } else if trimmed.starts_with("else if ") || trimmed.starts_with("else if(") {
                end_jumps.push(state.instructions.len());
                state.instructions.push(Instruction::Jump(usize::MAX));

                let else_target = state.instructions.len();
                state.instructions[jump_false_index] = Instruction::JumpIfFalse(else_target);

                // Strip `else ` prefix: `if ...` / `if(...)`
                header_override = Some(trimmed[5..].trim().to_string());
                continue;
            }
        }
        end_pending_false = Some(jump_false_index);
        break;
    }

    let end_target = state.instructions.len();
    for j in end_jumps {
        state.instructions[j] = Instruction::Jump(end_target);
    }
    if let Some(j) = end_pending_false {
        state.instructions[j] = Instruction::JumpIfFalse(end_target);
    }
    if tail {
        // every branch left exactly one value: it is the function's return value
        context.tail_value = true;
    }
    Ok(())
}

fn compile_while_statement(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let start = *cursor;
    let line_no = lines[start].0;
    let (line_merged, end_phys) = merge_multiline_control_header_until_brace(lines, start)?;
    let condition = extract_keyword_condition(&line_merged, "while", line_no)?;

    *cursor = end_phys + 1;
    expect_open_brace(lines, cursor, line_no, "while")?;

    let loop_start = state.instructions.len();
    compile_expr_str(condition, line_no, state, context)?;
    let jump_false_index = state.instructions.len();
    state.instructions.push(Instruction::JumpIfFalse(usize::MAX));

    context.loop_stack.push(LoopContext {
        loop_start,
        break_jumps: Vec::new(),
        scope_depth_at_start: context.runtime_scope_depth,
    });

    state.in_while_body += 1;
    let body = compile_block(lines, cursor, state, context, true, true);
    state.in_while_body -= 1;
    body?;
    state.instructions.push(Instruction::Jump(loop_start));

    let loop_end = state.instructions.len();
    state.instructions[jump_false_index] = Instruction::JumpIfFalse(loop_end);

    let loop_context = context
        .loop_stack
        .pop()
        .ok_or_else(|| VmError::runtime_error("Internal compiler error: missing loop context".to_string()))?;
    for break_index in loop_context.break_jumps {
        state.instructions[break_index] = Instruction::Jump(loop_end);
    }

    Ok(())
}

fn compile_for_each_line_statement(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let start = *cursor;
    let line_no = lines[start].0;
    let (line_merged, end_phys) = merge_multiline_control_header_until_brace(lines, start)?;
    // Parse: "for VAR in EXPR" or "for VAR of EXPR"
    let rest = line_merged[4..].trim(); // strip "for "
    let pos_in = rest.find(" in ");
    let pos_of = rest.find(" of ");
    let (sep_pos, sep_len) = match (pos_in, pos_of) {
        (Some(i), Some(o)) if i < o => (i, 4usize), // " in "
        (Some(i), Some(o)) if o < i => (o, 4usize), // " of "
        (Some(i), None) => (i, 4),
        (None, Some(o)) => (o, 4),
        _ => {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: expected `for VAR in EXPR` or `for VAR of EXPR`",
                line_no
            )));
        }
    };
    let var_name = rest[..sep_pos].trim();
    let iter_expr = rest[sep_pos + sep_len..].trim();

    if var_name.is_empty() || iter_expr.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: expected `for VAR in EXPR` or `for VAR of EXPR`",
            line_no
        )));
    }

    *cursor = end_phys + 1;
    expect_open_brace(lines, cursor, line_no, "for")?;

    // The hidden iterator and index live in frame slots (fast); only the user-visible loop
    // variable stays a named binding so closures can still capture it.
    let iter_slot = context.next_slot;
    let idx_slot = iter_slot.saturating_add(1);
    context.next_slot = idx_slot.saturating_add(1);

    // Evaluate the iterable once and store it
    compile_expr_str(iter_expr, line_no, state, context)?;
    mark_lazy_range(state, iter_expr, iter_slot, idx_slot);
    state.instructions.push(Instruction::StoreSlot(iter_slot));

    // idx = 0
    state.instructions.push(Instruction::ConstNum(0.0));
    state.instructions.push(Instruction::StoreSlot(idx_slot));

    // A top-level loop variable nothing else can see by name lives in a frame slot (speed plan A3):
    // the same slot as an earlier plain assignment of that name, or a new function-scoped one.
    // A new name bound inside a block that has a runtime scope was block-scoped as a named variable
    // (gone after the block): it goes out of scope with the block, like a `let`.
    // Inside such a block a named loop variable also shadowed an outer loop variable of the same
    // name; it only wrote through to a slot made by a plain assignment (`x = ..`).
    let var_slot = if loop_var_slot_ok(var_name, state, context) {
        state.loop_slotted.insert(var_name.to_string());
        let existing = context.slot_map.get(var_name).copied();
        let shadow = context.runtime_scope_depth > 0
            && match existing {
                None => true,
                Some(s) => state.loop_origin.get(var_name) == Some(&s) && !plain_assigned(state, s),
            };
        Some(match existing {
            Some(s) if !shadow => s,
            _ => {
                let s = context.next_slot;
                context.next_slot = s.saturating_add(1);
                context.slot_map.insert(var_name.to_string(), s);
                if shadow {
                    context.let_new.push(var_name.to_string());
                } else {
                    state.loop_origin.insert(var_name.to_string(), s);
                }
                s
            }
        })
    } else {
        None
    };

    // `continue` jumps here, so the step must advance the index itself.
    let loop_start = state.instructions.len();
    let for_next_idx = loop_start;
    state.instructions.push(match var_slot {
        Some(var) => Instruction::ForNextSlot {
            iter: iter_slot,
            idx: idx_slot,
            var,
            body: usize::MAX,
            exit: usize::MAX,
        },
        None => Instruction::ForNext {
            iter: iter_slot,
            idx: idx_slot,
            var: var_name.to_string(),
            body: usize::MAX,
            exit: usize::MAX,
        },
    });

    // Generic path (non-array iterables): while idx < len(iter) { var = iter[idx]; idx += 1 }
    state.instructions.push(Instruction::LoadSlot(idx_slot));
    state.instructions.push(Instruction::LoadSlot(iter_slot));
    state.instructions.push(Instruction::CallBuiltin("len".to_string(), 1));
    state.instructions.push(Instruction::Lt);
    let jump_false_idx = state.instructions.len();
    state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
    state.instructions.push(Instruction::LoadSlot(iter_slot));
    state.instructions.push(Instruction::LoadSlot(idx_slot));
    state.instructions.push(Instruction::IndexRead);
    if var_slot.is_some() {
        state.loop_fallback_stores.insert(state.instructions.len());
    }
    state.instructions.push(match var_slot {
        Some(s) => Instruction::StoreSlot(s),
        None => Instruction::StoreLocal(var_name.to_string()),
    });
    state.instructions.push(Instruction::LoadSlot(idx_slot));
    state.instructions.push(Instruction::ConstNum(1.0));
    state.instructions.push(Instruction::Add);
    state.instructions.push(Instruction::StoreSlot(idx_slot));

    let body_start = state.instructions.len();

    // The loop variable is stored by name each iteration. A variable that already lives in a slot
    // (or is a parameter) is read through that slot, so copy the new value over it: the loop then
    // rebinds it whatever it was bound to before, and keeps its last value afterwards.
    if var_slot.is_some() {
        // stored straight into its slot by `ForNextSlot`
    } else if let Some(&slot) = context.slot_map.get(var_name) {
        state.instructions.push(Instruction::Load(var_name.to_string()));
        state.instructions.push(Instruction::StoreSlot(slot));
    } else if let Some(&index) = context.params.get(var_name) {
        state.instructions.push(Instruction::Load(var_name.to_string()));
        state.instructions.push(param_st(state.param_slots, index));
    }

    context.loop_stack.push(LoopContext {
        loop_start,
        break_jumps: Vec::new(),
        scope_depth_at_start: context.runtime_scope_depth,
    });

    // body
    if var_slot.is_none() {
        state.named_locals.push(var_name.to_string());
    }
    let body_result = compile_block(lines, cursor, state, context, true, true);
    if var_slot.is_none() {
        state.named_locals.pop();
    }
    body_result?;

    state.instructions.push(Instruction::Jump(loop_start));
    let loop_end = state.instructions.len();
    state.instructions[jump_false_idx] = Instruction::JumpIfFalse(loop_end);
    if let Instruction::ForNext { body, exit, .. } | Instruction::ForNextSlot { body, exit, .. } =
        &mut state.instructions[for_next_idx]
    {
        *body = body_start;
        *exit = loop_end;
    }

    if let Some(loop_ctx) = context.loop_stack.pop() {
        for break_idx in loop_ctx.break_jumps {
            state.instructions[break_idx] = Instruction::Jump(loop_end);
        }
    }

    Ok(())
}

fn expect_open_brace(
    lines: &[(usize, String)],
    cursor: &mut usize,
    owner_line: usize,
    keyword: &str,
) -> Result<(), VmError> {
    if *cursor >= lines.len() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: `{}` requires a block starting with `{{`",
            owner_line, keyword
        )));
    }

    let (brace_line_no, brace_line) = &lines[*cursor];
    if brace_line.trim() != "{" {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: expected `{{` after `{}` (found `{}` on line {})",
            owner_line,
            keyword,
            brace_line.trim(),
            brace_line_no
        )));
    }

    *cursor += 1;
    Ok(())
}

fn compile_simple_statement(
    line: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let mut stmt = line.trim();
    if stmt.ends_with(';') {
        stmt = &stmt[..stmt.len() - 1];
        stmt = stmt.trim();
    }

    if let Some(rest) = stmt.strip_prefix("let ") {
        compile_let(rest, line_no, state, context)?;
        return Ok(());
    }

    // `yield value`: add to the values the generator function produces
    if let Some(rest) = stmt.strip_prefix("yield ") {
        compile_expr_str(rest.trim(), line_no, state, context)?;
        state.instructions.push(Instruction::Yield);
        return Ok(());
    }

    // `throw value`: unwind to the nearest `catch` (or abort with "Uncaught exception")
    if let Some(rest) = stmt.strip_prefix("throw ") {
        compile_expr_str(rest.trim(), line_no, state, context)?;
        state.instructions.push(Instruction::Raise);
        return Ok(());
    }

    // `global a, b`: assignments to these names inside this function write the top-level variable
    if let Some(rest) = stmt.strip_prefix("global ") {
        for n in rest.split(',') {
            let n = n.trim();
            if !is_valid_name(n) {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: invalid name `{}` in global declaration",
                    line_no, n
                )));
            }
            context.global_decls.insert(n.to_string());
        }
        return Ok(());
    }

    // `live name = expr` — reactive variable
    if let Some(rest) = stmt.strip_prefix("live ") {
        compile_live(rest, line_no, state, context)?;
        return Ok(());
    }

    // `believe name = value ± margin` — uncertain variable
    if let Some(rest) = stmt.strip_prefix("believe ") {
        compile_believe(rest, line_no, state, context)?;
        return Ok(());
    }

    // `kala "prompt" with x, y` or `kala "prompt"` — natural language as code
    if let Some(rest) = stmt.strip_prefix("kala ") {
        compile_kala(rest, line_no, state, context)?;
        return Ok(());
    }

    // v2.2: spawn statement (fire-and-forget) — e.g. `spawn worker()` or `spawn worker(a,b)`
    if let Some(body) = stmt.strip_prefix("spawn ") {
        emit_spawn_call(body.trim(), line_no, state, context)?;
        state.instructions.push(Instruction::Pop); // discard Future — fire and forget
        return Ok(());
    }

    if let Some(rest) = stmt
        .strip_prefix("return")
        .filter(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    {
        if !context.in_function {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: `return` is only valid inside a function",
                line_no
            )));
        }

        let expr = rest.trim();
        if !expr.is_empty() {
            compile_expr_str(expr, line_no, state, context)?;
        } else {
            // a bare `return` returns null (the caller always expects one value)
            state.instructions.push(Instruction::ConstNull);
        }

        // the returned value stays on the stack while the `finally` bodies of enclosing tries run
        emit_finally_unwind(state, context, 0)?;

        // Before returning, pop all runtime scopes active in this function
        for j in 0..context.runtime_scope_depth {
            emit_exit_scope(state, context.runtime_scope_depth, context.runtime_scope_depth - j);
        }

        state.instructions.push(Instruction::Ret);
        return Ok(());
    }

    if stmt == "break" {
        if context.loop_stack.is_empty() {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: `break` is only valid inside a loop",
                line_no
            )));
        }
        // leaving a `try ... finally` that sits inside this loop runs its `finally` body
        emit_finally_unwind(state, context, context.loop_stack.len())?;
        let loop_context = context.loop_stack.last_mut().expect("checked non-empty");

        // Pop runtime scopes pushed since the loop started
        for j in 0..(context.runtime_scope_depth - loop_context.scope_depth_at_start) {
            emit_exit_scope(state, context.runtime_scope_depth, context.runtime_scope_depth - j);
        }

        let jump_index = state.instructions.len();
        state.instructions.push(Instruction::Jump(usize::MAX));
        loop_context.break_jumps.push(jump_index);
        return Ok(());
    }

    if stmt == "continue" {
        if context.loop_stack.is_empty() {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: `continue` is only valid inside a loop",
                line_no
            )));
        }
        emit_finally_unwind(state, context, context.loop_stack.len())?;
        let loop_context = context.loop_stack.last().expect("checked non-empty");

        // Pop runtime scopes pushed since the loop started
        for j in 0..(context.runtime_scope_depth - loop_context.scope_depth_at_start) {
            emit_exit_scope(state, context.runtime_scope_depth, context.runtime_scope_depth - j);
        }

        state.instructions.push(Instruction::Jump(loop_context.loop_start));
        return Ok(());
    }

    // single-argument `print(x)`; several arguments go through the builtin like `println(a, b)`
    if let Some(inner) = extract_call_arg(stmt, "print").filter(|i| split_arguments(i).is_none_or(|a| a.len() <= 1)) {
        compile_expr_str(inner, line_no, state, context)?;
        state.instructions.push(Instruction::Print);
        return Ok(());
    }

    if parse_call_expr(stmt).is_some() || split_postfix_call(stmt).is_some() {
        compile_expr_str(stmt, line_no, state, context)?;
        finish_expression_statement(state, context);
        return Ok(());
    }

    // Method call statement: obj.method(args)  e.g.  f.to("out.csv"), arr.push(x)
    if parse_method_call_str(stmt).is_some() {
        compile_method_call_str(stmt, line_no, state, context)?;
        finish_expression_statement(state, context);
        return Ok(());
    }

    // dot-to-dot conversion syntax:  data.csv.to.data.kore  or  (data.csv).to.(data.kore)
    if let Some((src, dst)) = parse_dot_op_dot(stmt, "to") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_auto_convert".to_string(), 2));
        return Ok(());
    }
    // dot-compress syntax:  (file.txt).compress.(file.nvz)  or  file.txt.compress.file.nvz
    if let Some((src, dst)) = parse_dot_op_dot(stmt, "compress") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_compress".to_string(), 2));
        return Ok(());
    }
    // dot-decompress syntax:  (file.nvz).decompress.(file.txt)
    if let Some((src, dst)) = parse_dot_op_dot(stmt, "decompress") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_decompress".to_string(), 2));
        return Ok(());
    }

    if let Some((base, indices, rhs)) = parse_index_assignment_chain(stmt) {
        compile_chained_index_assign(&base, &indices, rhs, line_no, state, context)?;
        return Ok(());
    }

    // this.field = expr  or  obj.field = expr  — property assignment
    if let Some((obj_field, rhs)) = split_assignment(stmt) {
        if let Some(dot_pos) = obj_field.find('.') {
            let obj_part = obj_field[..dot_pos].trim();
            let field_part = obj_field[dot_pos + 1..].trim();
            if is_valid_name(field_part) && (obj_part == "this" || is_valid_name(obj_part)) {
                // Stack: index (field name), value — VM::IndexWrite loads object from named var.
                state
                    .instructions
                    .push(Instruction::ConstStr(field_part.to_string().into()));
                compile_expr_str(rhs, line_no, state, context)?;
                emit_index_write_named(obj_part, context, state);
                return Ok(());
            }
        }
    }

    if let Some((name, expr)) = split_assignment(stmt) {
        if !is_valid_name(name) {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: invalid assignment target `{}`",
                line_no, name
            )));
        }

        if let Some(&param_index) = context.params.get(name) {
            compile_expr_str(expr, line_no, state, context)?;
            state.instructions.push(param_st(state.param_slots, param_index));
            return Ok(());
        }

        // `s = s + "lit" + str(x)`: append to the string in place instead of copying it each time.
        if let Some(&slot) = context.slot_map.get(name) {
            if let Some(terms) = string_append_terms(name, expr) {
                for term in terms {
                    compile_expr_str(term, line_no, state, context)?;
                    state.instructions.push(Instruction::AppendSlot(slot));
                    state.instructions.push(Instruction::Add);
                    state.instructions.push(Instruction::StoreSlot(slot));
                }
                return Ok(());
            }
        }

        compile_expr_str(expr, line_no, state, context)?;
        // `__*` temps always use named storage (see other compile paths).
        if name.starts_with("__") {
            state.instructions.push(Instruction::Store(name.to_string()));
            return Ok(());
        }
        // `global x` in this function, or a top-level variable that functions read: named store.
        if context.global_decls.contains(name) || (!context.in_function && state.global_vars.contains(name)) {
            state.instructions.push(Instruction::Store(name.to_string()));
            return Ok(());
        }
        // Slot-backed locals (including top-level `i = 0` script vars): always StoreSlot so
        // they stay consistent with LoadSlot / LtSlotConst in conditions and expressions.
        if let Some(&slot) = context.slot_map.get(name) {
            state.instructions.push(Instruction::StoreSlot(slot));
            return Ok(());
        }
        if context.in_function && context.outer_vars.contains(name) {
            // Outer `let` global — named Store so nested scopes update the same binding.
            state.instructions.push(Instruction::Store(name.to_string()));
            return Ok(());
        }
        if !context.in_function && state.known_top_level_vars.contains(name) {
            // Top-level `let` — named Store (no slot entry for these names).
            state.instructions.push(Instruction::Store(name.to_string()));
            return Ok(());
        }
        let s = context.next_slot;
        context.next_slot = context.next_slot.saturating_add(1);
        context.slot_map.insert(name.to_string(), s);
        state.instructions.push(Instruction::StoreSlot(s));
        return Ok(());
    }

    // Fallback: try compiling as a bare expression.
    // If it's a valid expression, emit it. In a script, the last expression's
    // value stays on the stack as the "return value".
    if compile_expr_str(stmt, line_no, state, context).is_ok() {
        finish_expression_statement(state, context);
        return Ok(());
    }

    Err(VmError::parse_error_simple(format!(
        "Line {}: unsupported Killer subset statement `{}`",
        line_no, stmt
    )))
}

fn compile_let(
    rest: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let mut parts = rest.splitn(2, '=');
    let raw_name = parts.next().unwrap_or("").trim();
    // Strip type annotation: `x: Int` → `x`
    let name = raw_name.split(':').next().unwrap_or(raw_name).trim();
    let expr = parts.next().unwrap_or("").trim();

    if name.is_empty() || expr.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: let statement must be `let name = expression`",
            line_no
        )));
    }

    if !is_valid_name(name) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: invalid variable name `{}`",
            line_no, name
        )));
    }

    if context.params.contains_key(name) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: parameter `{}` cannot be redeclared with let",
            line_no, name
        )));
    }

    compile_expr_str(expr, line_no, state, context)?;
    // Inside a function: register in slot_map for consistent Load/StoreSlot usage.
    // Without this, `let` emits named Store but later assignments emit StoreSlot,
    // causing split-brain where while-loop conditions read stale named values.
    if context.in_function && context.closure.boxed.contains_key(name) {
        // a variable shared with closures: a fresh binding every time the `let` runs
        state.instructions.push(Instruction::StoreLocal(name.to_string()));
    } else if context.in_function {
        let slot = if let Some(&s) = context.slot_map.get(name) {
            s
        } else {
            let s = context.next_slot;
            context.slot_map.insert(name.to_string(), s);
            context.let_new.push(name.to_string());
            context.next_slot = s.saturating_add(1);
            s
        };
        state.instructions.push(Instruction::StoreSlot(slot));
    } else {
        state.instructions.push(Instruction::StoreLocal(name.to_string()));
        // Track top-level variable names so functions can reference them
        state.known_top_level_vars.insert(name.to_string());
    }
    Ok(())
}

/// Collect all Identifier names from an AST expression (for live-var dependency tracking).
fn collect_expr_identifiers(expr: &crate::ast::Expr) -> Vec<String> {
    let mut set = HashSet::new();
    collect_expr_vars(expr, &mut set);
    let mut ids: Vec<String> = set.into_iter().collect();
    ids.sort();
    ids
}

/// Compile `live name = expr` — reactive variable.
/// Emits the expr instructions, stores the result, and registers (deps, range) in live_vars.
fn compile_live(
    rest: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let mut parts = rest.splitn(2, '=');
    let raw_name = parts.next().unwrap_or("").trim();
    let name = raw_name.split(':').next().unwrap_or(raw_name).trim();
    let expr = parts.next().unwrap_or("").trim();

    if name.is_empty() || expr.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: live statement must be `live name = expression`",
            line_no
        )));
    }
    if !is_valid_name(name) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: invalid variable name `{}`",
            line_no, name
        )));
    }

    // Collect dependency names (identifiers in the expression)
    let deps: Vec<String> = extract_identifiers(expr).into_iter().filter(|id| id != name).collect();

    // Record where the recompute instructions start
    let instr_start = state.instructions.len();
    compile_expr_str(expr, line_no, state, context)?;
    let instr_count = state.instructions.len() - instr_start;

    // Register in live_vars map
    state
        .live_vars
        .insert(name.to_string(), (deps, instr_start, instr_count));

    // Emit RegisterLive so the VM knows at runtime
    state.instructions.push(Instruction::RegisterLive {
        name: name.to_string(),
        deps: extract_identifiers(expr).into_iter().filter(|id| id != name).collect(),
        instr_start,
        instr_count,
    });

    // Store the initial value
    state.instructions.push(Instruction::StoreLocal(name.to_string()));
    state.known_top_level_vars.insert(name.to_string());
    Ok(())
}

/// Compile `believe name = value ± margin` — uncertain value.
fn compile_believe(
    rest: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    let mut parts = rest.splitn(2, '=');
    let raw_name = parts.next().unwrap_or("").trim();
    let name = raw_name.split(':').next().unwrap_or(raw_name).trim();
    let rhs = parts.next().unwrap_or("").trim();

    if name.is_empty() || rhs.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: believe statement must be `believe name = value ± margin` or `believe name = confidence`",
            line_no
        )));
    }

    // Split on ± (U+00B1) if present
    if let Some(pm_pos) = rhs.find('\u{00B1}') {
        let value_str = rhs[..pm_pos].trim();
        let margin_str = rhs[pm_pos + '\u{00B1}'.len_utf8()..].trim();
        compile_expr_str(value_str, line_no, state, context)?;
        compile_expr_str(margin_str, line_no, state, context)?;
        state.instructions.push(Instruction::BuildUncertain);
    } else {
        // Single confidence value: `believe raining = 0.7`
        compile_expr_str(rhs, line_no, state, context)?;
        state.instructions.push(Instruction::ConstNum(0.0));
        state.instructions.push(Instruction::BuildUncertain);
    }

    state.instructions.push(Instruction::StoreLocal(name.to_string()));
    state.known_top_level_vars.insert(name.to_string());
    Ok(())
}

/// Compile `kala "prompt" with x, y` — natural language as code.
fn compile_kala(
    rest: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    // Split on " with " to separate prompt from variable list
    let (prompt_str, with_vars) = if let Some(with_pos) = rest.find(" with ") {
        let prompt_part = rest[..with_pos].trim();
        let vars_part = rest[with_pos + " with ".len()..].trim();
        let vars: Vec<String> = vars_part.split(',').map(|v| v.trim().to_string()).collect();
        (prompt_part.to_string(), vars)
    } else {
        (rest.trim().to_string(), vec![])
    };

    // Push variable values
    for var in &with_vars {
        compile_expr_str(var.trim(), line_no, state, context)?;
    }

    // Push the prompt string
    compile_expr_str(&prompt_str, line_no, state, context)?;

    // Emit KalaEval
    state.instructions.push(Instruction::KalaEval {
        with_count: with_vars.len(),
    });

    // Print the result
    state.instructions.push(Instruction::Print);
    Ok(())
}

/// Extract identifier names from an expression string (simple heuristic).
fn extract_identifiers(expr: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut word = String::new();
    for ch in expr.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            word.push(ch);
        } else {
            if !word.is_empty() {
                let w = word.clone();
                word.clear();
                // Skip pure numbers and keywords
                if w.chars().next().map(|c| c.is_alphabetic() || c == '_').unwrap_or(false) {
                    let skip = matches!(
                        w.as_str(),
                        "let" | "fn" | "if" | "else" | "while" | "for" | "true" | "false" | "null" | "return"
                    );
                    if !skip {
                        ids.push(w);
                    }
                }
            }
        }
    }
    if !word.is_empty()
        && word
            .chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_')
            .unwrap_or(false)
    {
        let skip = matches!(
            word.as_str(),
            "let" | "fn" | "if" | "else" | "while" | "for" | "true" | "false" | "null" | "return"
        );
        if !skip {
            ids.push(word);
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Rewrite the single-quoted string literals of an expression as double-quoted ones.
fn single_quoted_to_double(expr: &str) -> String {
    if !expr.contains('\'') {
        return expr.to_string();
    }
    let mut out = String::with_capacity(expr.len() + 2);
    let mut chars = expr.chars();
    let mut in_double = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_double = !in_double;
                out.push(c);
            }
            '\\' if in_double => {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '\'' if !in_double => {
                out.push('"');
                while let Some(d) = chars.next() {
                    match d {
                        '\'' => break,
                        '\\' => match chars.next() {
                            Some('\'') => out.push('\''),
                            Some(next) => {
                                out.push('\\');
                                out.push(next);
                            }
                            None => out.push('\\'),
                        },
                        '"' => out.push_str("\\\""),
                        other => out.push(other),
                    }
                }
                out.push('"');
            }
            other => out.push(other),
        }
    }
    out
}

/// Compile a K-string interpolation: the raw content between `K"..."` or `k"..."`.
/// Segments like "Hello {name}" compile to  ConstStr("Hello ") + Load(name) + Add + ...
fn compile_kstring(
    inner: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    // Parse into alternating literal / expression segments
    let mut segments: Vec<(bool, String)> = Vec::new(); // (is_expr, text)
    let mut buf = String::new();
    let mut in_expr = false;
    let mut brace_depth = 0usize;

    let mut chars_iter = inner.chars().peekable();
    while let Some(ch) = chars_iter.next() {
        if !in_expr {
            if ch == '\\' {
                // escapes in the literal text: \n \t \r \\ \" \' (anything else is kept as written)
                match chars_iter.peek().copied() {
                    Some('n') => {
                        buf.push('\n');
                        chars_iter.next();
                    }
                    Some('t') => {
                        buf.push('\t');
                        chars_iter.next();
                    }
                    Some('r') => {
                        buf.push('\r');
                        chars_iter.next();
                    }
                    Some(c @ ('\\' | '"' | '\'')) => {
                        buf.push(c);
                        chars_iter.next();
                    }
                    _ => buf.push('\\'),
                }
            } else if ch == '{' && chars_iter.peek() == Some(&'{') {
                // `{{` is a literal brace
                buf.push('{');
                chars_iter.next();
            } else if ch == '}' && chars_iter.peek() == Some(&'}') {
                buf.push('}');
                chars_iter.next();
            } else if ch == '{' {
                if !buf.is_empty() {
                    segments.push((false, buf.clone()));
                    buf.clear();
                }
                in_expr = true;
                brace_depth = 1;
            } else {
                buf.push(ch);
            }
        } else {
            if ch == '{' {
                brace_depth += 1;
                buf.push(ch);
            } else if ch == '}' {
                brace_depth -= 1;
                if brace_depth == 0 {
                    segments.push((true, buf.clone()));
                    buf.clear();
                    in_expr = false;
                } else {
                    buf.push(ch);
                }
            } else {
                buf.push(ch);
            }
        }
    }
    if !buf.is_empty() {
        segments.push((false, buf));
    }

    if segments.is_empty() {
        state.instructions.push(Instruction::ConstStr(String::new().into()));
        return Ok(());
    }

    // Emit each segment then join with Add (string concat)
    let mut first = true;
    for (is_expr, text) in &segments {
        if *is_expr {
            // Wrap in str() so numbers/bools convert cleanly. The text sits inside a double-quoted
            // literal, so strings in it are usually single-quoted: `f"{d['k']}"`.
            let call_expr = format!("str({})", single_quoted_to_double(text.trim()));
            compile_expr_str(&call_expr, line_no, state, context)?;
        } else {
            state.instructions.push(Instruction::ConstStr(text.clone().into()));
        }
        if !first {
            state.instructions.push(Instruction::Add);
        }
        first = false;
    }
    Ok(())
}

/// `expr` as one complete double-quoted literal, its closing quote being the last character: the text with
/// `\n \t \r \\ \"` decoded (any other escape is kept as written). `None` for anything else, including an
/// unterminated literal or one followed by more text (`"a" + b`).
///
/// Works with `str::find` (memchr) between escapes instead of character by character, and never re-scans: the
/// next quote is searched again only after an escaped quote, the next backslash only up to that quote.
fn plain_string_literal(expr: &str) -> Option<String> {
    if !expr.starts_with('"') {
        return None;
    }
    let mut i = 1; // always a character boundary
    let mut quote: Option<usize> = None; // next `"` at or after `i`, once known
    let close = loop {
        let q = match quote {
            Some(q) if q >= i => q,
            _ => {
                let q = i + expr.get(i..)?.find('"')?;
                quote = Some(q);
                q
            }
        };
        match expr[i..q].find('\\') {
            None => break q,
            Some(k) => {
                // skip the backslash and the character it escapes
                let k = i + k;
                let escaped = expr[k + 1..].chars().next()?;
                i = k + 1 + escaped.len_utf8();
            }
        }
    };
    if close != expr.len() - 1 {
        return None;
    }
    let inner = &expr[1..close];
    if !inner.contains('\\') {
        return Some(inner.to_string());
    }
    let mut out = String::with_capacity(inner.len());
    let mut rest = inner;
    while let Some(k) = rest.find('\\') {
        out.push_str(&rest[..k]);
        let mut it = rest[k + 1..].chars();
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
        rest = it.as_str();
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod plain_string_literal_tests {
    use super::plain_string_literal;

    /// The character-by-character scan `compile_expr_str` used before (kept as the reference).
    fn reference(expr: &str) -> Option<String> {
        if !expr.starts_with('"') {
            return None;
        }
        let inner_chars: Vec<char> = expr.chars().collect();
        let mut end_pos = None;
        let mut i = 1;
        while i < inner_chars.len() {
            if inner_chars[i] == '\\' {
                i += 2;
            } else if inner_chars[i] == '"' {
                end_pos = Some(i);
                break;
            } else {
                i += 1;
            }
        }
        let pos = end_pos?;
        if pos != inner_chars.len() - 1 {
            return None;
        }
        let stripped: String = inner_chars[1..pos].iter().collect();
        let mut processed = String::with_capacity(stripped.len());
        let mut chars = stripped.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => processed.push('\n'),
                    Some('t') => processed.push('\t'),
                    Some('r') => processed.push('\r'),
                    Some('\\') => processed.push('\\'),
                    Some('"') => processed.push('"'),
                    Some(other) => {
                        processed.push('\\');
                        processed.push(other);
                    }
                    None => processed.push('\\'),
                }
            } else {
                processed.push(ch);
            }
        }
        Some(processed)
    }

    #[test]
    fn matches_the_character_scan_on_random_text() {
        let alphabet = [
            '"', '\\', 'n', 't', 'r', 'x', ' ', '+', '?', ':', '{', '}', '(', '@', 'é', '→', '\n',
        ];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..20000 {
            let len = (next() % 24) as usize;
            let mut text = String::from("\"");
            text.extend((0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]));
            if round % 2 == 0 {
                text.push('"');
            }
            assert_eq!(plain_string_literal(&text), reference(&text), "{text:?}");
        }
        for text in [
            "",
            "\"",
            "\"\"",
            "\"\\\"",
            "\"\\\"\"",
            "\"a\" + \"b\"",
            "x\"a\"",
            "\"é\\é\"",
            "\"a\\",
        ] {
            assert_eq!(plain_string_literal(text), reference(text), "{text:?}");
        }
    }
}

fn compile_expr_str(
    expr: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    let _depth = crate::limits::ExprDepth::enter(line_no)?;
    let expr = expr.trim();

    // One complete `"..."` literal: none of the operator splits below can apply (they only look outside
    // strings), so take it before they each re-scan the text (a multi-megabyte literal took seconds).
    if let Some(text) = plain_string_literal(expr) {
        state.instructions.push(Instruction::ConstStr(text.into()));
        return Ok(());
    }

    // `x@-1` or `x@1` — time-travel: load historical value; check FIRST before binary split
    if let Some(at_pos) = expr.find('@') {
        let var_name = expr[..at_pos].trim();
        let offset_str = expr[at_pos + 1..].trim();
        if is_valid_name(var_name) {
            if let Ok(offset) = offset_str.parse::<i64>() {
                state.instructions.push(Instruction::LoadHistory {
                    name: var_name.to_string(),
                    offset,
                });
                return Ok(());
            }
        }
    }

    // Tuple literal `(1, 2, 3)` is an array
    if let Some(elements) = crate::exprsplit::tuple_elements(expr) {
        for element in &elements {
            compile_expr_str(element, line_no, state, context)?;
        }
        state.instructions.push(Instruction::BuildArray(elements.len()));
        return Ok(());
    }

    // Parenthesized grouping: (inner) — strip outer parens and recurse
    if expr.starts_with('(') && expr.ends_with(')') {
        // Verify the opening ( at position 0 matches the closing ) at the last position.
        // The depth must never reach 0 before the final character; if it does, the
        // opening `(` closes early (e.g. `(a)*(b)`) and this is NOT a simple grouping.
        let mut depth = 0i32;
        let mut valid = true;
        let in_string = crate::exprsplit::string_mask(expr);
        for (i, ch) in expr.char_indices() {
            if in_string[i] {
                continue;
            }
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i < expr.len() - 1 {
                        valid = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if valid && depth == 0 {
            return compile_expr_str(&expr[1..expr.len() - 1], line_no, state, context);
        }
    }

    // Ternary `c ? a : b` / `a if c else b`: the lowest-precedence operator
    if let Some((cond, then_branch, else_branch)) =
        crate::exprsplit::split_ternary(expr).or_else(|| crate::exprsplit::split_python_conditional(expr))
    {
        compile_expr_str(cond, line_no, state, context)?;
        let to_else = state.instructions.len();
        state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
        compile_expr_str(then_branch, line_no, state, context)?;
        let to_end = state.instructions.len();
        state.instructions.push(Instruction::Jump(usize::MAX));
        let else_start = state.instructions.len();
        state.instructions[to_else] = Instruction::JumpIfFalse(else_start);
        compile_expr_str(else_branch, line_no, state, context)?;
        let end = state.instructions.len();
        state.instructions[to_end] = Instruction::Jump(end);
        return Ok(());
    }

    // Binary operators, lowest precedence first. They are split before any primary-expression
    // parsing so that `1 + c.n` is `1 + (c.n)` and not a member access on `1 + c`.
    if compile_binary_operators(expr, line_no, state, context)? {
        return Ok(());
    }

    // Unary minus: -expr  (e.g. -42, -n, -(a+b)).
    // It binds tighter than every binary operator except `**` (`-2 ** 2` is `-(2 ** 2)`), so it is
    // only unary here when no logical, comparison, additive or multiplicative operator splits the
    // expression; otherwise `-1 + 5` would be parsed as `-(1 + 5)`.
    if let Some(rest) = expr.strip_prefix('-') {
        let rest = rest.trim();
        let splits_looser = split_logical(expr).is_some()
            || split_comparison(expr).is_some()
            || matches!(split_binary(expr), Some((_, op, _)) if op != "**");
        if !rest.is_empty() && !splits_looser {
            // Push 0, compile rest, emit Sub (0 - rest = negation)
            state.instructions.push(Instruction::ConstNum(0.0));
            compile_expr_str(rest, line_no, state, context)?;
            state.instructions.push(Instruction::Sub);
            return Ok(());
        }
    }

    // Bitwise NOT `~x`
    if let Some(rest) = expr.strip_prefix('~') {
        let rest = rest.trim();
        if !rest.is_empty() {
            compile_expr_str(rest, line_no, state, context)?;
            state
                .instructions
                .push(Instruction::CallBuiltin("bit_not".to_string(), 1));
            return Ok(());
        }
    }

    // v2.2: await expr → resolves a Future (AwaitTask opcode)
    if let Some(body) = expr.strip_prefix("await ") {
        compile_expr_str(body.trim(), line_no, state, context)?;
        state.instructions.push(Instruction::AwaitTask);
        return Ok(());
    }

    // Unary logical NOT: !expr  (e.g. !ready, !contains(arr, x)).
    // `!` binds tighter than && and ||, so `!a && b` is `(!a) && b`: when the whole expression has a
    // top-level logical operator, leave it to the logical split below, which reaches `!a` as an operand.
    if let Some(rest) = expr.strip_prefix('!') {
        let rest = rest.trim();
        if !rest.is_empty() && split_logical(expr).is_none() {
            compile_expr_str(rest, line_no, state, context)?;
            state.instructions.push(Instruction::Not);
            return Ok(());
        }
    }
    // `not expr` (Python spelling): lower than comparisons, higher than && and ||
    if split_logical(expr).is_none() {
        if let Some(rest) = expr.strip_prefix("not ") {
            let rest = rest.trim();
            if !rest.is_empty() {
                compile_expr_str(rest, line_no, state, context)?;
                state.instructions.push(Instruction::Not);
                return Ok(());
            }
        }
    }

    // v2.2: spawn expr — true OS-thread parallel execution (SpawnCall opcode)
    if let Some(body) = expr.strip_prefix("spawn ") {
        emit_spawn_call(body.trim(), line_no, state, context)?;
        return Ok(());
    }

    // Dict / set comprehension: `{k: v for x in xs if c}` / `{x for x in xs}`
    if expr.starts_with('{') && expr.ends_with('}') && expr.len() >= 2 {
        let inner = expr[1..expr.len() - 1].trim();
        if let Some(for_at) = find_top_level_op(inner, " for ") {
            let element = inner[..for_at].trim();
            let tail = &inner[for_at..];
            let pair = crate::exprsplit::top_level_mask(element)
                .iter()
                .enumerate()
                .find(|(i, top)| **top && element.as_bytes()[*i] == b':')
                .map(|(i, _)| i);
            let rewritten = match pair {
                Some(colon) => format!(
                    "dict_from_pairs([[{}, {}]{}])",
                    element[..colon].trim(),
                    element[colon + 1..].trim(),
                    tail
                ),
                None => format!("set([{}{}])", element, tail),
            };
            return compile_expr_str(&rewritten, line_no, state, context);
        }
    }

    // `{...a, "k": 1, ...b}` merges dicts left to right (a later key wins); `{1, 2, 3}` (no colons at all)
    // is a set
    if expr.starts_with('{') && expr.ends_with('}') && expr.len() >= 2 {
        let inner = expr[1..expr.len() - 1].trim();
        if let Some(parts) = split_arguments(inner) {
            if parts.iter().any(|p| p.trim_start().starts_with("...")) {
                let mut text = String::from("dict_merge({}");
                let mut run: Vec<String> = Vec::new();
                for part in &parts {
                    let p = part.trim();
                    if let Some(rest) = p.strip_prefix("...") {
                        if !run.is_empty() {
                            text.push_str(&format!(", {{{}}}", run.join(", ")));
                            run.clear();
                        }
                        text.push_str(&format!(", {}", rest.trim()));
                    } else {
                        run.push(p.to_string());
                    }
                }
                if !run.is_empty() {
                    text.push_str(&format!(", {{{}}}", run.join(", ")));
                }
                text.push(')');
                return compile_expr_str(&text, line_no, state, context);
            }
            if !parts.is_empty() && parts.iter().all(|p| find_top_level_colon(p).is_none()) {
                let text = format!(
                    "set_from_array([{}])",
                    parts.iter().map(|p| p.trim()).collect::<Vec<_>>().join(", ")
                );
                return compile_expr_str(&text, line_no, state, context);
            }
        }
    }

    // Dict literal: {} or { k: v, ... } (keys/values compiled like AST Expr::Dict)
    if expr.starts_with('{') && expr.ends_with('}') && expr.len() >= 2 {
        let inner = expr[1..expr.len() - 1].trim();
        if let Some(entries) = split_dict_literal_entries(inner) {
            for (key_src, val_src) in &entries {
                // Unquoted identifier keys: {name: "Alice"} means {"name": "Alice"}
                let k = key_src.trim();
                if !k.is_empty()
                    && k.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                    && k.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    state.instructions.push(Instruction::ConstStr(k.into()));
                } else {
                    compile_expr_str(key_src, line_no, state, context)?;
                }
                compile_expr_str(val_src, line_no, state, context)?;
            }
            state.instructions.push(Instruction::BuildDict(entries.len()));
            return Ok(());
        }
    }

    // K-string: K"..." or k"..." — text with {var} interpolation
    let k_inner = expr
        .strip_prefix("K\"")
        .or_else(|| expr.strip_prefix("k\""))
        .and_then(|s| s.strip_suffix('"'));
    if let Some(inner) = k_inner {
        return compile_kstring(inner, line_no, state, context);
    }

    if let Some(text) = plain_string_literal(expr) {
        state.instructions.push(Instruction::ConstStr(text.into()));
        return Ok(());
    }

    let lower = expr.to_ascii_lowercase();
    if lower == "true" {
        state.instructions.push(Instruction::ConstBool(true));
        return Ok(());
    }
    if lower == "false" {
        state.instructions.push(Instruction::ConstBool(false));
        return Ok(());
    }
    if lower == "null" || lower == "nil" || lower == "none" {
        state.instructions.push(Instruction::ConstNull);
        return Ok(());
    }

    if let Some(n) = crate::exprsplit::parse_number_literal(expr) {
        state.instructions.push(Instruction::ConstNum(n));
        return Ok(());
    }

    // `123n` / `0xFFn`: arbitrary-precision integer literal
    if let Some(text) = crate::bigint_ops::literal_text(expr) {
        state.instructions.push(Instruction::ConstBigInt(text.to_string()));
        return Ok(());
    }

    // `new ClassName(args)` — object instantiation
    if let Some(rest) = expr.strip_prefix("new ") {
        let rest = rest.trim();
        if let Some((class_name, args)) = parse_call_expr(rest) {
            for arg in &args {
                compile_expr_str(arg, line_no, state, context)?;
            }
            state.instructions.push(Instruction::NewObjectN(class_name, args.len()));
            return Ok(());
        }
    }

    // `this` keyword — load current object instance
    if expr == "this" {
        state.instructions.push(Instruction::Load("this".to_string()));
        return Ok(());
    }

    // `this.field` — property access on this
    if let Some(field) = expr.strip_prefix("this.") {
        let field = field.trim();
        if is_valid_name(field) {
            state.instructions.push(Instruction::Load("this".to_string()));
            state.instructions.push(Instruction::GetField(field.to_string()));
            state.instructions.push(Instruction::CallMethodDynamic {
                method_name: field.to_string(),
                arg_count: 0,
            });
            return Ok(());
        }
    }

    // `obj?.rest` — optional chaining: null when `obj` is null, else `obj.rest`. The chain is split
    // at its first `?.` and the remainder (which may contain further `?.`) is compiled against a
    // hidden temporary holding `obj`, so `a?.b?.c` and `a?.b.c` short-circuit left to right.
    if let Some(qmark_pos) = find_top_level_op(expr, "?.") {
        let obj_part = expr[..qmark_pos].trim();
        let rest = expr[qmark_pos + 2..].trim();
        if !obj_part.is_empty() && !rest.is_empty() {
            compile_expr_str(obj_part, line_no, state, context)?;
            let temps_base = state.lc_temps;
            let slot = context.next_slot.saturating_add(state.lc_temps);
            state.lc_temps += 1;
            state.instructions.push(Instruction::StoreSlot(slot));
            state.instructions.push(Instruction::LoadSlot(slot));
            state.instructions.push(Instruction::ConstNull);
            state.instructions.push(Instruction::Eq);
            let to_access = state.instructions.len();
            state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
            state.instructions.push(Instruction::ConstNull);
            let to_end = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX));
            state.instructions[to_access] = Instruction::JumpIfFalse(state.instructions.len());
            let temp_name = format!("__oc{}", slot);
            let mut scope = shadowed_context(context, &[]);
            scope.slot_map.insert(temp_name.clone(), slot);
            scope.current_function_name = context.current_function_name.clone();
            let access = compile_expr_str(&format!("{}.{}", temp_name, rest), line_no, state, &scope);
            state.lc_temps = temps_base;
            access?;
            state.instructions[to_end] = Instruction::Jump(state.instructions.len());
            return Ok(());
        }
    }

    // `obj.method(args)` — method call or `obj.field` — property access
    if let Some((receiver, method_name, args)) = parse_dot_call_expr(expr) {
        // `super.method(args)` (rewritten to `__super_<Parent>.method(args)` inside a subclass)
        if let Some(parent) = receiver.strip_prefix("__super_") {
            state.instructions.push(Instruction::Load("this".to_string()));
            for arg in &args {
                compile_expr_str(arg, line_no, state, context)?;
            }
            state.instructions.push(Instruction::CallSuper {
                class: parent.to_string(),
                method_name: method_name.to_string(),
                arg_count: args.len(),
            });
            return Ok(());
        }
        // `ClassName.staticMethod(args)`: a direct call (the class or one of its parents declares it)
        if is_valid_name(receiver) && !context.slot_map.contains_key(receiver) && !context.params.contains_key(receiver)
        {
            let mut class = Some(receiver.to_string());
            let mut hops = 0;
            while let Some(c) = class {
                if let Some(&(start, _)) = state.static_methods.get(&(c.clone(), method_name.to_string())) {
                    for arg in &args {
                        compile_expr_str(arg, line_no, state, context)?;
                    }
                    state.instructions.push(Instruction::Call {
                        target: start,
                        arg_count: args.len(),
                    });
                    return Ok(());
                }
                hops += 1;
                class = state.class_defs.get(&c).and_then(|(p, _)| p.clone());
                if hops > 64 {
                    break;
                }
            }
        }
        // Compile the receiver (the object)
        compile_expr_str(receiver, line_no, state, context)?;
        // Compile arguments
        for arg in &args {
            compile_expr_str(arg, line_no, state, context)?;
        }
        // `obj.name` without parentheses is a property read: try the field fast path first.
        let after_receiver = expr.trim().get(receiver.len()..).unwrap_or("");
        if args.is_empty() && !after_receiver.contains('(') {
            state.instructions.push(Instruction::GetField(method_name.to_string()));
        }
        state.instructions.push(Instruction::CallMethodDynamic {
            method_name: method_name.to_string(),
            arg_count: args.len(),
        });
        return Ok(());
    }

    if let Some((name, args)) = parse_call_expr(expr) {
        let args = reorder_keyword_args(&name, args, state, line_no)?;
        // async_spawn(f, a, b): run a function value on its own thread; async_await(h) waits for it.
        // (a non-function first argument just becomes an already-resolved future)
        if name == "async_spawn" && !args.is_empty() && !state.functions.contains_key(&name) {
            for a in &args {
                compile_expr_str(a, line_no, state, context)?;
            }
            state.instructions.push(Instruction::SpawnCall {
                arg_count: args.len() - 1,
            });
            return Ok(());
        }
        if name == "async_await" && args.len() == 1 && !state.functions.contains_key(&name) {
            compile_expr_str(&args[0], line_no, state, context)?;
            state.instructions.push(Instruction::AwaitTask);
            return Ok(());
        }
        // `f(x)` where `f` is a variable (parameter, local, or global) holding a function value:
        // push the callee, then the arguments, then call dynamically. A variable shadows a function.
        let callee_is_variable = context.params.contains_key(&name)
            || context.slot_map.contains_key(&name)
            || context.global_decls.contains(&name)
            || state.global_vars.contains(&name)
            || state.decorated.contains(&name)
            || state.named_locals.contains(&name)
            || (context.in_function && context.outer_vars.contains(&name));
        if callee_is_variable {
            compile_expr_str(&name, line_no, state, context)?;
            for arg in &args {
                compile_expr_str(arg, line_no, state, context)?;
            }
            state
                .instructions
                .push(Instruction::CallDynamic { arg_count: args.len() });
            return Ok(());
        }
        for arg in &args {
            compile_expr_str(arg, line_no, state, context)?;
        }

        if let Some(meta) = lookup_scoped_function(state, &name) {
            state.instructions.push(Instruction::Call {
                target: meta.start,
                arg_count: args.len(),
            });
        } else {
            let call_index = state.instructions.len();
            state.instructions.push(Instruction::Call {
                target: usize::MAX,
                arg_count: args.len(),
            });
            state.pending_calls.push(PendingCall {
                instruction_index: call_index,
                function_name: name,
                arg_count: args.len(),
                line_no,
            });
        }
        return Ok(());
    }

    // `callee(args)` where the callee is itself an expression: `fs[1](x)`, `d["k"](x)`, `make()(x)`
    if let Some((callee, args)) = split_postfix_call(expr) {
        compile_expr_str(callee, line_no, state, context)?;
        for arg in &args {
            compile_expr_str(arg, line_no, state, context)?;
        }
        state
            .instructions
            .push(Instruction::CallDynamic { arg_count: args.len() });
        return Ok(());
    }

    if let Some((left, op, right)) = split_logical(expr) {
        compile_short_circuit(op, state, |st, rhs| {
            compile_expr_str(if rhs { right } else { left }, line_no, st, context)
        })?;
        return Ok(());
    }

    if let Some((left, op, right)) = split_comparison(expr) {
        compile_expr_str(left, line_no, state, context)?;
        compile_expr_str(right, line_no, state, context)?;
        match op {
            "==" => state.instructions.push(Instruction::Eq),
            "!=" => state.instructions.push(Instruction::Ne),
            ">=" => state.instructions.push(Instruction::Ge),
            "<=" => state.instructions.push(Instruction::Le),
            ">" => state.instructions.push(Instruction::Gt),
            "<" => state.instructions.push(Instruction::Lt),
            _ => {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: unsupported comparison operator `{}`",
                    line_no, op
                )))
            }
        }
        return Ok(());
    }

    if let Some((left, op, right)) = split_binary(expr) {
        compile_expr_str(left, line_no, state, context)?;
        compile_expr_str(right, line_no, state, context)?;
        match op {
            "+" => state.instructions.push(Instruction::Add),
            "-" => state.instructions.push(Instruction::Sub),
            "*" => state.instructions.push(Instruction::Mul),
            "//" => state.instructions.push(Instruction::IntDiv),
            "/" => state.instructions.push(Instruction::Div),
            "%" => state.instructions.push(Instruction::Mod),
            "**" => state.instructions.push(Instruction::CallBuiltin("pow".to_string(), 2)),
            _ => {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: unsupported operator `{}`",
                    line_no, op
                )))
            }
        }
        return Ok(());
    }

    if let Some(&param_index) = context.params.get(expr) {
        state.instructions.push(param_ld(state.param_slots, param_index));
        return Ok(());
    }

    if is_valid_name(expr) {
        // The three-valued constants are plain names (`c = T_ZERO`), as the docs say.
        // A variable that shadows one of them still wins.
        let trit = match expr {
            "T_POS" => Some(1),
            "T_ZERO" => Some(0),
            "T_NEG" => Some(-1),
            _ => None,
        };
        if let Some(v) = trit {
            if !context.slot_map.contains_key(expr) && !context.params.contains_key(expr) {
                state.instructions.push(Instruction::ConstTrit(v));
                return Ok(());
            }
        }
        // PERF: emit slot load for known locals, fallback to named load otherwise
        if let Some(&slot) = context.slot_map.get(expr) {
            state.instructions.push(Instruction::LoadSlot(slot));
        } else if (builtin_value_arity(expr).is_some() || is_registered_builtin(expr))
            && !context.outer_vars.contains(expr)
            && !state.known_top_level_vars.contains(expr)
            && !state.functions.contains_key(expr)
        {
            // a bare builtin name (`f = print`, `map(xs, str)`): a variable of that name wins at run
            // time, otherwise the builtin is wrapped in a callable function value
            emit_builtin_value(expr, state);
        } else {
            state.instructions.push(Instruction::Load(expr.to_string()));
        }
        return Ok(());
    }

    // Array literal or list comprehension: [] / [elem...] / [expr for var in iter if cond]
    if expr.starts_with('[') && expr.ends_with(']') {
        let inner = expr[1..expr.len() - 1].trim();
        if inner.is_empty() {
            state.instructions.push(Instruction::BuildArray(0));
            return Ok(());
        }
        // List comprehension: detect "expr for var in iterable [if cond]" at top level
        if let Some((element, clauses)) = parse_comprehension_clauses(inner) {
            compile_list_comprehension(&element, &clauses, line_no, state, context)?;
            return Ok(());
        }
        if let Some(elems) = split_arguments(inner) {
            // `[...a, 3, ...b]`: each spread is a list that is concatenated, the plain items are grouped
            if elems.iter().any(|e| e.trim_start().starts_with("...")) {
                let mut text = String::from("([]");
                let mut run: Vec<String> = Vec::new();
                for elem in &elems {
                    let e = elem.trim();
                    if let Some(rest) = e.strip_prefix("...") {
                        if !run.is_empty() {
                            text.push_str(&format!(" + [{}]", run.join(", ")));
                            run.clear();
                        }
                        text.push_str(&format!(" + ({})", rest.trim()));
                    } else {
                        run.push(e.to_string());
                    }
                }
                if !run.is_empty() {
                    text.push_str(&format!(" + [{}]", run.join(", ")));
                }
                text.push(')');
                return compile_expr_str(&text, line_no, state, context);
            }
            for elem in &elems {
                compile_expr_str(elem.trim(), line_no, state, context)?;
            }
            state.instructions.push(Instruction::BuildArray(elems.len()));
            return Ok(());
        }
    }

    // Indexing: receiver[index_expr] — receiver is any expression (arr[i], (a+b)[0], foo()[1], d["k"])
    if let Some((recv, index_part)) = split_trailing_index_expr(expr) {
        // Slice `x[a:b]`, `x[:b]`, `x[a:]`, `x[:]` -> slice(x, a, b); a missing bound is null.
        // (a top-level `:` inside a ternary `x[c ? 1 : 2]` is not a slice)
        if crate::exprsplit::split_ternary(index_part).is_none() {
            let mask = crate::exprsplit::top_level_mask(index_part);
            if let Some(colon) = index_part.bytes().enumerate().position(|(i, b)| b == b':' && mask[i]) {
                let (lo, hi) = (index_part[..colon].trim(), index_part[colon + 1..].trim());
                compile_expr_str(recv, line_no, state, context)?;
                for bound in [lo, hi] {
                    if bound.is_empty() {
                        state.instructions.push(Instruction::ConstNull);
                    } else {
                        compile_expr_str(bound, line_no, state, context)?;
                    }
                }
                state
                    .instructions
                    .push(Instruction::CallBuiltin("slice".to_string(), 3));
                return Ok(());
            }
        }
        compile_expr_str(recv, line_no, state, context)?;
        compile_expr_str(index_part, line_no, state, context)?;
        state.instructions.push(Instruction::IndexRead);
        return Ok(());
    }

    // dot-to-dot conversion: data.csv.to.data.kore  or  (data.csv).to.(data.kore)
    if let Some((src, dst)) = parse_dot_op_dot(expr, "to") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_auto_convert".to_string(), 2));
        return Ok(());
    }
    if let Some((src, dst)) = parse_dot_op_dot(expr, "compress") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_compress".to_string(), 2));
        return Ok(());
    }
    if let Some((src, dst)) = parse_dot_op_dot(expr, "decompress") {
        state.instructions.push(Instruction::ConstStr(src.into()));
        state.instructions.push(Instruction::ConstStr(dst.into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("nova_decompress".to_string(), 2));
        return Ok(());
    }

    // Method call: obj.method(args) — e.g. n.to_string(), lst.push(x)
    if parse_method_call_str(expr).is_some() {
        return compile_method_call_str(expr, line_no, state, context);
    }

    Err(VmError::parse_error_simple(format!(
        "Line {}: unsupported expression `{}`",
        line_no, expr
    )))
}

/// Parse the  data.csv.to.data.kore  and  (data.csv).to.(data.kore)  conversion syntax.
/// Also handles .compress. and .decompress. with the same pattern.
/// Returns (src_path, dst_path) if the expression matches; None otherwise.
fn parse_dot_op_dot(expr: &str, op: &str) -> Option<(String, String)> {
    let expr = expr.trim();
    let sep = format!(".{}.", op); // e.g.  ".to."  ".compress."  ".decompress."

    // Parenthesized form: (src).OP.(dst)  or  (src).OP.dst
    if expr.starts_with('(') {
        let close_src = expr.find(')')?;
        let src = expr[1..close_src].trim().to_string();
        if src.is_empty() {
            return None;
        }
        let rest = expr[close_src + 1..].trim();
        let rest = rest.strip_prefix(sep.as_str())?;
        let dst = rest.trim();
        let dst = if dst.starts_with('(') && dst.ends_with(')') {
            dst[1..dst.len() - 1].trim()
        } else {
            dst
        };
        if dst.is_empty() {
            return None;
        }
        return Some((src, dst.to_string()));
    }

    // Bare form: src.OP.dst  — both sides must look like file paths (contain a dot)
    // Guard: do NOT match  f.to("...")  — that has '(' right after the op
    if let Some(pos) = expr.find(sep.as_str()) {
        let src = expr[..pos].trim();
        let dst = expr[pos + sep.len()..].trim();
        if !src.is_empty() && src.contains('.') && !dst.is_empty() && dst.contains('.') {
            return Some((src.to_string(), dst.to_string()));
        }
    }

    None
}

// Kept for backwards compatibility — delegates to the generic form
#[allow(dead_code)]
fn parse_dot_to_dot(expr: &str) -> Option<(String, String)> {
    parse_dot_op_dot(expr, "to")
}

fn split_binary(expr: &str) -> Option<(&str, &str, &str)> {
    // Left-associative + − * / %: split on the rightmost operator at each precedence level
    // (weakest binding first). `**` is handled last: we split at the first top-level `**`,
    // so chains like `a**b**c` compile as `pow(a, pow(b, c))` (Python-style right-assoc).
    if let Some((index, op)) = find_top_level_add_sub_rightmost(expr) {
        let left = expr[..index].trim();
        let right = expr[index + 1..].trim();
        if !left.is_empty() && !right.is_empty() {
            let op_s = if op == b'+' { "+" } else { "-" };
            return Some((left, op_s, right));
        }
    }
    // Multiplicative level: *, /, %, and // (integer division).
    // find_top_level_mul_div_mod_rightmost skips '//' so single-char ops don't
    // collide with the two-char integer-division operator.
    {
        let single = find_top_level_mul_div_mod_rightmost(expr);
        let intdiv = find_top_level_intdiv_rightmost(expr);
        // Pick whichever is rightmost (both are at the same precedence)
        let pick: Option<(usize, &str, usize)> = match (single, intdiv) {
            (Some(a), Some(b)) => {
                if b >= a {
                    Some((b, "//", 2))
                } else {
                    let op = match expr.as_bytes()[a] {
                        b'*' => "*",
                        b'/' => "/",
                        b'%' => "%",
                        _ => return None,
                    };
                    Some((a, op, 1))
                }
            }
            (Some(a), None) => {
                let op = match expr.as_bytes()[a] {
                    b'*' => "*",
                    b'/' => "/",
                    b'%' => "%",
                    _ => return None,
                };
                Some((a, op, 1))
            }
            (None, Some(b)) => Some((b, "//", 2)),
            (None, None) => None,
        };
        if let Some((index, op, op_len)) = pick {
            let left = expr[..index].trim();
            let right = expr[index + op_len..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, op, right));
            }
        }
    }
    if let Some(index) = find_top_level_op(expr, "**") {
        let left = expr[..index].trim();
        let right = expr[index + 2..].trim();
        if !left.is_empty() && !right.is_empty() {
            return Some((left, "**", right));
        }
    }
    None
}

fn split_comparison(expr: &str) -> Option<(&str, &str, &str)> {
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some(index) = find_top_level_op(expr, op) {
            let left = expr[..index].trim();
            let right = expr[index + op.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, op, right));
            }
        }
    }
    None
}

/// Extract function name from a `fn name(...)` line
fn extract_fn_name(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("async kfn ")
        .or_else(|| line.strip_prefix("async fn "))
        .or_else(|| line.strip_prefix("kfn "))
        .or_else(|| line.strip_prefix("fn "))?
        .trim();
    let name_end = rest
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    if name_end == 0 {
        None
    } else {
        Some(rest[..name_end].to_string())
    }
}

/// Parse `expr for var in iterable [if cond]` — returns (expr, var, iterable, cond_opt)
/// A copy of `context` in which the given names are not visible as locals, so a comprehension
/// variable does not capture an outer variable of the same name.
fn shadowed_context(context: &CompileContext, hide: &[String]) -> CompileContext {
    let mut slot_map = context.slot_map.clone();
    let mut params = context.params.clone();
    for name in hide {
        slot_map.remove(name);
        params.remove(name);
    }
    CompileContext {
        loop_stack: Vec::new(),
        in_function: context.in_function,
        current_function_name: None,
        params,
        slot_map,
        next_slot: context.next_slot,
        outer_vars: context.outer_vars.clone(),
        global_decls: context.global_decls.clone(),
        tail_position: false,
        tail_value: false,
        tail_block: false,
        runtime_scope_depth: context.runtime_scope_depth,
        in_generator: context.in_generator,
        finally_stack: Vec::new(),
        try_depth: 0,
        closure: context.closure.clone(),
        let_new: Vec::new(),
        slot_log: Vec::new(),
    }
}

/// One `for names in iterable [if cond]` clause of a comprehension.
struct CompClause {
    names: String,
    iterable: String,
    conditions: Vec<String>,
}

/// Split `element for a in A if c for b in B` into the element and its clauses.
fn parse_comprehension_clauses(inner: &str) -> Option<(String, Vec<CompClause>)> {
    let first_for = find_top_level_op(inner, " for ")?;
    let element = inner[..first_for].trim().to_string();
    if element.is_empty() {
        return None;
    }
    let mut rest = &inner[first_for + 5..];
    let mut clauses = Vec::new();
    loop {
        // this clause runs up to the next top-level " for "
        let next_for = find_top_level_op(rest, " for ");
        let clause_text = match next_for {
            Some(p) => &rest[..p],
            None => rest,
        };
        let in_pos = find_top_level_op(clause_text, " in ")?;
        let names = clause_text[..in_pos].trim().to_string();
        let after_in = clause_text[in_pos + 4..].trim();
        // iterable, then zero or more `if` filters
        let mut conditions = Vec::new();
        let iterable = match find_top_level_op(after_in, " if ") {
            Some(p) => {
                let mut tail = &after_in[p + 4..];
                loop {
                    match find_top_level_op(tail, " if ") {
                        Some(q) => {
                            conditions.push(tail[..q].trim().to_string());
                            tail = &tail[q + 4..];
                        }
                        None => {
                            conditions.push(tail.trim().to_string());
                            break;
                        }
                    }
                }
                after_in[..p].trim().to_string()
            }
            None => after_in.to_string(),
        };
        if names.is_empty() || iterable.is_empty() || conditions.iter().any(|c| c.is_empty()) {
            return None;
        }
        clauses.push(CompClause {
            names,
            iterable,
            conditions,
        });
        match next_for {
            Some(p) => rest = &rest[p + 5..],
            None => break,
        }
    }
    Some((element, clauses))
}

/// `[element for names in iterable if condition ...]` compiled to ordinary inline loops, so the
/// iterables, element and conditions can use local variables, slots and parameters.
/// Names may destructure (`for a, b in pairs`); several `for` clauses nest left to right.
fn compile_list_comprehension(
    element: &str,
    clauses: &[CompClause],
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    let named_locals_base = state.named_locals.len();
    // Hidden iterator/index/result temporaries live in frame slots above the ones in use
    // (`context` is shared, so they are handed out by a counter on the compiler state).
    let temps_base = state.lc_temps;
    let take_slot = |state: &mut CompilerState| -> u16 {
        let s = context.next_slot.saturating_add(state.lc_temps);
        state.lc_temps += 1;
        s
    };
    let result = take_slot(state);
    state.instructions.push(Instruction::BuildArray(0));
    state.instructions.push(Instruction::StoreSlot(result));

    // names introduced by earlier clauses are hidden from outer slots in later ones
    let mut hidden: Vec<String> = Vec::new();
    // clause variables kept in hidden frame slots (speed plan A3, see `comp_var_slot_ok`)
    let mut slotted: Vec<(String, u16)> = Vec::new();
    let scope_with = |hidden: &[String], slotted: &[(String, u16)]| {
        let mut scope = shadowed_context(context, hidden);
        for (n, s) in slotted {
            scope.slot_map.insert(n.clone(), *s);
        }
        scope
    };
    // per clause: loop start (ForNext), index of its generic-path exit jump, its filter jumps
    let mut frames: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    for (level, clause) in clauses.iter().enumerate() {
        let vars: Vec<String> = clause.names.split(',').map(|n| n.trim().to_string()).collect();
        if vars.iter().any(|v| !is_valid_name(v)) {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: invalid comprehension variable `{}`",
                line_no, clause.names
            )));
        }
        let scope = scope_with(&hidden, &slotted);
        let iter_slot = take_slot(state);
        let idx_slot = take_slot(state);
        // the element of a destructuring clause is staged in a named temporary
        let first = if vars.len() == 1 {
            vars[0].clone()
        } else {
            format!("__lcE_{}_{}", state.instructions.len(), level)
        };
        compile_expr_str(&clause.iterable, line_no, state, &scope)?;
        mark_lazy_range(state, &clause.iterable, iter_slot, idx_slot);
        state.instructions.push(Instruction::StoreSlot(iter_slot));
        state.instructions.push(Instruction::ConstNum(0.0));
        state.instructions.push(Instruction::StoreSlot(idx_slot));

        let var_slot = if vars.len() == 1 && comp_var_slot_ok(&first, state, context) {
            state.comp_slotted.insert(first.clone());
            Some(take_slot(state))
        } else {
            None
        };
        let loop_start = state.instructions.len();
        state.instructions.push(match var_slot {
            Some(var) => Instruction::ForNextSlot {
                iter: iter_slot,
                idx: idx_slot,
                var,
                body: usize::MAX,
                exit: usize::MAX,
            },
            None => Instruction::ForNext {
                iter: iter_slot,
                idx: idx_slot,
                var: first.clone(),
                body: usize::MAX,
                exit: usize::MAX,
            },
        });
        // generic path (dict / set / other iterables): idx < len(iter), var = iter[idx], idx += 1
        state.instructions.push(Instruction::LoadSlot(idx_slot));
        state.instructions.push(Instruction::LoadSlot(iter_slot));
        state.instructions.push(Instruction::CallBuiltin("len".to_string(), 1));
        state.instructions.push(Instruction::Lt);
        let exit_jump = state.instructions.len();
        state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
        state.instructions.push(Instruction::LoadSlot(iter_slot));
        state.instructions.push(Instruction::LoadSlot(idx_slot));
        state.instructions.push(Instruction::IndexRead);
        state.instructions.push(match var_slot {
            Some(s) => Instruction::StoreSlot(s),
            None => Instruction::StoreLocal(first.clone()),
        });
        state.instructions.push(Instruction::LoadSlot(idx_slot));
        state.instructions.push(Instruction::ConstNum(1.0));
        state.instructions.push(Instruction::Add);
        state.instructions.push(Instruction::StoreSlot(idx_slot));
        let body_start = state.instructions.len();
        if let Instruction::ForNext { body, .. } | Instruction::ForNextSlot { body, .. } =
            &mut state.instructions[loop_start]
        {
            *body = body_start;
        }
        if vars.len() != 1 {
            for (k, name) in vars.iter().enumerate() {
                state.instructions.push(Instruction::Load(first.clone()));
                state.instructions.push(Instruction::ConstNum(k as f64));
                state.instructions.push(Instruction::IndexRead);
                state.instructions.push(Instruction::StoreLocal(name.clone()));
            }
        }
        match var_slot {
            Some(s) => slotted.push((first.clone(), s)),
            None => state.named_locals.extend(vars.iter().cloned()),
        }
        hidden.extend(vars);

        // this clause's filters: a failing filter skips to this level's "next element"
        let scope = scope_with(&hidden, &slotted);
        let mut filter_jumps = Vec::new();
        for cond in &clause.conditions {
            compile_expr_str(cond, line_no, state, &scope)?;
            filter_jumps.push(state.instructions.len());
            state.instructions.push(Instruction::JumpIfFalse(loop_start));
        }
        frames.push((loop_start, exit_jump, filter_jumps));
    }

    let scope = scope_with(&hidden, &slotted);
    state.instructions.push(Instruction::LoadSlot(result));
    compile_expr_str(element, line_no, state, &scope)?;
    state.instructions.push(Instruction::CallBuiltin("push".to_string(), 2));
    state.instructions.push(Instruction::Pop);

    // close the loops innermost first; a level's exit continues at its parent's "next element"
    for (loop_start, exit_jump, _) in frames.iter().rev() {
        state.instructions.push(Instruction::Jump(*loop_start));
        let end = state.instructions.len();
        state.instructions[*exit_jump] = Instruction::JumpIfFalse(end);
        if let Instruction::ForNext { exit, .. } | Instruction::ForNextSlot { exit, .. } =
            &mut state.instructions[*loop_start]
        {
            *exit = end;
        }
    }
    state.named_locals.truncate(named_locals_base);
    state.instructions.push(Instruction::LoadSlot(result));
    state.lc_temps = temps_base;
    Ok(())
}

/// Compile `left op right` for the logical operators `&&`, `||` and `??` with short-circuit
/// evaluation: `right` runs only when `left` does not already decide the result.
fn compile_short_circuit(
    op: &str,
    state: &mut CompilerState,
    mut compile_operand: impl FnMut(&mut CompilerState, bool) -> Result<(), VmError>,
) -> Result<(), VmError> {
    compile_operand(state, false)?;
    let jump = state.instructions.len();
    state.instructions.push(match op {
        "&&" => Instruction::AndShort(usize::MAX),
        "||" => Instruction::OrShort(usize::MAX),
        _ => Instruction::CoalesceShort(usize::MAX),
    });
    compile_operand(state, true)?;
    match op {
        "&&" => state.instructions.push(Instruction::And),
        "||" => state.instructions.push(Instruction::Or),
        _ => {}
    }
    let end = state.instructions.len();
    state.instructions[jump] = match op {
        "&&" => Instruction::AndShort(end),
        "||" => Instruction::OrShort(end),
        _ => Instruction::CoalesceShort(end),
    };
    Ok(())
}

fn split_logical(expr: &str) -> Option<(&str, &str, &str)> {
    for op in ["&&", "||", "??"] {
        if let Some(index) = find_top_level_op(expr, op) {
            let left = expr[..index].trim();
            let right = expr[index + op.len()..].trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left, op, right));
            }
        }
    }
    None
}

/// Find the first occurrence of `op` at bracket/paren/brace depth 0, ignoring
/// characters inside string literals. Handles `[]`, `()`, `{}`, and `""`.
/// Quotes are paired and brackets balanced (outside strings): the operand can be re-parsed alone.
fn operand_is_balanced(text: &str) -> bool {
    let bytes = text.as_bytes();
    let (mut depth, mut in_string, mut i) = (0i32, false, 0usize);
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            if c == b'\\' {
                i += 1;
            } else if c == b'"' {
                in_string = false;
            }
        } else {
            match c {
                b'"' => in_string = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    !in_string && depth == 0
}

fn find_top_level_op(expr: &str, op: &str) -> Option<usize> {
    let mut depth: i32 = 0;
    let mut in_string = false;
    let bytes = expr.as_bytes();
    let op_bytes = op.as_bytes();
    let op_len = op_bytes.len();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2; // skip escaped character
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
        } else {
            match bytes[i] {
                b'"' => in_string = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ if depth == 0 && i + op_len <= n && &bytes[i..i + op_len] == op_bytes => {
                    return Some(i);
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn char_before_skip_ws(bytes: &[u8], start: usize) -> Option<u8> {
    let mut j = start;
    while j > 0 {
        j -= 1;
        let c = bytes[j];
        if c == b' ' || c == b'\t' {
            continue;
        }
        return Some(c);
    }
    None
}

/// `-` at `minus_idx` is binary subtraction, not unary negation.
fn is_binary_minus_at(bytes: &[u8], minus_idx: usize) -> bool {
    if minus_idx == 0 {
        return false;
    }
    !matches!(
        char_before_skip_ws(bytes, minus_idx),
        None | Some(b'(' | b'[' | b'{' | b',') | Some(b'+' | b'-' | b'*' | b'/' | b'%')
    )
}

/// Rightmost `+` or binary `-` at depth 0 (left-associative additive chain).
fn find_top_level_add_sub_rightmost(expr: &str) -> Option<(usize, u8)> {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut best: Option<(usize, u8)> = None;
    let mut i = 0usize;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                i += 1;
            }
            b'+' if depth == 0 && !is_exponent_sign_at(bytes, i) => {
                best = Some((i, b'+'));
                i += 1;
            }
            b'-' if depth == 0 && !is_exponent_sign_at(bytes, i) && is_binary_minus_at(bytes, i) => {
                best = Some((i, b'-'));
                i += 1;
            }
            _ => i += 1,
        }
    }
    best
}

/// True when the `+`/`-` at `i` is the sign of a float literal's exponent (`1e-7`, `2.5E+3`),
/// not an operator.
fn is_exponent_sign_at(bytes: &[u8], i: usize) -> bool {
    if i < 2
        || !(bytes[i - 1] == b'e' || bytes[i - 1] == b'E')
        || !(i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
    {
        return false;
    }
    let mut j = i - 1; // the 'e'
    while j > 0 && (bytes[j - 1].is_ascii_digit() || bytes[j - 1] == b'.') {
        j -= 1;
    }
    // the mantissa must start with a digit and must not be the tail of an identifier (`x1e-5`)
    j < i - 1
        && bytes[j].is_ascii_digit()
        && (j == 0 || !(bytes[j - 1].is_ascii_alphanumeric() || bytes[j - 1] == b'_' || bytes[j - 1] == b'.'))
}

/// Rightmost `*`, `/`, or `%` at depth 0; `*` must not be part of `**`.
fn find_top_level_mul_div_mod_rightmost(expr: &str) -> Option<usize> {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut best: Option<usize> = None;
    let mut i = 0usize;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                i += 1;
            }
            b'*' if depth == 0 => {
                if i + 1 < n && bytes[i + 1] == b'*' {
                    i += 2;
                    continue;
                }
                best = Some(i);
                i += 1;
            }
            b'/' | b'%' if depth == 0 => {
                // Skip '//' (integer division) — it's a 2-char operator handled separately
                if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
                    i += 2;
                    continue;
                }
                best = Some(i);
                i += 1;
            }
            _ => i += 1,
        }
    }
    best
}

/// Rightmost `//` (integer division) at depth 0 outside strings.
fn find_top_level_intdiv_rightmost(expr: &str) -> Option<usize> {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut best: Option<usize> = None;
    let mut i = 0usize;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                i += 1;
            }
            b'/' if depth == 0 && i + 1 < n && bytes[i + 1] == b'/' => {
                best = Some(i);
                i += 2;
            }
            _ => i += 1,
        }
    }
    best
}

/// First `:` at paren/bracket/brace depth 0 outside strings — for dict `key: value` pairs.
fn find_top_level_colon(expr: &str) -> Option<usize> {
    let mut depth: i32 = 0;
    let mut in_string = false;
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' && i + 1 < n {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                i += 1;
            }
            b':' if depth == 0 => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Split `{ inner }` body into `key: value` entries (commas at depth 0 via [`split_arguments`]).
fn split_dict_literal_entries(inner: &str) -> Option<Vec<(String, String)>> {
    let parts = split_arguments(inner)?;
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let idx = find_top_level_colon(&part)?;
        let key = part[..idx].trim();
        let val = part[idx + 1..].trim();
        if key.is_empty() || val.is_empty() {
            return None;
        }
        out.push((key.to_string(), val.to_string()));
    }
    Some(out)
}

/// Split `receiver[index_expr]` where the final `]` closes the suffix index: `a[i]`, `(x+y)[0]`,
/// `lst[i][j]` → (`lst[i]`, `j`). Respects `"` strings. Returns `None` if receiver would be empty
/// (e.g. pure array literal `[1,2]`) or brackets are unbalanced.
fn split_trailing_index_expr(expr: &str) -> Option<(&str, &str)> {
    let e = expr.trim();
    if e.len() < 3 || !e.ends_with(']') {
        return None;
    }
    let bytes = e.as_bytes();
    let mut opens: Vec<usize> = Vec::new();
    let mut in_string = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if in_string {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'[' => {
                opens.push(i);
                i += 1;
            }
            b']' => {
                let open = opens.pop()?;
                i += 1;
                if i == bytes.len() {
                    let recv = e[..open].trim();
                    if recv.is_empty() {
                        return None;
                    }
                    let inner = e[open + 1..bytes.len() - 1].trim();
                    if inner.is_empty() {
                        return None;
                    }
                    return Some((recv, inner));
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Index of the `=` that separates assignment target from RHS — not `==`, `!=`, `>=`, `<=`,
/// and not inside `()`, `[]`, `{}`, or strings. Enables `x = a == b`, `x = a >= b`, etc.
fn find_assignment_equals(stmt: &str) -> Option<usize> {
    let bytes = stmt.as_bytes();
    let n = bytes.len();
    let mut paren_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_string = false;
    let mut i = 0;
    while i < n {
        if in_string {
            if bytes[i] == b'\\' && i + 1 < n {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                paren_depth -= 1;
                i += 1;
            }
            b'[' => {
                bracket_depth += 1;
                i += 1;
            }
            b']' => {
                bracket_depth -= 1;
                i += 1;
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth -= 1;
                i += 1;
            }
            b'=' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                if i + 1 < n && bytes[i + 1] == b'=' {
                    i += 2;
                    continue;
                }
                if i > 0 {
                    match bytes[i - 1] {
                        b'!' | b'>' | b'<' => {
                            i += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                return Some(i);
            }
            _ => i += 1,
        }
    }
    None
}

/// For `name + "a" + str(x)` return the terms after `name` when every term is statically a
/// string (a plain string literal or a `str(...)` call). Anything else returns `None`, so numeric
/// `total = total + i` and mixed-type chains keep their normal evaluation order and semantics.
fn string_append_terms<'a>(name: &str, expr: &'a str) -> Option<Vec<&'a str>> {
    let rest = expr.trim().strip_prefix(name)?;
    if rest.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('+')?;
    if rest.starts_with('+') || rest.starts_with('=') {
        return None;
    }
    let mut terms: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (i, c) in rest.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '+' if depth == 0 => {
                terms.push(rest[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    terms.push(rest[start..].trim());
    if terms.iter().all(|t| is_static_string_term(t)) {
        Some(terms)
    } else {
        None
    }
}

fn is_static_string_term(term: &str) -> bool {
    let chars: Vec<char> = term.chars().collect();
    if chars.len() >= 2 && chars[0] == '"' && chars[chars.len() - 1] == '"' {
        let mut escaped = false;
        for (i, c) in chars.iter().enumerate().skip(1) {
            if escaped {
                escaped = false;
            } else if *c == '\\' {
                escaped = true;
            } else if *c == '"' {
                return i == chars.len() - 1; // the first unescaped quote must be the last char
            }
        }
        return false;
    }
    if term.starts_with("str(") && term.ends_with(')') {
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        for (i, c) in chars.iter().enumerate().skip(3) {
            if let Some(q) = quote {
                if *c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '"' | '\'' => quote = Some(*c),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return i == chars.len() - 1;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

fn split_assignment(stmt: &str) -> Option<(&str, &str)> {
    let idx = find_assignment_equals(stmt)?;
    let left = stmt[..idx].trim();
    let right = stmt[idx + 1..].trim();
    if left.is_empty() || right.is_empty() {
        return None;
    }

    if left.contains(' ') || left.contains('(') || left.contains(')') {
        return None;
    }

    Some((left, right))
}

/// `name[idx] = rhs` or `name[i][j] = rhs` (base must be a simple identifier).
fn parse_index_assignment_chain(stmt: &str) -> Option<(String, Vec<String>, &str)> {
    let idx = find_assignment_equals(stmt)?;
    let left = stmt[..idx].trim();
    let right = stmt[idx + 1..].trim();
    if left.is_empty() || right.is_empty() {
        return None;
    }
    let (base, indices) = peel_index_chain(left)?;
    Some((base, indices, right))
}

/// Walk `a[i][j]` from the outside in until the receiver is a single identifier; indices are
/// outer-to-inner (e.g. `m[1][0]` → base `m`, indices `["1","0"]`). Fails for non-identifier bases.
fn peel_index_chain(mut expr: &str) -> Option<(String, Vec<String>)> {
    let mut rev: Vec<String> = Vec::new();
    let mut saw_bracket = false;
    loop {
        let trimmed = expr.trim();
        if let Some((recv, idx)) = split_trailing_index_expr(trimmed) {
            saw_bracket = true;
            rev.push(idx.to_string());
            expr = recv;
        } else if let Some((recv, field)) = split_trailing_field(trimmed) {
            // `a.b[i]`, `this.items[i].n`: a field is an index with a string key
            rev.push(format!("\"{}\"", field));
            expr = recv;
        } else {
            return None;
        }
        let recv = expr.trim();
        if is_valid_name(recv) {
            // a bare `obj.field = v` is handled by the property-assignment path
            if !saw_bracket && rev.len() == 1 {
                return None;
            }
            rev.reverse();
            return Some((recv.to_string(), rev));
        }
    }
}

/// Split `recv.field` at its last top-level dot when the tail is a plain identifier.
fn split_trailing_field(expr: &str) -> Option<(&str, &str)> {
    let dot = expr.rfind('.')?;
    let field = expr[dot + 1..].trim();
    let recv = expr[..dot].trim();
    if recv.is_empty() || !is_valid_name(field) {
        return None;
    }
    Some((recv, field))
}

fn compile_chained_index_assign(
    base: &str,
    indices: &[String],
    rhs: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    if indices.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: index assignment requires at least one index",
            line_no
        )));
    }
    if indices.len() == 1 {
        return compile_index_assign_str(base, &indices[0], rhs, line_no, state, context);
    }
    let k = indices.len();
    let mut temps: Vec<u16> = Vec::with_capacity(k - 1);

    compile_expr_str(base, line_no, state, context)?;
    for j in 0..k - 1 {
        compile_expr_str(&indices[j], line_no, state, context)?;
        state.instructions.push(Instruction::IndexRead);
        let slot = context.next_slot;
        context.next_slot = context.next_slot.saturating_add(1);
        state.instructions.push(Instruction::StoreSlot(slot));
        temps.push(slot);
        if j < k - 2 {
            state.instructions.push(Instruction::LoadSlot(slot));
        }
    }

    compile_expr_str(&indices[k - 1], line_no, state, context)?;
    compile_expr_str(rhs, line_no, state, context)?;
    state.instructions.push(Instruction::IndexWriteSlot(temps[k - 2]));

    // Copy semantics: nested values are cloned on read; write the updated inner container
    // back through each outer level (see `IndexRead` / `IndexWrite` VM behavior).
    for j in (0..k - 1).rev() {
        compile_expr_str(&indices[j], line_no, state, context)?;
        state.instructions.push(Instruction::LoadSlot(temps[j]));
        if j == 0 {
            emit_index_write_named(base, context, state);
        } else {
            state.instructions.push(Instruction::IndexWriteSlot(temps[j - 1]));
        }
    }

    Ok(())
}

fn emit_index_write_named(recv: &str, context: &CompileContext, state: &mut CompilerState) {
    if let Some(&param_index) = context.params.get(recv) {
        if state.param_slots {
            state.instructions.push(Instruction::IndexWriteSlot(param_index as u16));
        } else {
            state
                .instructions
                .push(Instruction::IndexWrite(format!("arg{}", param_index)));
        }
    } else if let Some(&slot) = context.slot_map.get(recv) {
        state.instructions.push(Instruction::IndexWriteSlot(slot));
    } else {
        state.instructions.push(Instruction::IndexWrite(recv.to_string()));
    }
}

fn compile_index_assign_str(
    recv: &str,
    index_src: &str,
    rhs: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    compile_expr_str(index_src, line_no, state, context)?;
    compile_expr_str(rhs, line_no, state, context)?;
    emit_index_write_named(recv, context, state);
    Ok(())
}

/// Parse  obj.method(arg1, arg2, ...)  from a text expression.
/// Returns (object_name, method_name, arg_strings) or None.
fn parse_method_call_str(expr: &str) -> Option<(String, String, Vec<String>)> {
    let expr = expr.trim();
    // Find the first top-level '.' that separates obj from method
    let dot_pos = expr.find('.')?;
    let obj = expr[..dot_pos].trim();
    if !is_valid_name(obj) {
        return None;
    }
    let rest = &expr[dot_pos + 1..];
    // rest must be  method(args)
    let open = rest.find('(')?;
    if !rest.ends_with(')') {
        return None;
    }
    let method = rest[..open].trim();
    if !is_valid_name(method) {
        return None;
    }
    let inside = &rest[open + 1..rest.len() - 1];
    let args = split_arguments(inside)?;
    Some((obj.to_string(), method.to_string(), args))
}

/// Compile  obj.method(args)  as an expression that leaves the result on the stack.
fn compile_method_call_str(
    expr: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    let Some((obj, method, args)) = parse_method_call_str(expr) else {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: not a valid method call: `{}`",
            line_no, expr
        )));
    };
    // `super.m(..)` and `Class.staticMethod(..)` need the richer expression path
    let static_call = !context.slot_map.contains_key(&obj)
        && !context.params.contains_key(&obj)
        && state.static_methods.keys().any(|(c, m)| *c == obj && *m == method);
    if obj.starts_with("__super_") || static_call {
        return compile_expr_str(expr, line_no, state, context);
    }
    // Load receiver
    if let Some(&param_idx) = context.params.get(&obj) {
        state.instructions.push(param_ld(state.param_slots, param_idx));
    } else if let Some(&slot) = context.slot_map.get(&obj) {
        state.instructions.push(Instruction::LoadSlot(slot));
    } else {
        state.instructions.push(Instruction::Load(obj));
    }
    // Compile arguments
    for arg in &args {
        compile_expr_str(arg.trim(), line_no, state, context)?;
    }
    // Emit dynamic method call
    state.instructions.push(Instruction::CallMethodDynamic {
        method_name: method,
        arg_count: args.len(),
    });
    Ok(())
}

/// Parse  `obj.method(args)`  or  `obj.field`  expressions.
/// Returns (receiver, name, args) — empty args for property access.
/// True when `s` is exactly one double-quoted string literal (the closing quote is the last char).
fn is_single_string_literal(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b'"' || b[b.len() - 1] != b'"' {
        return false;
    }
    let mut escaped = false;
    for (i, &c) in b.iter().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if c == b'\\' {
            escaped = true;
        } else if c == b'"' {
            return i == b.len() - 1;
        }
    }
    false
}

fn parse_dot_call_expr(expr: &str) -> Option<(&str, &str, Vec<String>)> {
    let expr = expr.trim();
    // Find the first top-level '.' that separates receiver from method/field
    // Must handle nested dots: skip dots inside strings, parens, brackets
    let bytes = expr.as_bytes();
    let mut dot_pos = None;
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == quote {
                quote = 0;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = b,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            // the LAST top-level dot: `a.b(x).c(y).d` is a chain whose receiver is everything
            // before the final member (decimal points are not member dots)
            b'.' if depth == 0 && i > 0 => {
                let decimal_point =
                    bytes[i - 1].is_ascii_digit() && bytes.get(i + 1).is_some_and(|c| c.is_ascii_digit());
                if !decimal_point {
                    dot_pos = Some(i);
                }
            }
            _ => {}
        }
    }
    let dot_pos = dot_pos?;
    let receiver = expr[..dot_pos].trim();
    if receiver.is_empty() {
        return None;
    }
    // Numbers are not receivers; a string literal is one only when it is a single complete literal
    // (`"a-b".split("-")`), not the start of something like `"x" + y`.
    if receiver.parse::<f64>().is_ok() {
        return None;
    }
    if receiver.starts_with('"') && !is_single_string_literal(receiver) {
        return None;
    }
    // Don't match file-like patterns: something.csv, something.txt, something.kore
    let rest = &expr[dot_pos + 1..];
    if rest.contains('(') {
        // method call: rest = "method(args)"
        let open = rest.find('(')?;
        if !rest.ends_with(')') {
            return None;
        }
        let method = rest[..open].trim();
        if !is_valid_name(method) {
            return None;
        }
        let inside = &rest[open + 1..rest.len() - 1];
        let args = if inside.trim().is_empty() {
            Vec::new()
        } else {
            split_arguments(inside)?
        };
        Some((receiver, method, args))
    } else {
        // property access: rest = "field"
        let field = rest.trim();
        if !is_valid_name(field) {
            return None;
        }
        // Exclude known file extensions to avoid matching "data.csv" etc.
        let ext_blacklist = [
            "csv", "txt", "json", "kore", "nvz", "killer", "toml", "html", "rs", "js", "py",
        ];
        if ext_blacklist.contains(&field) {
            return None;
        }
        Some((receiver, field, Vec::new()))
    }
}

/// Split `callee(args)` where `callee` ends in `]` or `)` (an index or call result) and the final
/// parenthesis group is the call. Returns `None` for plain `name(args)` (handled elsewhere) and for
/// anything that is not entirely one postfix call.
fn split_postfix_call(expr: &str) -> Option<(&str, Vec<String>)> {
    let expr = expr.trim();
    if !expr.ends_with(')') {
        return None;
    }
    // find the '(' that matches the final ')', scanning backwards outside strings
    let bytes = expr.as_bytes();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut open = None;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        let c = bytes[i];
        if quote != 0 {
            if c == quote && (i == 0 || bytes[i - 1] != 92) {
                quote = 0;
            }
            continue;
        }
        match c {
            b'"' | 39 => quote = c,
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                depth -= 1;
                if depth == 0 {
                    open = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let open = open?;
    let callee = expr[..open].trim_end();
    if !(callee.ends_with(']') || callee.ends_with(')')) {
        return None;
    }
    let args = split_arguments(&expr[open + 1..expr.len() - 1])?;
    Some((callee, args))
}

fn parse_call_expr(expr: &str) -> Option<(String, Vec<String>)> {
    let open = expr.find('(')?;
    if !expr.ends_with(')') {
        return None;
    }

    let name = expr[..open].trim();
    if !is_valid_name(name) {
        return None;
    }

    let inside = &expr[open + 1..expr.len() - 1];
    let args = split_arguments(inside)?;
    Some((name.to_string(), args))
}

fn split_arguments(input: &str) -> Option<Vec<String>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Some(Vec::new());
    }

    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_string = false;
    let mut quote = '"';
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;

    for ch in trimmed.chars() {
        // inside a string literal only the (unescaped) closing quote matters
        if in_string {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_string = true;
                quote = ch;
                current.push(ch);
            }
            '(' if !in_string => {
                paren_depth += 1;
                current.push(ch);
            }
            ')' if !in_string => {
                if paren_depth == 0 {
                    return None;
                }
                paren_depth -= 1;
                current.push(ch);
            }
            '[' if !in_string => {
                bracket_depth += 1;
                current.push(ch);
            }
            ']' if !in_string => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
                current.push(ch);
            }
            '{' if !in_string => {
                brace_depth += 1;
                current.push(ch);
            }
            '}' if !in_string => {
                if brace_depth == 0 {
                    return None;
                }
                brace_depth -= 1;
                current.push(ch);
            }
            ',' if !in_string && paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                let value = current.trim();
                if value.is_empty() {
                    return None;
                }
                args.push(value.to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }

    if in_string || paren_depth != 0 || bracket_depth != 0 || brace_depth != 0 {
        return None;
    }

    let last = current.trim();
    if last.is_empty() {
        return None;
    }
    args.push(last.to_string());

    Some(args)
}

/// Identifiers mentioned in `lines` (string literals skipped).
pub(crate) fn identifiers_in_lines(lines: &[(usize, String)]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for (_, line) in lines {
        let mut cleaned = String::with_capacity(line.len());
        let mut quote: Option<char> = None;
        for c in line.chars() {
            match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                }
                None => {
                    if c == '"' || c == '\'' {
                        quote = Some(c);
                    } else {
                        cleaned.push(c);
                    }
                }
            }
        }
        let mut cur = String::new();
        for c in cleaned.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                cur.push(c);
            } else {
                if !cur.is_empty() && !cur.chars().next().unwrap().is_ascii_digit() {
                    out.insert(std::mem::take(&mut cur));
                }
                cur.clear();
            }
        }
    }
    out
}

/// Give the shared-cell variables of a function body (see `closure_scan`) named storage: they are
/// created up front in the function's own scope (so a first assignment inside a block cannot make
/// them block-local) and read/written by name from then on. Parameters are copied in.
fn emit_boxed_prologue(
    body: &[(usize, String)],
    params: &[String],
    state: &mut CompilerState,
    context: &mut CompileContext,
) {
    let skip: std::collections::HashSet<String> = body
        .iter()
        .filter_map(|(_, l)| l.trim().strip_prefix("global "))
        .flat_map(|r| r.split(',').map(|n| n.trim().to_string()).collect::<Vec<_>>())
        .collect();
    let boxed = crate::closure_scan::boxed_variables(body, params, &context.closure.captured, &skip);
    let mut names: Vec<&String> = boxed.keys().collect();
    names.sort();
    for name in names {
        if let Some(index) = context.params.remove(name) {
            state.instructions.push(param_ld(state.param_slots, index));
        } else {
            state.instructions.push(Instruction::ConstNull);
        }
        state.instructions.push(Instruction::StoreLocal(name.clone()));
        context.outer_vars.insert(name.clone());
    }
    context.closure.boxed = boxed;
}

/// `parent` is the enclosing function's context when this definition is nested in a function: the
/// variables the body uses from it are captured (by value, at definition time) into a closure.
fn compile_fn_definition(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
    parent: Option<&mut CompileContext>,
) -> Result<(), VmError> {
    let start = *cursor;
    let line_no = lines[start].0;
    let (sig_line, end_phys) = merge_multiline_signature_header(lines, start)?;
    let (name, params, defaults) = parse_function_signature_full(&sig_line, line_no)?;

    // a function nested in another function is keyed `outer/inner`
    let nested = parent.as_deref().is_some_and(|p| p.in_function) && !state.fn_scope.is_empty();
    let scoped_key = if nested {
        format!("{}/{}", state.fn_scope.join("/"), name)
    } else {
        name.clone()
    };
    if state.functions.contains_key(&scoped_key) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: duplicate function `{}`",
            line_no, name
        )));
    }

    *cursor = end_phys + 1;
    expect_open_brace(lines, cursor, line_no, "fn")?;

    // Variables of the enclosing function that this body uses: captured into a closure.
    let mut captured_vars: Vec<(String, Option<u16>, Option<usize>)> = Vec::new(); // (name, slot, param index)
                                                                                   // captured names that are shared cells / named variables (no copy is published for them)
    let mut shared_vars: Vec<String> = Vec::new();
    let mut named_vars: Vec<String> = Vec::new();
    let mut uses_self = false;
    let mut body_range = (0usize, 0usize);
    if let Some(p) = parent.as_deref() {
        let body_end = skip_braced_block(lines, *cursor - 1).saturating_sub(1).max(*cursor);
        body_range = (*cursor, body_end.min(lines.len()));
        let used = identifiers_in_lines(&lines[*cursor..body_end.min(lines.len())]);
        uses_self = p.in_function && used.contains(&name);
        let own: std::collections::HashSet<&String> = params.iter().collect();
        let loops: Vec<String> = state.named_locals[p.closure.loop_base.min(state.named_locals.len())..].to_vec();
        let mut names: Vec<&String> = Vec::new();
        if p.in_function {
            names.extend(p.slot_map.keys());
            names.extend(p.params.keys());
            names.extend(p.closure.boxed.keys());
            names.extend(p.closure.captured.iter());
        }
        names.extend(loops.iter());
        names.sort();
        names.dedup();
        for n in names {
            if !used.contains(n) || own.contains(n) || *n == name || p.global_decls.contains(n) {
                continue;
            }
            if let Some(&first) = p.closure.boxed.get(n) {
                if first < line_no || loops.contains(n) {
                    shared_vars.push(n.clone());
                }
            } else if p.in_function && (p.slot_map.contains_key(n) || p.params.contains_key(n)) {
                captured_vars.push((n.clone(), p.slot_map.get(n).copied(), p.params.get(n).copied()));
            } else if p.closure.captured.contains(n) || loops.contains(n) {
                named_vars.push(n.clone());
            }
        }
    }
    let is_closure = !captured_vars.is_empty() || !shared_vars.is_empty() || !named_vars.is_empty();
    // a closure that calls itself by name gets itself as a captured variable
    let uses_self = uses_self && is_closure;
    // by-value captures need no write-back when the body provably never assigns them
    let capture_names: Vec<String> = captured_vars
        .iter()
        .map(|(n, _, _)| n.clone())
        .chain(named_vars.iter().cloned())
        .collect();
    let read_only = is_closure
        && ro_captures_enabled()
        && !capture_names.is_empty()
        && body_range.0 <= body_range.1
        && crate::closure_scan::captures_readonly(&lines[body_range.0..body_range.1], &capture_names);
    // by-value captures of a read-only closure are read as frame slots after the parameters
    let slot_caps: Vec<(String, Option<u16>, Option<usize>)> = if read_only && state.param_slots && cap_slots_enabled()
    {
        captured_vars
            .iter()
            .filter(|(_, s, p)| s.is_some() || p.is_some())
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let skip_jump_index = state.instructions.len();
    state.instructions.push(Instruction::Jump(usize::MAX));

    let fn_start = state.instructions.len();
    state.function_arities.insert(fn_start, params.len());
    if !is_closure {
        let meta = FunctionMeta {
            start: fn_start,
            arity: params.len(),
        };
        if nested {
            // the plain name stays available (forward references, calls from elsewhere) unless
            // another function already owns it
            state.functions.entry(name.clone()).or_insert_with(|| meta.clone());
        }
        state.functions.insert(scoped_key, meta);
    }
    state.fn_scope.push(name.clone());
    let arg_names: Vec<String> = (0..params.len()).map(|i| format!("arg{}", i)).collect();

    let mut fn_context = CompileContext {
        loop_stack: Vec::new(),
        in_function: true,
        current_function_name: Some(name.clone()),
        params: HashMap::new(),
        slot_map: HashMap::new(),
        next_slot: first_free_slot(state, params.len()) + slot_caps.len() as u16,
        // Collect parent scope variable names so function body can reference them
        // via named Store/Load (instead of creating new local slots).
        outer_vars: state
            .known_top_level_vars
            .iter()
            .cloned()
            .chain(
                captured_vars
                    .iter()
                    .filter(|(n, _, _)| !slot_caps.iter().any(|(s, _, _)| s == n))
                    .map(|(n, _, _)| n.clone()),
            )
            .chain(shared_vars.iter().cloned())
            .chain(named_vars.iter().cloned())
            .chain(uses_self.then(|| name.clone()))
            .collect(),
        global_decls: Default::default(),
        tail_position: false,
        tail_value: false,
        tail_block: false,
        runtime_scope_depth: 0,
        in_generator: false,
        finally_stack: Vec::new(),
        try_depth: 0,
        closure: ClosureInfo {
            boxed: HashMap::new(),
            captured: captured_vars
                .iter()
                .map(|(n, _, _)| n.clone())
                .chain(shared_vars.iter().cloned())
                .chain(named_vars.iter().cloned())
                .collect(),
            loop_base: state.named_locals.len(),
        },
        let_new: Vec::new(),
        slot_log: Vec::new(),
    };
    let param_list = params.clone();
    let arity = params.len();
    for (index, param) in params.into_iter().enumerate() {
        fn_context.params.insert(param, index);
    }
    for (j, (n, _, _)) in slot_caps.iter().enumerate() {
        fn_context.slot_map.insert(n.clone(), (arity + j) as u16);
    }

    emit_default_prologue(&defaults, line_no, state, &mut fn_context)?;
    let body_close = skip_braced_block(lines, cursor.saturating_sub(1)).min(lines.len());
    emit_boxed_prologue(
        &lines[(*cursor).min(body_close)..body_close.saturating_sub(1).max((*cursor).min(body_close))],
        &param_list,
        state,
        &mut fn_context,
    );
    if body_has_yield(&lines[(*cursor).min(body_close)..body_close]) {
        // a generator: calling it only creates the generator object
        fn_context.in_generator = true;
        state.instructions.push(Instruction::MakeGenerator);
    }
    compile_block(lines, cursor, state, &mut fn_context, true, false)?;
    state.fn_scope.pop();

    // Fall-through return. A body that ends in a bare expression returns that value (the value is
    // already on the stack); anything else returns null. This must be emitted even when the last
    // instruction is a Ret: `if c { return 1 }` ends in a Ret that the false branch skips, so
    // control would otherwise run on into the code after the function.
    if !fn_context.tail_value {
        state.instructions.push(Instruction::ConstNull);
    }
    state.instructions.push(Instruction::Ret);

    let after_fn = state.instructions.len();
    state.instructions[skip_jump_index] = Instruction::Jump(after_fn);
    // the code after the body (a closure's captures and function value, run in the enclosing frame)
    // belongs to the `fn` line, not to the body's last line: the debugger stopped on that line
    // a second time, in the enclosing frame, while the closure was being created
    state.line_marks.push((after_fn, line_no));
    let cap_names: Vec<String> = slot_caps.iter().map(|(n, _, _)| n.clone()).collect();
    state.fn_ranges.push((fn_start, after_fn));
    record_slot_names(state, fn_start, after_fn, &param_list, &cap_names, &fn_context);

    if is_closure {
        // Make the captured values visible by name, build the function value, bind it to its name.
        for (var, slot, param) in &captured_vars {
            match (slot, param) {
                (Some(s), _) => state.instructions.push(Instruction::LoadSlot(*s)),
                (None, Some(i)) => state.instructions.push(param_ld(state.param_slots, *i)),
                (None, None) => continue,
            }
            state.instructions.push(Instruction::Store(var.clone()));
        }
        // shared variables: make sure each lives in a cell so this closure and the enclosing
        // call (and every other closure) see the same variable
        for var in &shared_vars {
            state.instructions.push(Instruction::BoxVar(var.clone()));
        }
        state.instructions.push(Instruction::ConstFunc {
            params: arg_names,
            bytecode_start: fn_start,
            captured_names: slot_caps
                .iter()
                .map(|(n, _, _)| n.clone())
                .chain(
                    captured_vars
                        .iter()
                        .map(|(n, _, _)| n.clone())
                        .filter(|n| !slot_caps.iter().any(|(s, _, _)| s == n)),
                )
                .chain(shared_vars.iter().cloned())
                .chain(named_vars.iter().cloned())
                .chain(uses_self.then(|| format!("@self:{}", name)))
                .chain(read_only.then(|| "@ro".to_string()))
                .chain((!slot_caps.is_empty()).then(|| format!("@slots:{}", slot_caps.len())))
                .collect(),
        });
        if let Some(p) = parent {
            emit_store_variable(&name, state, p);
        }
    }
    Ok(())
}

/// Parse and compile a class definition in the subset compiler:
///   class ClassName {
///       kfn init(params) { ... }
///       kfn method(params) { ... }
///   }
/// or with inheritance:
///   class Child extends Parent { ... }
/// Rewrite `super.` to `__super_<parent>.` outside string literals.
fn replace_super_calls(line: &str, parent: &str) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    let mut in_string = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            if c == 92 && i + 1 < bytes.len() {
                let next = line[i + 1..].chars().next().unwrap();
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            if c == b'"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if c == b'"' {
            in_string = true;
        }
        let word_before = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !word_before && line[i..].starts_with("super.") {
            out.push_str(&format!("__super_{}.", parent));
            i += "super.".len();
            continue;
        }
        // keep multi-byte characters intact
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn compile_class_definition(
    lines: &[(usize, String)],
    cursor: &mut usize,
    state: &mut CompilerState,
) -> Result<(), VmError> {
    let start = *cursor;
    let line_no = lines[start].0;
    let line = lines[start].1.trim().to_string();

    // Parse: "class Name" or "class Name extends Parent"
    let rest = line
        .strip_prefix("class ")
        .ok_or_else(|| VmError::parse_error_simple(format!("Line {}: expected class definition", line_no)))?
        .trim();

    let (class_name, parent) = if let Some(pos) = rest.find(" extends ") {
        let name = rest[..pos].trim().to_string();
        let parent_name = rest[pos + 9..].trim().to_string();
        (name, Some(parent_name))
    } else {
        (rest.to_string(), None)
    };

    *cursor += 1;
    expect_open_brace(lines, cursor, line_no, "class")?;

    // Inside the class body: `super.` becomes `__super_<Parent>.` and `static fn` loses its
    // prefix (the line numbers are remembered in `static_lines`).
    // Only the class body is copied (a copy of the whole program per class made thousands of
    // classes quadratic); `cursor` is relative to that copy until the end of the function.
    let outer_cursor = cursor;
    let body_start = *outer_cursor;
    let class_end = skip_braced_block(lines, body_start - 1).min(lines.len());
    let mut static_lines: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let patched: Vec<(usize, String)> = lines[body_start..class_end]
        .iter()
        .enumerate()
        .map(|(idx, (n, l))| {
            let mut text = l.clone();
            let trimmed = text.trim_start();
            if let Some(rest) = trimmed.strip_prefix("static ") {
                if rest.starts_with("fn ") || rest.starts_with("kfn ") {
                    static_lines.insert(idx);
                    text = rest.to_string();
                }
            }
            if let Some(p) = &parent {
                if text.contains("super.") {
                    text = replace_super_calls(&text, p);
                }
            }
            (*n, text)
        })
        .collect();
    let lines: &[(usize, String)] = &patched;
    let mut local_cursor = 0usize;
    let cursor = &mut local_cursor;

    // Emit a Jump to skip over all method bytecode during linear execution
    let skip_jump_index = state.instructions.len();
    state.instructions.push(Instruction::Jump(usize::MAX));

    // Collect methods: parse kfn definitions inside the class body
    let mut method_info: Vec<(String, Vec<String>)> = Vec::new();

    while *cursor < lines.len() {
        let (mline_no, raw) = &lines[*cursor];
        let mline = raw.trim();

        if mline == "}" {
            *cursor += 1;
            break;
        }

        if mline.is_empty() || mline.starts_with("//") || mline.starts_with("--") {
            *cursor += 1;
            continue;
        }

        if mline.starts_with("kfn ") || mline.starts_with("fn ") {
            let is_static = static_lines.contains(&*cursor);
            let (sig_line, end_phys) = merge_multiline_signature_header(lines, *cursor)?;
            let (method_name, params, method_defaults) = parse_function_signature_full(&sig_line, *mline_no)?;
            *cursor = end_phys + 1;
            expect_open_brace(lines, cursor, *mline_no, "method")?;

            let method_start = state.instructions.len();
            state
                .method_bytecode
                .insert((class_name.clone(), method_name.clone()), method_start);
            state.function_arities.insert(method_start, params.len());
            if is_static {
                state
                    .static_methods
                    .insert((class_name.clone(), method_name.clone()), (method_start, params.len()));
            }

            // In slot mode an instance method reserves frame slot `arity` for `this` (used when
            // `this_slot_rewrite` below can move every use of `this` there; otherwise it stays unbound).
            let this_reserve: u16 = u16::from(state.param_slots && !is_static && crate::vm::fast_ic_enabled());
            // Compile method body in its own context
            let mut method_context = CompileContext {
                loop_stack: Vec::new(),
                in_function: true,
                current_function_name: Some(format!("{}.{}", class_name, method_name)),
                params: HashMap::new(),
                slot_map: HashMap::new(),
                next_slot: first_free_slot(state, params.len()) + this_reserve,
                outer_vars: state.known_top_level_vars.iter().cloned().collect(),
                global_decls: Default::default(),
                tail_position: false,
                tail_value: false,
                tail_block: false,
                runtime_scope_depth: 0,
                in_generator: false,
                finally_stack: Vec::new(),
                try_depth: 0,
                closure: Default::default(),
                let_new: Vec::new(),
                slot_log: Vec::new(),
            };
            for (index, param) in params.iter().enumerate() {
                method_context.params.insert(param.clone(), index);
            }

            emit_default_prologue(&method_defaults, *mline_no, state, &mut method_context)?;
            let body_close = skip_braced_block(lines, cursor.saturating_sub(1)).min(lines.len());
            {
                let from = (*cursor).min(body_close);
                emit_boxed_prologue(
                    &lines[from..body_close.saturating_sub(1).max(from)],
                    &params,
                    state,
                    &mut method_context,
                );
            }
            if body_has_yield(&lines[(*cursor).min(body_close)..body_close]) {
                method_context.in_generator = true;
                state.instructions.push(Instruction::MakeGenerator);
            }
            compile_block(lines, cursor, state, &mut method_context, true, false)?;

            // Implicit return: init returns "this", other methods return null. Always emitted, for
            // the same reason as for plain functions.
            if method_name == "init" && !is_static {
                if method_context.tail_value {
                    state.instructions.push(Instruction::Pop);
                }
                state.instructions.push(Instruction::Load("this".to_string()));
            } else if !method_context.tail_value {
                state.instructions.push(Instruction::ConstNull);
            }
            state.instructions.push(Instruction::Ret);
            let method_end = state.instructions.len();
            let this_slot =
                this_reserve == 1 && this_slot_rewrite(state, method_start, method_end, params.len() as u16);
            if this_slot {
                state.this_slots.push(method_start);
            }
            let this_name = ["this".to_string()];
            let slot_caps: &[String] = if this_slot { &this_name } else { &[] };
            state.fn_ranges.push((method_start, method_end));
            record_slot_names(state, method_start, method_end, &params, slot_caps, &method_context);

            method_info.push((method_name, params));
        } else {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: expected method definition (kfn) inside class, got `{}`",
                mline_no, mline
            )));
        }
    }

    // Patch the skip jump
    let after_methods = state.instructions.len();
    state.instructions[skip_jump_index] = Instruction::Jump(after_methods);

    // Emit DefineClass instruction — the VM will register the class
    state.instructions.push(Instruction::DefineClass {
        name: class_name.clone(),
        parent: parent.clone(),
    });

    // Store class metadata for Program
    state.class_defs.insert(class_name, (parent, method_info));
    *outer_cursor = body_start + *cursor;

    Ok(())
}

/// Compile `expr` if it is a binary-operator expression; returns whether it was one.
/// Order (lowest precedence first): `??`, `||`, `&&`, comparison chain / `in`, bitwise
/// (`| ^ &` then shifts), then the arithmetic operators.
fn compile_binary_operators(
    expr: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<bool, VmError> {
    use crate::exprsplit as xs;

    if let Some((left, op, right)) = xs::split_logical_ordered(expr) {
        compile_short_circuit(op, state, |st, rhs| {
            compile_expr_str(if rhs { right } else { left }, line_no, st, context)
        })?;
        return Ok(true);
    }

    // `not expr` (Python spelling) sits between the logical operators and comparisons:
    // `not a == b` is `not (a == b)`, while `not a and b` is `(not a) and b` (split above).
    if let Some(rest) = expr.strip_prefix("not ") {
        let rest = rest.trim();
        if !rest.is_empty() {
            compile_expr_str(rest, line_no, state, context)?;
            state.instructions.push(Instruction::Not);
            return Ok(true);
        }
    }

    // `value instanceof ClassName`
    if let Some((left, class)) = xs::split_keyword(expr, "instanceof") {
        compile_expr_str(left, line_no, state, context)?;
        state
            .instructions
            .push(Instruction::ConstStr(class.trim().to_string().into()));
        state
            .instructions
            .push(Instruction::CallBuiltin("instanceof".to_string(), 2));
        return Ok(true);
    }

    if let Some((operands, ops)) = xs::split_comparison_chain(expr) {
        if ops.len() == 1 {
            let op = ops[0];
            if op == "in" || op == "not in" {
                // contains(collection, item)
                compile_expr_str(operands[1], line_no, state, context)?;
                compile_expr_str(operands[0], line_no, state, context)?;
                state
                    .instructions
                    .push(Instruction::CallBuiltin("contains".to_string(), 2));
                if op == "not in" {
                    state.instructions.push(Instruction::Not);
                }
            } else {
                compile_expr_str(operands[0], line_no, state, context)?;
                compile_expr_str(operands[1], line_no, state, context)?;
                state.instructions.push(match op {
                    "==" => Instruction::Eq,
                    "!=" => Instruction::Ne,
                    ">=" => Instruction::Ge,
                    "<=" => Instruction::Le,
                    ">" => Instruction::Gt,
                    _ => Instruction::Lt,
                });
            }
        } else {
            // a < b < c  ==  (a < b) && (b < c), each operand evaluated once
            // An operand with an unterminated string or unbalanced brackets is rejected up front.
            if operands.iter().any(|o| !operand_is_balanced(o)) {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: unterminated string or unbalanced brackets in comparison `{}`",
                    line_no, expr
                )));
            }
            // Each operand is evaluated once, left to right, into a hidden slot; a failed
            // comparison skips the operands after it.
            let temps_base = state.lc_temps;
            let slot_of = |k: usize| context.next_slot.saturating_add(temps_base).saturating_add(k as u16);
            state.lc_temps = temps_base.saturating_add(operands.len() as u16);
            compile_expr_str(operands[0], line_no, state, context)?;
            state.instructions.push(Instruction::StoreSlot(slot_of(0)));
            let mut shorts: Vec<usize> = Vec::new();
            for (i, op) in ops.iter().enumerate() {
                if i > 0 {
                    shorts.push(state.instructions.len());
                    state.instructions.push(Instruction::AndShort(usize::MAX));
                }
                compile_expr_str(operands[i + 1], line_no, state, context)?;
                state.instructions.push(Instruction::StoreSlot(slot_of(i + 1)));
                if *op == "in" || *op == "not in" {
                    state.instructions.push(Instruction::LoadSlot(slot_of(i + 1)));
                    state.instructions.push(Instruction::LoadSlot(slot_of(i)));
                    state
                        .instructions
                        .push(Instruction::CallBuiltin("contains".to_string(), 2));
                    if *op == "not in" {
                        state.instructions.push(Instruction::Not);
                    }
                } else {
                    state.instructions.push(Instruction::LoadSlot(slot_of(i)));
                    state.instructions.push(Instruction::LoadSlot(slot_of(i + 1)));
                    state.instructions.push(match *op {
                        "==" => Instruction::Eq,
                        "!=" => Instruction::Ne,
                        ">=" => Instruction::Ge,
                        "<=" => Instruction::Le,
                        ">" => Instruction::Gt,
                        _ => Instruction::Lt,
                    });
                }
                if i > 0 {
                    state.instructions.push(Instruction::And);
                }
            }
            let end = state.instructions.len();
            for j in shorts {
                state.instructions[j] = Instruction::AndShort(end);
            }
            state.lc_temps = temps_base;
        }
        return Ok(true);
    }

    if let Some((left, op, right)) = xs::split_bitwise(expr) {
        compile_expr_str(left, line_no, state, context)?;
        compile_expr_str(right, line_no, state, context)?;
        let name = match op {
            "|" => "bit_or",
            "^" => "bit_xor",
            "&" => "bit_and",
            "<<" => "bit_shl",
            _ => "bit_shr",
        };
        state.instructions.push(Instruction::CallBuiltin(name.to_string(), 2));
        return Ok(true);
    }

    if let Some((left, op, right)) = split_binary(expr) {
        // `-2 ** 2` is `-(2 ** 2)`: leave it to the unary-minus rule
        if op == "**" && left.starts_with('-') {
            return Ok(false);
        }
        compile_expr_str(left, line_no, state, context)?;
        compile_expr_str(right, line_no, state, context)?;
        match op {
            "+" => state.instructions.push(Instruction::Add),
            "-" => state.instructions.push(Instruction::Sub),
            "*" => state.instructions.push(Instruction::Mul),
            "//" => state.instructions.push(Instruction::IntDiv),
            "/" => state.instructions.push(Instruction::Div),
            "%" => state.instructions.push(Instruction::Mod),
            "**" => state.instructions.push(Instruction::CallBuiltin("pow".to_string(), 2)),
            _ => {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: unsupported operator `{}`",
                    line_no, op
                )))
            }
        }
        return Ok(true);
    }

    Ok(false)
}

/// A bare expression used as a statement leaves its value on the stack. Inside a function the
/// value of the *last* statement is the implicit return value; every other value is discarded, as
/// is any value produced inside a top-level loop (it would pile up on the stack every iteration).
fn finish_expression_statement(state: &mut CompilerState, context: &mut CompileContext) {
    if context.in_function {
        if context.tail_position {
            context.tail_value = true;
        } else {
            state.instructions.push(Instruction::Pop);
        }
    } else if !context.loop_stack.is_empty() {
        state.instructions.push(Instruction::Pop);
    }
}

/// Names assigned at top level that are also mentioned inside some function or method body.
/// Those variables must be stored by name (visible to functions) instead of in a frame slot.
fn scan_globals(lines: &[(usize, String)]) -> std::collections::HashSet<String> {
    use std::collections::HashSet;
    fn identifiers(line: &str, out: &mut HashSet<String>) {
        // skip string literals (a literal runs to the next quote of its kind, found with memchr)
        let mut cleaned = String::with_capacity(line.len());
        let (b, mut i, mut seg) = (line.as_bytes(), 0usize, 0usize);
        while i < b.len() {
            match b[i] {
                q @ (b'"' | b'\'') => {
                    cleaned.push_str(&line[seg..i]);
                    i = line[i + 1..].find(q as char).map_or(b.len(), |p| i + 1 + p + 1);
                    seg = i;
                }
                _ => i += 1,
            }
        }
        cleaned.push_str(&line[seg..]);
        let mut cur = String::new();
        for c in cleaned.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                cur.push(c);
            } else {
                if !cur.is_empty() && !cur.chars().next().unwrap().is_ascii_digit() {
                    out.insert(std::mem::take(&mut cur));
                }
                cur.clear();
            }
        }
    }
    fn brace_delta(line: &str) -> i32 {
        let mut d = 0;
        let (b, mut i) = (line.as_bytes(), 0usize);
        while i < b.len() {
            match b[i] {
                // a literal runs to the next quote of its kind
                q @ (b'"' | b'\'') => i = line[i + 1..].find(q as char).map_or(b.len(), |p| i + 1 + p + 1),
                b'{' => {
                    d += 1;
                    i += 1;
                }
                b'}' => {
                    d -= 1;
                    i += 1;
                }
                _ => i += 1,
            }
        }
        d
    }

    let mut used_in_functions: HashSet<String> = HashSet::new();
    let mut assigned_at_top: HashSet<String> = HashSet::new();
    let mut depth: i32 = 0;
    // (depth at the function header, whether its opening brace has been seen)
    let mut region: Option<(i32, bool)> = None;

    for (_, raw_line) in lines {
        let line = raw_line.trim();
        let is_header = line.starts_with("fn ")
            || line.starts_with("kfn ")
            || line.starts_with("async fn ")
            || line.starts_with("async kfn ");
        if region.is_none() && is_header {
            region = Some((depth, false));
        }
        if region.is_some() {
            identifiers(line, &mut used_in_functions);
        } else {
            // every statement on the line: `name = expr`, `let name = expr`, `name += expr` (not `==`)
            for piece in line.split(';') {
                let piece = piece.trim();
                let t = piece.strip_prefix("let ").unwrap_or(piece);
                let name: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !name.is_empty() && !name.chars().next().unwrap().is_ascii_digit() {
                    let rest = t[name.len()..].trim_start();
                    let is_assign = (rest.starts_with('=') && !rest.starts_with("=="))
                        || crate::sugar::starts_with_compound_assign(rest);
                    if is_assign {
                        assigned_at_top.insert(name);
                    }
                }
            }
        }
        let delta = brace_delta(line);
        if let Some((start, opened)) = region.as_mut() {
            if delta > 0 || line.contains('{') {
                *opened = true;
            }
            depth += delta;
            if *opened && depth <= *start {
                region = None;
            }
        } else {
            depth += delta;
        }
    }
    used_in_functions.intersection(&assigned_at_top).cloned().collect()
}

/// Like [`parse_function_signature`], but also returns `(parameter index, default expression)`
/// for every parameter written `name = default`.
fn parse_function_signature_full(
    line: &str,
    line_no: usize,
) -> Result<(String, Vec<String>, Vec<(usize, String)>), VmError> {
    let rest = line
        .strip_prefix("fn ")
        .or_else(|| line.strip_prefix("kfn "))
        // v2.2: async function declarations
        .or_else(|| line.strip_prefix("async fn "))
        .or_else(|| line.strip_prefix("async kfn "))
        .ok_or_else(|| VmError::parse_error_simple(format!("Line {}: invalid function declaration", line_no)))?
        .trim();

    let open = rest.find('(').ok_or_else(|| {
        VmError::parse_error_simple(format!(
            "Line {}: function declaration must be `fn name(args)`",
            line_no
        ))
    })?;

    let close = rest
        .rfind(')')
        .ok_or_else(|| VmError::parse_error_simple(format!("Line {}: function declaration must close `)`", line_no)))?;

    if close <= open {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: invalid function parameter list",
            line_no
        )));
    }

    let raw_name = rest[..open].trim();
    // v2.2: strip generic type parameters — "add<T, U>" → "add"
    let name = if let Some(lt) = raw_name.find('<') {
        raw_name[..lt].trim()
    } else {
        raw_name
    };
    if !is_valid_name(name) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: invalid function name `{}`",
            line_no, name
        )));
    }

    let after_close = rest[close + 1..].trim();
    // Allow return-type annotation "-> Type" after the closing paren (strip and ignore it)
    let after_close = if let Some(tail) = after_close.strip_prefix("->") {
        // drop everything after "->"
        let _ = tail;
        ""
    } else {
        after_close
    };
    if !after_close.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: unexpected tokens after function signature",
            line_no
        )));
    }

    let params_text = rest[open + 1..close].trim();
    let mut params = Vec::new();
    let mut defaults: Vec<(usize, String)> = Vec::new();
    if !params_text.is_empty() {
        let pieces = split_arguments(params_text).ok_or_else(|| {
            VmError::parse_error_simple(format!("Line {}: unbalanced brackets in parameter list", line_no))
        })?;
        for raw in pieces.iter().map(|s| s.as_str()) {
            let (raw, default_expr) = split_default(raw);
            let raw_trim = raw.trim();
            // `x: Type` → `x` ; Killer-style `x int` / `x Type` → first identifier token
            let name_part = if raw_trim.contains(':') {
                raw_trim.split(':').next().unwrap_or(raw_trim).trim()
            } else {
                raw_trim.split_whitespace().next().unwrap_or(raw_trim).trim()
            };
            let name_part = name_part.split('<').next().unwrap_or(name_part).trim();
            // `...rest` / `*rest`: collects the remaining arguments into a list
            let (name_part, is_rest) = match name_part.strip_prefix("...").or_else(|| name_part.strip_prefix('*')) {
                Some(n) => (n.trim(), true),
                None => (name_part, false),
            };
            if !is_valid_name(name_part) {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: invalid parameter name `{}`",
                    line_no, name_part
                )));
            }
            if params.iter().any(|existing| existing == name_part) {
                return Err(VmError::parse_error_simple(format!(
                    "Line {}: duplicate parameter `{}`",
                    line_no, name_part
                )));
            }
            if is_rest {
                defaults.push((params.len(), REST_MARKER.to_string()));
            } else if let Some(d) = default_expr {
                defaults.push((params.len(), d.to_string()));
            } else if let Some((last, _)) = defaults.last() {
                if *last < params.len() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: parameter `{}` without a default follows a parameter with one",
                        line_no, name_part
                    )));
                }
            }
            params.push(name_part.to_string());
        }
    }

    Ok((name.to_string(), params, defaults))
}

/// Split `name = default` at the first top-level `=` (not `==`, `<=`, `>=`, `!=`, `=>`).
fn split_default(raw: &str) -> (&str, Option<&str>) {
    let b = raw.as_bytes();
    let (mut depth, mut quote) = (0i32, 0u8);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | 39 => quote = c,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'=' if depth == 0 => {
                    let prev = if i > 0 { b[i - 1] } else { 0 };
                    let next = if i + 1 < b.len() { b[i + 1] } else { 0 };
                    if !matches!(prev, b'=' | b'<' | b'>' | b'!') && next != b'=' && next != b'>' {
                        return (&raw[..i], Some(raw[i + 1..].trim()));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    (raw, None)
}

/// Emit the prologue that fills in omitted arguments: `if argN == null { argN = <default> }`.
/// The default is evaluated at call time inside the function, so it can use earlier parameters
/// and globals. An argument explicitly passed as `null` also takes the default.
/// Marks a `...rest` parameter in the defaults list (see `emit_default_prologue`).
const REST_MARKER: &str = "\u{0}rest";

/// Parameter names of every top-level `fn` / `async fn` in the file, by function name.
fn scan_signatures(lines: &[(usize, String)]) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for (line_no, raw) in lines {
        let line = raw.trim();
        if (line.starts_with("fn ") || line.starts_with("async fn ")) && line.contains(')') {
            if let Ok((name, params, _)) = parse_function_signature_full(line, *line_no) {
                out.insert(name, params);
            }
        }
    }
    out
}

/// `name = value` as a call argument -> (name, value)
fn split_keyword_arg(arg: &str) -> Option<(String, String)> {
    let (lhs, rhs) = split_default(arg.trim());
    let rhs = rhs?;
    let lhs = lhs.trim();
    if is_valid_name(lhs) && !rhs.is_empty() {
        Some((lhs.to_string(), rhs.to_string()))
    } else {
        None
    }
}

/// Put keyword arguments (`f(b = 1, a = 10)`) into parameter order. Skipped parameters become
/// `null`, which the callee's defaults treat as "not passed".
fn reorder_keyword_args(
    name: &str,
    args: Vec<String>,
    state: &CompilerState,
    line_no: usize,
) -> Result<Vec<String>, VmError> {
    let parsed: Vec<Option<(String, String)>> = args.iter().map(|a| split_keyword_arg(a)).collect();
    if parsed.iter().all(|p| p.is_none()) {
        return Ok(args);
    }
    let params = state.signatures.get(name).ok_or_else(|| {
        VmError::parse_error_simple(format!(
            "Line {}: keyword arguments need a function declared with `fn` in this file (`{}` is not)",
            line_no, name
        ))
    })?;
    let mut slots: Vec<Option<String>> = vec![None; params.len()];
    let mut next_positional = 0usize;
    let mut seen_keyword = false;
    for (arg, kw) in args.into_iter().zip(parsed) {
        match kw {
            None => {
                if seen_keyword {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: positional argument after keyword argument in call to `{}`",
                        line_no, name
                    )));
                }
                if next_positional >= slots.len() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: too many arguments in call to `{}`",
                        line_no, name
                    )));
                }
                slots[next_positional] = Some(arg);
                next_positional += 1;
            }
            Some((key, value)) => {
                seen_keyword = true;
                let Some(index) = params.iter().position(|p| *p == key) else {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: `{}` has no parameter named `{}`",
                        line_no, name, key
                    )));
                };
                if slots[index].is_some() {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {}: parameter `{}` of `{}` given twice",
                        line_no, key, name
                    )));
                }
                slots[index] = Some(value);
            }
        }
    }
    let used = slots.iter().rposition(|s| s.is_some()).map_or(0, |i| i + 1);
    Ok(slots[..used]
        .iter()
        .map(|s| s.clone().unwrap_or_else(|| "null".to_string()))
        .collect())
}

fn emit_default_prologue(
    defaults: &[(usize, String)],
    line_no: usize,
    state: &mut CompilerState,
    context: &mut CompileContext,
) -> Result<(), VmError> {
    for (index, expr) in defaults {
        let index = *index;
        if expr == REST_MARKER {
            // argN = slice(args, N): everything passed from position N on
            state.instructions.push(Instruction::Load("args".to_string()));
            state.instructions.push(Instruction::ConstNum(index as f64));
            state.instructions.push(Instruction::ConstNull);
            state
                .instructions
                .push(Instruction::CallBuiltin("slice".to_string(), 3));
            state.instructions.push(param_st(state.param_slots, index));
            continue;
        }
        state.instructions.push(param_ld(state.param_slots, index));
        state.instructions.push(Instruction::ConstNull);
        state.instructions.push(Instruction::Eq);
        let skip = state.instructions.len();
        state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
        compile_expr_str(expr, line_no, state, context)?;
        state.instructions.push(param_st(state.param_slots, index));
        let after = state.instructions.len();
        state.instructions[skip] = Instruction::JumpIfFalse(after);
    }
    Ok(())
}

/// Emit bytecode for `spawn func(arg0, arg1, …)` or `spawn func`.
/// Emits: [compile args] + SpawnCallDirect{target, arg_count}
/// This uses TRUE OS-thread parallel execution (v2.2+).
fn emit_spawn_call(
    body: &str,
    line_no: usize,
    state: &mut CompilerState,
    context: &CompileContext,
) -> Result<(), VmError> {
    if let Some((name, args)) = parse_call_expr(body) {
        // spawn func(a, b)  —  compile args, then SpawnCallDirect
        for arg in &args {
            compile_expr_str(arg, line_no, state, context)?;
        }
        let idx = state.instructions.len();
        if let Some(meta) = state.functions.get(&name) {
            state.instructions.push(Instruction::SpawnCallDirect {
                target: meta.start,
                arg_count: args.len(),
            });
        } else {
            // Forward reference — patch up after all functions compiled
            state.instructions.push(Instruction::SpawnCallDirect {
                target: usize::MAX,
                arg_count: args.len(),
            });
            state.pending_spawn_calls.push(PendingCall {
                instruction_index: idx,
                function_name: name,
                arg_count: args.len(),
                line_no,
            });
        }
    } else {
        // spawn func   (no args)
        let idx = state.instructions.len();
        if let Some(meta) = state.functions.get(body) {
            state.instructions.push(Instruction::SpawnCallDirect {
                target: meta.start,
                arg_count: 0,
            });
        } else {
            state.instructions.push(Instruction::SpawnCallDirect {
                target: usize::MAX,
                arg_count: 0,
            });
            state.pending_spawn_calls.push(PendingCall {
                instruction_index: idx,
                function_name: body.to_string(),
                arg_count: 0,
                line_no,
            });
        }
    }
    Ok(())
}

/// Builtins a pure function may call (speed plan B1, see `purity.rs` and docs/PURITY_RULES.md): the
/// result depends only on the arguments and nothing outside them changes. Allowlist: a builtin that is
/// not here (every I/O, time, random, environment, LLM, database builtin and anything added later)
/// makes its caller impure.
pub const PURE_BUILTINS: &[&str] = &[
    "len",
    "length",
    "contains",
    "index_of",
    "get",
    "copy",
    "reversed",
    "range",
    "type_of",
    "to_string",
    "to_int",
    "to_float",
    "keys",
    "values",
    "join",
    "split",
    "trim",
    "replace",
    "upper",
    "lower",
    "starts_with",
    "ends_with",
    "substr",
    "parse_int",
    "parse_float",
    "abs",
    "floor",
    "ceil",
    "round",
    "sqrt",
    "pow",
    "sin",
    "cos",
    "tan",
    "bit_and",
    "bit_or",
    "bit_xor",
    "bit_shl",
    "bit_shr",
    "bit_not",
    "min",
    "max",
    "concat",
    "str",
    "int",
    "float",
    "bool",
    "type",
    "isNaN",
    "isFinite",
    "substring",
    "indexOf",
    "repeat",
    "charAt",
    "charCodeAt",
    "slice",
    "includes",
    "sorted",
    "sum",
    "all",
    "any",
    "ord",
    "chr",
    "pad_left",
    "pad_right",
    "strip",
    "lstrip",
    "rstrip",
    "startsWith",
    "endsWith",
    "log",
    "log2",
    "log10",
    "exp",
    "cbrt",
    "trunc",
    "sign",
    "atan2",
    "hypot",
    "asin",
    "acos",
    "atan",
    "sinh",
    "cosh",
    "tanh",
    "degrees",
    "radians",
    "big",
    "factorial",
    "divmod",
    "idiv",
    "powmod",
    "isqrt",
    "bit_length",
    "gcd",
    "lcm",
    "hex",
    "bin",
    "oct",
    "capitalize",
    "title",
    "swapcase",
    "center",
    "zfill",
    "isdigit",
    "isalpha",
    "isalnum",
    "isspace",
    "isupper",
    "islower",
    "find",
    "rfind",
    "count",
    "mod",
    "rem",
    "push",
    "pop",
    "insert",
    "sort",
    "reverse",
];

pub(crate) const BUILTINS: &[&str] = &[
    "memo_stats",
    "print",
    "println",
    "len",
    "length",
    "push",
    "pop",
    "contains",
    "index_of",
    "get",
    "setdefault",
    "copy",
    "reversed",
    "range",
    "type_of",
    "to_string",
    "to_int",
    "to_float",
    "keys",
    "values",
    "sort",
    "reverse",
    "join",
    "split",
    "trim",
    "replace",
    "upper",
    "lower",
    "starts_with",
    "ends_with",
    "substr",
    "format",
    "parse_int",
    "parse_float",
    "abs",
    "floor",
    "ceil",
    "round",
    "sqrt",
    "pow",
    "sin",
    "cos",
    "tan",
    "random",
    "bit_and",
    "bit_or",
    "bit_xor",
    "bit_shl",
    "bit_shr",
    "min",
    "max",
    "math_eval",
    "math_eval_subst",
    "time_now",
    "sleep",
    "time_ms",
    "sleep_ms",
    "concat",
    "iterKeys",
    // insert (dict insert, alias for hash_map_insert)
    "insert",
    "hash_map_new",
    "hash_map_insert",
    "hash_map_get",
    "hash_map_contains",
    "hash_map_remove",
    "hash_map_size",
    "hash_map_keys",
    "hash_map_values",
    // assert builtins
    "assert_eq",
    "assert_ne",
    "assert_true",
    "assert_false",
    "assert_contains",
    "assert_nil",
    // Phase 1: Trit — balanced ternary
    "T_NEG",
    "T_ZERO",
    "T_POS",
    "trit_and",
    "trit_or",
    "trit_not",
    "trit_add",
    "trit_mul",
    "trit_to_int",
    "trit_from_int",
    "int_to_trit",
    "trit_to_str",
    "trit_word",
    "trit_word_to_int",
    // Phase 2: Fuzzy logic
    "fuzzy_and",
    "fuzzy_or",
    "fuzzy_not",
    "fuzzy_threshold",
    "fuzzy_combine",
    // Phase 3: Cognitive Signal
    "signal_create",
    "signal_value",
    "signal_confidence",
    "signal_reason",
    "signal_and",
    "signal_or",
    "signal_confident",
    "signal_uncertain",
    "signal_to_str",
    // Phase 4: Qubit — quantum simulation
    "qubit_create",
    "qubit_hadamard",
    "qubit_pauli_x",
    "qubit_pauli_z",
    "qubit_measure",
    "qubit_prob0",
    "qubit_prob1",
    "qubit_phase",
    "qubit_to_str",
    "qubit_entangle",
    // Phase 5: Tryte — 6-trit balanced ternary word
    "tryte_create",
    "tryte_from_int",
    "tryte_to_int",
    "tryte_to_str",
    "tryte_get",
    "tryte_set",
    "tryte_and",
    "tryte_or",
    "tryte_not",
    "tryte_add",
    "tryte_eq",
    "tryte_zero",
    "tryte_type",
    // type / conversion builtins
    "str",
    "int",
    "type",
    "String",
    "Number",
    "Boolean",
    "parseInt",
    "parseFloat",
    "isNaN",
    "isFinite",
    // string builtins
    "substring",
    "indexOf",
    "repeat",
    "charAt",
    "charCodeAt",
    // array builtins
    "slice",
    "includes",
    // Python-style: sorted, sum, enumerate, all, any, zip
    "sorted",
    "sum",
    "enumerate",
    "all",
    "any",
    "zip",
    // I/O
    "readFile",
    "writeFile",
    // time / network
    "system_time_ms",
    "thread_sleep_ms",
    "http_get",
    "http_post",
    "parse_json",
    "json_stringify",
    "json_pretty",
    "parse_csv",
    "to_csv",
    "to_yaml",
    "now",
    "parse_datetime",
    "format_datetime",
    // AI functions
    "ai_generate",
    "ai_embed",
    "ai_classify",
    "ai_extract",
    "ai_local_infer",
    "ai_provider_set",
    "ai_provider_get",
    "ai_cache_enable",
    "ai_cache_clear",
    // Native GGUF inference
    "llm_chat",
    "llm_ask",
    "llm_info",
    "llm_complete",
    "llm_embed",
    "ffi_open",
    "ffi_call",
    "ffi_close",
    "ffi_alloc",
    "ffi_free",
    "ffi_poke",
    "ffi_peek",
    "hex",
    "bin",
    "oct",
    "uuid",
    "dict_merge",
    "jwt_sign",
    "jwt_verify",
    "eval",
    "exec",
    "gui_open",
    "gui_win_new",
    "gui_win_add",
    "gui_win_get",
    "gui_win_set",
    "gui_win_items",
    "gui_win_wait",
    "gui_win_click",
    "gui_win_close",
    "gui_win_mode",
    "gui_message_box",
    "overlay_open",
    "overlay_close",
    "overlay_clear",
    "overlay_snapshot",
    "overlay_restore",
    "overlay_rect",
    "overlay_text",
    "overlay_present",
    "overlay_move",
    "overlay_pixel",
    "overlay_size",
    "voice_open",
    "voice_listen",
    "voice_dictation",
    "voice_close",
    "onnx_load",
    "onnx_info",
    "onnx_run",
    "onnx_close",
    "f32_pack",
    "f32_unpack",
    "f32_get",
    "f32_len",
    "parquet_write",
    "parquet_read",
    "parquet_read_columns",
    "parquet_schema",
    "fft",
    "ifft",
    "fft_mag",
    "dominant_freq",
    "image_read",
    "otsu_threshold",
    "trace_contours",
    "simplify_path",
    "join_contours",
    "resample_path",
    "path_length",
    "top_indices",
    "redis_connect",
    "redis_cmd",
    "redis_pipeline",
    "redis_close",
    "kafka_connect",
    "kafka_topics",
    "kafka_produce",
    "kafka_fetch",
    "kafka_offsets",
    "kafka_close",
    "conn_open",
    "conn_exec",
    "conn_script",
    "conn_query",
    "conn_load",
    "conn_close",
    "conn_engines",
    "sql_open",
    "sql_exec",
    "sql_query",
    "sql_close",
    "pg_connect",
    "pg_query",
    "pg_exec",
    "pg_close",
    "mysql_connect",
    "mysql_query",
    "mysql_exec",
    "mysql_ping",
    "mysql_close",
    "tls_listen",
    "tls_accept",
    "tcp_listen",
    "tcp_accept",
    "tcp_connect",
    "sock_send",
    "sock_recv",
    "sock_recv_line",
    "sock_addr",
    "sock_peer",
    "sock_close",
    "tcp_connect_tls",
    "tls_error",
    "udp_bind",
    "udp_send",
    "udp_recv",
    "ws_connect",
    "ws_accept",
    "ws_send",
    "ws_recv",
    "ws_close",
    "ord",
    "chr",
    "pad_left",
    "pad_right",
    "repeat",
    "strip",
    "lstrip",
    "rstrip",
    "startsWith",
    "endsWith",
    "base64_encode",
    "base64_decode",
    "hmac_sha256",
    "float",
    "bool",
    "log",
    "log2",
    "log10",
    "exp",
    "cbrt",
    "trunc",
    "sign",
    "atan2",
    "hypot",
    "asin",
    "acos",
    "atan",
    "sinh",
    "cosh",
    "tanh",
    "degrees",
    "radians",
    "__iter_pairs",
    "big",
    "factorial",
    "divmod",
    "idiv",
    "powmod",
    "isqrt",
    "bit_length", // arbitrary-precision integers
    "gcd",
    "lcm",
    "mean",
    "median",
    "variance",
    "stdev",
    "pvariance",
    "pstdev",
    "env",
    "args",
    "exit",
    "sleep",
    "assert",
    "set",
    "delete",
    "insert",
    "gc_stats",
    "jit_stats",
    "instanceof",
    "dict_from_pairs",
    "mutex_new",
    "mutex_get",
    "mutex_set",
    "mutex_add",
    "mutex_free",
    "uncertain",
    "unc_value",
    "unc_margin",
    "unc_lo",
    "unc_hi",
    "gauss",
    "unc_sigma",
    "prob_gt",
    "prob_lt",
    // Ghost Agent (web search + local LLM)
    "ghost_ask",
    "ghost_smart_solve",
    // RLM — Reasoning Language Models (DeepSeek-R1, QwQ)
    "rlm_think",
    "rlm_answer",
    "rlm_thinking",
    // Native Think Engine — 100% Killer-native reasoning
    "native_think",
    // Ghost-108 — parallel multi-agent search, fastest wins
    "ghost_108",
    // KhLM — Killer Hybrid Language Model unified router
    "khlm_ask",
    "khlm_ask_model",
    // KhLM prefetch — background pre-warm cache for instant khlm_ask returns
    "khlm_prefetch",
    // LLM-as-RLM — any LLM becomes a reasoning model via chain-of-thought prompt
    "llm_reason",
    "llm_reason_answer",
    // User-composable building blocks — create your own LLM/RLM/KhLM in Killer code
    "khlm_classify",  // classify question: "math" | "factual" | "reasoning"
    "khlm_run",       // custom pipeline: "web" | "rlm" | "web+rlm" | "auto"
    "llm_parallel",   // run N questions in parallel → List<String>
    "rlm_synthesize", // give RLM your own context → synthesized answer
    // KORE — Killer Optimized Record Exchange file format
    "kore_write",    // kore_write(path, schema, data) → String
    "kore_read",     // kore_read(path) → String (JSON)
    "kore_read_col", // kore_read_col(path, col_name) → String (JSON array)
    "kore_info",     // kore_info(path) → String (metadata)
    // Nova — KORE-B columnar + LZ77 (smallest + fastest, pure Rust stdlib)
    "nova_write",        // nova_write(csv_path, out_path) → Bool
    "nova_info",         // nova_info(path) → String (metadata)
    "nova_read_col",     // nova_read_col(path, col_name) → Array
    "nova_read_all",     // nova_read_all(path) → Map {col→Array}
    "nova_stats",        // nova_stats(path, col_name) → Map {count,min,max,sum,mean,nulls,unique}
    "nova_filter",       // nova_filter(path, col_name, value) → Array of matching row indices
    "nova_to_csv",       // nova_to_csv(kore, csv)   → Bool
    "nova_to_json",      // nova_to_json(kore, json) → Bool
    "nova_to_tsv",       // nova_to_tsv(kore, tsv)   → Bool
    "nova_from_json",    // nova_from_json(json, kore) → Bool
    "nova_from_tsv",     // nova_from_tsv(tsv, kore)   → Bool
    "nova_from_xml",     // nova_from_xml(xml, kore)         → Bool
    "nova_to_xml",       // nova_to_xml(kore, xml)           → Bool
    "nova_to_ndjson",    // nova_to_ndjson(kore, ndjson)     → Bool
    "nova_from_ndjson",  // nova_from_ndjson(ndjson, kore)   → Bool
    "nova_to_avro",      // nova_to_avro(kore, avro)         → Bool
    "nova_from_avro",    // nova_from_avro(avro, kore)       → Bool
    "nova_to_parquet",   // nova_to_parquet(kore, parquet)   → Bool
    "nova_from_parquet", // nova_from_parquet(parquet, kore) → Bool
    "nova_auto_convert", // nova_auto_convert(src, dst)      → Bool  (dot-to-dot syntax)
    "nova_compress",     // nova_compress(src, dst)          → Bool  (.compress. syntax)
    "nova_decompress",   // nova_decompress(src, dst)        → Bool  (.decompress. syntax)
    // Nova Galaxy Engine v1 — Polyglot @lang{} runtime
    "polyglot_exec",      // polyglot_exec(lang, code)        → String
    "polyglot_list",      // polyglot_list()                  → String (detected runtimes)
    "polyglot_check",     // polyglot_check(lang)             → Bool
    "polyglot_run",       // polyglot_run(lang, code)         → {stdout, stderr, code}
    "polyglot_exec_args", // polyglot_exec_args(lang, code, "a,b", a, b) → String (@lang(a, b) { })
    // AI Assassin Assist Layer
    "nova_assist_log",
    "nova_assist_status",
    "nova_assist_debug",
    "nova_assist_optimize",
    "nova_assist_enable",
    "nova_assist_disable",
    "nova_assist_set_budget",
    "nova_assist_set_log",
    "nova_assist_clear",
    // E: HTTP Client builtins
    "http_get",       // http_get(url)                    → String
    "http_post",      // http_post(url, body)             → String
    "http_post_json", // http_post_json(url, json)        → String
    "http_head",      // http_head(url)                   → String (headers)
    "http_status",    // http_status(url)                 → Number (200/404/etc)
    "http_download",  // http_download(url, path)         → String
    // A: Streaming polyglot output
    "polyglot_stream", // polyglot_stream(lang, code)      → String (streams+returns)
    // B: Vector Memory
    "vmem_store",         // vmem_store(key, text)            → String
    "vmem_recall",        // vmem_recall(key)                 → String
    "vmem_search",        // vmem_search(query, topk?)        → String
    "vmem_forget",        // vmem_forget(key)                 → String
    "vmem_list",          // vmem_list()                      → String
    "vmem_stats",         // vmem_stats()                     → String
    "vmem_clear",         // vmem_clear()                     → String
    "vmem_set_threshold", // vmem_set_threshold(f)            → String
    // C: KhLM Tool Calling
    "tool_register",    // tool_register(name, desc)        → String
    "tool_call",        // tool_call(name, args...)         → String
    "tool_list",        // tool_list()                      → String
    "khlm_with_tools",  // khlm_with_tools(prompt)         → String
    "khlm_tool_status", // khlm_tool_status()              → String
    "khlm_tool_clear",  // khlm_tool_clear()               → String
    // KhLM-Polyglot: 5-tier AI router (CAG → LLM → RLM → Ghost-108)
    "khlm_debug",       // khlm_debug(code, lang, error?)   → String
    "khlm_suggest",     // khlm_suggest(code, lang)         → String
    "khlm_explain",     // khlm_explain(code, lang)         → String
    "khlm_fix",         // khlm_fix(code, error, lang)      → String
    "khlm_translate",   // khlm_translate(code, from, to)   → String
    "khlm_status",      // khlm_status()                    → String
    "khlm_set_llm",     // khlm_set_llm(provider, key, mdl) → String
    "khlm_set_rlm",     // khlm_set_rlm(model_path)         → String
    "khlm_cache_clear", // khlm_cache_clear()               → String
    // File system
    "nova_file_read",
    "nova_file_write",
    "nova_file_append",
    "nova_file_exists",
    "nova_file_delete",
    "nova_file_size",
    "nova_dir_list",
    "nova_dir_exists",
    "nova_dir_create",
    // KORE data operations
    "nova_select",
    "nova_drop_col",
    "nova_rename_col",
    "nova_add_col",
    "nova_head",
    "nova_tail",
    "nova_sort",
    "nova_merge",
    "nova_join",
    "nova_group_by",
    "nova_distinct",
    "nova_sample",
    "nova_filter_op",
    "nova_fill",
    "nova_read_lines",
    "nova_multi_filter",
    "nova_cast",
    "nova_concat",
    "nova_show",
    // Excel and ORC formats
    "nova_to_xlsx",
    "nova_from_xlsx",
    "nova_to_orc",
    "nova_from_orc",
    // ── IMAGINATION ENGINE — think beyond, counterfactual, conceptual bridges ──
    "imagine",
    "imagine_what_if",
    "imagine_connect",
    "imagine_beyond",
    "imagine_self",
    // ── AFFECT ENGINE — emotional state, feelings, colored responses ──────────
    "affect_sense",
    "affect_state",
    "affect_color",
    "affect_reset",
    "affect_set",
    // ── GUARDIAN ENGINE — Human Protection Principle (Sai Arun Kumar Katherashala)
    "guardian_check",
    "guardian_principles",
    "guardian_status",
    // Prose Engine
    "khlm_write",
    // Vision Engine
    "image_load",
    "image_describe",
    "khlm_vision",
    // ── KALA (काल) — Brand aliases (thin wrappers over KhLM engine) ──────────
    "kala_ask",
    "kala_think",
    "kala_write",
    "kala_vision",
    "kala_describe",
    "kala_debug",
    "kala_suggest",
    "kala_explain",
    "kala_fix",
    "kala_translate",
    "kala_imagine",
    "kala_what_if",
    "kala_feel",
    "kala_guard",
    "kala_status",
    "kala_set_llm",
    "kala_prefetch",
    // Kala Chat UI server
    "kala_serve",
    // Kala Generator — image & video generation
    "kala_generate_image",
    "kala_generate_video",
    // ── Compression builtins ──
    "compress",       // compress(text, algo) → String     algo: "rle"|"lz77"|"nova"
    "decompress",     // decompress(data, algo) → String
    "b64_encode",     // b64_encode(text) → String
    "b64_decode",     // b64_decode(b64) → String
    "hex_encode",     // hex_encode(text) → String
    "hex_decode",     // hex_decode(hex) → String
    "compress_ratio", // compress_ratio(orig, comp) → Number
    "compress_info",  // compress_info(text) → Dict
    // ── Debug Intelligence builtins ──
    "debug_check",        // debug_check(code) → Array of issues
    "auto_fix",           // auto_fix(code) → Array of fix candidates
    "explain_error",      // explain_error(msg, ctx?) → String
    "suggest_refactor",   // suggest_refactor(code) → Array
    "auto_test",          // auto_test(code) → String
    "perf_profile",       // perf_profile(code) → Array of hints
    "ai_pair",            // ai_pair(task) → String
    "killer_debug_agent", // killer_debug_agent(code) → Dict
    "watch_value",        // watch_value(expr, val) → Null (debug intelligence)
    "watch_report",       // watch_report() → String
    // ── Linter builtins ──
    "lint", // lint(code) → String report
    // ── Production Module (regex, help, db, fmt, lint) ──
    "regex_match",
    "regex_find",
    "regex_find_all",
    "regex_replace",
    "regex_split",
    "regex_test",
    "help",
    "help_search",
    "help_list",
    "db_open",
    "db_get",
    "db_set",
    "db_delete",
    "db_keys",
    "db_keys_prefix",
    "db_count",
    "db_close",
    "db_drop",
    "fmt",
    "fmt_file",
    "lint_code",
    "lint_file",
    // ── 10x Module (package manager, LSP, DAP, docs) ──
    "pkg_init",
    "pkg_add",
    "pkg_remove",
    "pkg_list",
    "pkg_resolve",
    "pkg_install",
    "pkg_info",
    "pkg_search",
    "pkg_publish",
    "pkg_version",
    "lsp_start",
    "lsp_stop",
    "lsp_analyze",
    "lsp_complete",
    "lsp_hover",
    "lsp_format",
    "dap_start",
    "dap_break",
    "dap_remove_break",
    "dap_step",
    "dap_next",
    "dap_continue",
    "dap_vars",
    "dap_stack",
    "dap_eval",
    "dap_stop",
    "dap_list_breaks",
    "docs_generate",
    "docs_serve",
    "docs_search",
    "docs_api",
    "docs_export",
    // ── Improve Module (errors, imports, watch, stack, REPL, perf, doc comments) ──
    "error_enhance",
    "suggest",
    "import",
    "import_list",
    "import_clear",
    "watch",
    "watch_dir",
    "stack_push",
    "stack_pop",
    "stack_trace",
    "stack_clear",
    "repl_complete",
    "repl_complete_sig",
    "bench_run",
    "bench_all",
    "bench_save",
    "bench_compare",
    "doc_parse",
    "doc_check",
    "ui_core_version",
    "ui_headless_tick",
    "ui_headless_snapshot_json",
    "ui_health",
    "ui_help",
    "ui_native_window",
    // ── Android Modules ──
    "mic_status",
    "service_is_running",
    "secure_encrypt",
    "secure_decrypt",
    "secure_hash",
    "secure_hash_file",
    "secure_random_bytes",
    "secure_pin_set",
    "secure_pin_verify",
    "secure_pin_is_set",
    "secure_lock",
    "secure_is_locked",
    "secure_unlock",
    "secure_check_integrity",
    "evidence_hash",
    "secure_wipe_recordings",
    // ── File I/O aliases ──
    "file_read",
    "file_write",
    "file_exists",
    "file_delete",
    "file_append",
    "readFile",
    "writeFile",
    // Interactive I/O
    "readline",
    "readline_prompt",
    // ── v2.3: OS-Level Primitives ──
    "bit_not",
    "bit_rotl",
    "bit_rotr",
    "to_integer",
    "to_bytes",
    "to_pointer",
    "bytes_new",
    "bytes_len",
    "bytes_get",
    "bytes_set",
    "bytes_slice",
    "bytes_from_str",
    "bytes_to_str",
    "bytes_concat",
    "bytes_fill",
    "ptr_new",
    "ptr_to_int",
    "ptr_offset",
    "mem_read_u8",
    "mem_read_u16",
    "mem_read_u32",
    "mem_read_u64",
    "mem_write_u8",
    "mem_write_u16",
    "mem_write_u32",
    "mem_write_u64",
    "volatile_read_u8",
    "volatile_read_u16",
    "volatile_read_u32",
    "volatile_read_u64",
    "volatile_write_u8",
    "volatile_write_u16",
    "volatile_write_u32",
    "volatile_write_u64",
    "io_port_in_u8",
    "io_port_in_u16",
    "io_port_out_u8",
    "io_port_out_u16",
    "sha256",
    "sha256_bytes",
    "mmap_alloc",
    "mmap_free",
    "mmap_write",
    "mmap_read",
    "mmap_exec",
    "int_to_bytes_le",
    "int_to_bytes_be",
    "bytes_to_int_le",
    "bytes_to_int_be",
    "cli_args",
    "env_get",
    "env_set",
    "process_exit",
    "errno",
    "sizeof",
    "alignof",
    "atomic_load",
    "atomic_store",
    "atomic_cas",
    "atomic_add",
    "interrupts_disable",
    "interrupts_enable",
    "wfi",
    "fence",
    "disk_read_block",
    "disk_write_block",
    "page_alloc",
    "page_free",
    "page_map",
    // v2.3: OS-level hardware primitives
    "cpuid",
    "rdtsc",
    "gdt_encode",
    "idt_encode",
    "call_native",
    // Standard-library builtins that were implemented in builtin.rs but not callable from scripts
    "appendFile",
    "async_all",
    "async_await",
    "async_chain",
    "async_map",
    "async_race",
    "async_reject",
    "async_resolve",
    "async_sleep",
    "async_spawn",
    "async_timeout",
    "await_future",
    "chan_close",
    "chan_new",
    "chan_poll",
    "chan_recv",
    "chan_send",
    "chan_try_recv",
    "date_add",
    "date_day",
    "date_diff",
    "date_format",
    "date_month",
    "date_now",
    "date_parse",
    "date_year",
    "deleteFile",
    "entries",
    "fileCopy",
    "fileExists",
    "fileSize",
    "filter",
    "http_delete",
    "http_get_json",
    "http_patch",
    "http_put",
    "http_with_headers",
    "join_thread",
    "json_encode",
    "json_parse",
    "listDir",
    "map",
    "mkdir",
    "parallel_map",
    "pathBasename",
    "pathDirname",
    "pathExtension",
    "pathJoin",
    "readBytes",
    "reduce",
    "renameFile",
    "set_add",
    "set_clear",
    "set_difference",
    "set_from_array",
    "set_has",
    "set_intersection",
    "set_new",
    "set_remove",
    "set_size",
    "set_to_array",
    "set_union",
    "spawn_thread",
    "timestamp",
    "writeBytes",
    // text helpers (src/text_methods.rs)
    "capitalize",
    "title",
    "swapcase",
    "center",
    "zfill",
    "isdigit",
    "isalpha",
    "isalnum",
    "isspace",
    "isupper",
    "islower",
    "splitlines",
    "find",
    "rfind",
    "count",
    "mod",
    "rem", // floor modulo / truncated remainder
];

/// Every name the compiler turns into a `CallBuiltin`: the core list, the library modules
/// (`net_ai::is_builtin`: vec, rag, embed, log, iter, stdio, serve, ...) and the id table.
fn is_registered_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
        || crate::net_ai::is_builtin(name)
        || crate::builtin::BUILTIN_ID_TABLE.iter().any(|(n, _)| *n == name)
}

/// A function named `name` visible from the code being compiled: the innermost enclosing
/// function's nested definition wins over outer ones, then the global registry.
fn lookup_scoped_function<'a>(state: &'a CompilerState, name: &str) -> Option<&'a FunctionMeta> {
    for n in (1..=state.fn_scope.len()).rev() {
        if let Some(meta) = state
            .functions
            .get(&format!("{}/{}", state.fn_scope[..n].join("/"), name))
        {
            return Some(meta);
        }
    }
    state.functions.get(name)
}

/// ` -- did you mean `x`?` from the script's own functions and the builtins, or nothing.
fn suggest_function(state: &CompilerState, name: &str) -> String {
    let user = state.functions.keys().filter(|k| !k.contains('/')).map(String::as_str);
    crate::hints::did_you_mean(name, user.chain(BUILTINS.iter().copied()))
}

fn patch_pending_calls(state: &mut CompilerState) -> Result<(), VmError> {
    // All built-in function names recognised by BuiltinFunctions::call()
    // AI functions, stdlib, and core built-ins are all listed here so that
    // patch_pending_calls emits CallBuiltin instead of failing.

    for pending in &state.pending_calls {
        // `next`/`has_next` are generator builtins, but only when the script has no function of
        // that name (they are common words)
        let generator_builtin = matches!(pending.function_name.as_str(), "next" | "has_next")
            && !state.functions.contains_key(&pending.function_name);
        // the bigint builtins use common names: a function of the same name in the script wins
        let user_override = matches!(
            pending.function_name.as_str(),
            "big" | "factorial" | "divmod" | "idiv" | "powmod" | "isqrt" | "bit_length" | "mod" | "rem"
        ) && state.functions.contains_key(&pending.function_name);
        if (generator_builtin
            || pending.function_name == "__dl"
            || BUILTINS.contains(&pending.function_name.as_str())
            || crate::net_ai::is_builtin(&pending.function_name))
            && !user_override
        {
            // -- Nova Galaxy: emit native opcodes instead of CallBuiltin ------
            let native_instr: Option<Instruction> = match pending.function_name.as_str() {
                // Phase A: Trit native ALU opcodes
                "T_POS" => Some(Instruction::ConstTrit(1)),
                "T_NEG" => Some(Instruction::ConstTrit(-1)),
                "T_ZERO" => Some(Instruction::ConstTrit(0)),
                "trit_and" => Some(Instruction::TritAnd),
                "trit_or" => Some(Instruction::TritOr),
                "trit_not" => Some(Instruction::TritNot),
                "trit_add" => Some(Instruction::TritAdd),
                "trit_mul" => Some(Instruction::TritMul),
                "int_to_trit" => Some(Instruction::IntToTrit),
                "trit_from_int" => Some(Instruction::IntToTrit),
                "trit_to_int" => Some(Instruction::TritToInt),
                // Phase B: Signal fast-path opcodes
                "signal_value" => Some(Instruction::SignalGetValue),
                "signal_confidence" => Some(Instruction::SignalGetConfidence),
                "signal_reason" => Some(Instruction::SignalGetReason),
                // Phase C: Qubit native gate opcodes
                "qubit_hadamard" => Some(Instruction::QubitHadamard),
                "qubit_pauli_x" => Some(Instruction::QubitPauliX),
                "qubit_measure" => Some(Instruction::QubitMeasure),
                // Phase D: Fuzzy float native opcodes
                "fuzzy_and" => Some(Instruction::FuzzyAnd),
                "fuzzy_or" => Some(Instruction::FuzzyOr),
                "fuzzy_not" => Some(Instruction::FuzzyNot),
                // Phase E: Tryte native ALU opcodes
                "tryte_and" => Some(Instruction::TryteAnd),
                "tryte_or" => Some(Instruction::TryteOr),
                "tryte_not" => Some(Instruction::TryteNot),
                "tryte_add" => Some(Instruction::TryteAdd),
                _ => None,
            };
            if let Some(instr) = native_instr {
                state.instructions[pending.instruction_index] = instr;
                continue;
            }
            state.instructions[pending.instruction_index] =
                Instruction::CallBuiltin(pending.function_name.clone(), pending.arg_count);
            continue;
        }

        let Some(meta) = state.functions.get(&pending.function_name) else {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unknown function `{}`{}",
                pending.line_no,
                pending.function_name,
                suggest_function(state, &pending.function_name)
            )));
        };

        state.instructions[pending.instruction_index] = Instruction::Call {
            target: meta.start,
            arg_count: pending.arg_count,
        };
    }

    // a `RangeInit` shortcut only stands in front of the builtin `range`: a script function of
    // that name is called as usual
    for pending in &state.pending_calls {
        if pending.function_name == "range" && pending.instruction_index > 0 {
            let before = pending.instruction_index - 1;
            if matches!(state.instructions[before], Instruction::RangeInit { .. })
                && !matches!(&state.instructions[pending.instruction_index], Instruction::CallBuiltin(name, _) if name == "range")
            {
                state.instructions[before] = Instruction::Nop;
            }
        }
    }

    // v2.2: patch SpawnCallDirect forward references
    for pending in &state.pending_spawn_calls {
        let Some(meta) = state.functions.get(&pending.function_name) else {
            return Err(VmError::parse_error_simple(format!(
                "Line {}: unknown function `{}` in spawn{}",
                pending.line_no,
                pending.function_name,
                suggest_function(state, &pending.function_name)
            )));
        };
        state.instructions[pending.instruction_index] = Instruction::SpawnCallDirect {
            target: meta.start,
            arg_count: pending.arg_count,
        };
    }
    Ok(())
}

fn extract_keyword_condition<'a>(line: &'a str, keyword: &str, line_no: usize) -> Result<&'a str, VmError> {
    let prefix = keyword.to_string();
    if !line.starts_with(&prefix) {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: expected `{}` statement",
            line_no, keyword
        )));
    }

    let rest = line[prefix.len()..].trim();

    // Accept both `if (cond)` and `if cond` — strip optional outer parens
    let condition = if rest.starts_with('(') && rest.ends_with(')') {
        // Check balanced: only strip if the opening ( matches the closing )
        let inner = &rest[1..rest.len() - 1];
        let mut depth = 0i32;
        let mut balanced = true;
        for ch in inner.chars() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        balanced = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if balanced {
            inner.trim()
        } else {
            rest
        }
    } else {
        rest
    };

    if condition.is_empty() {
        return Err(VmError::parse_error_simple(format!(
            "Line {}: `{}` requires a condition",
            line_no, keyword
        )));
    }

    Ok(condition)
}

/// Strip trailing `-- …` from a line, only outside `"…"` strings.
/// Note: `//` is the integer-division operator (like Python), NOT a comment.
/// Use `--` for inline comments instead.
fn strip_trailing_line_comment(content: &str) -> &str {
    let mut in_str = false;
    let mut in_sq = false; // inside a single-quoted run (kept conservative: never strip there)
    let end;
    let bytes = content.as_bytes();
    let mut j = 0;
    loop {
        if j >= bytes.len() {
            end = content.len();
            break;
        }
        match bytes[j] {
            b'\\' if in_str => {
                j += 2; // skip the escaped character (e.g. `\"`)
                continue;
            }
            b'"' => in_str = !in_str,
            39 if !in_str => in_sq = !in_sq, // single quote
            // Python-style trailing `# comment`: only after whitespace and some code, so `#[derive]`
            // attributes, `#include` lines and quoted '#' characters are left alone.
            b'#' if !in_str
                && !in_sq
                && j > 0
                && bytes[j - 1].is_ascii_whitespace()
                && !content[..j].trim().is_empty() =>
            {
                end = j;
                break;
            }
            b'-' if !in_str && j + 1 < bytes.len() && bytes[j + 1] == b'-' => {
                end = j;
                break;
            }
            b'/' if !in_str && j + 1 < bytes.len() && bytes[j + 1] == b'/' => {
                end = j;
                break;
            }
            _ => {}
        }
        j += 1;
    }
    content[..end].trim()
}

// --- Nova Galaxy Engine v1: @lang{} Pre-processor ----------------------------
//
// Problem: normalize_lines() splits ALL { and } onto their own lines, which
// destroys embedded foreign-language code (e.g. Go requires `{` on the same
// line as `func`).
//
// Solution: walk the raw source BEFORE normalize_lines() and replace every
//   @lang { … }      or     name = @lang { … }
// block with a single synthetic line:
//   polyglot_exec("lang", "escaped_code")   or
//   name = polyglot_exec("lang", "escaped_code")
//
// The synthetic line is safe because the code is inside a quoted string,
// which normalize_lines() leaves intact.

/// Pre-process indentation-based Killer syntax into brace-delimited form.
///
/// Handles:
/// - `--` and `//` line comments (full-line ones converted to `#` so normalize_lines can skip them)
/// - Indentation-based block delimiters (Python-style offside rule → `{ }`)
///
/// Block openers: `kfn`, `fn`, `async kfn`, `async fn`, `if`, `else if`,
///                `else`, `while`, `for ... in ...`, `for ... of ...`
/// The source is considered indentation-based when it contains `kfn` or `fn`
/// declarations WITHOUT an opening brace on/after the signature line.
/// Top-level scripts (no `fn`/`kfn`) always run the offside pass so Python-style
/// `if` / `while` / `for` with indented bodies get `{` / `}` inserted.
fn preprocess_indentation(source: &str) -> String {
    preprocess_indentation_mapped(source).0
}

/// [`preprocess_indentation`] plus, for every output line, the index of the input line it came from.
fn preprocess_indentation_mapped(source: &str) -> (String, Vec<usize>) {
    // Fast-path: if the source already uses braces (brace-style), return unchanged.
    // We detect this by checking if any `kfn`/`fn` line is immediately followed
    // by a `{` (either same-line inline or on the very next non-empty line).
    {
        let mut lines_iter = source.lines().peekable();
        let mut has_brace_style = false;
        while let Some(line) = lines_iter.next() {
            let t = line.trim();
            if t.starts_with("kfn ")
                || t.starts_with("fn ")
                || t.starts_with("async kfn ")
                || t.starts_with("async fn ")
            {
                // Check same-line brace
                if t.ends_with('{') || t.contains(") {") {
                    has_brace_style = true;
                    break;
                }
                // Check next non-empty line
                let mut found_brace = false;
                for next_line in lines_iter.by_ref() {
                    let nt = next_line.trim();
                    if nt.is_empty() {
                        continue;
                    }
                    if nt == "{" {
                        found_brace = true;
                    }
                    break;
                }
                if found_brace {
                    has_brace_style = true;
                    break;
                }
            }
        }
        // Only skip the offside-rule pass when every `fn`/`kfn` already uses `{` — so brace-style
        // projects stay byte-identical (aside from comment stripping).
        //
        // Scripts with **no** `fn`/`kfn` used to hit `!has_fn` and skip indentation conversion too,
        // which broke Python-style `if` / `while` / `for` with multi-line bodies at top level.
        if has_brace_style {
            let cleaned: String = source
                .lines()
                .map(|l| {
                    let t = l.trim();
                    if t.starts_with("--") || t.starts_with("//") {
                        "#".to_string()
                    } else {
                        strip_trailing_line_comment(l).to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            // one output line per input line
            let n = source.lines().count().max(1);
            return (cleaned, (0..n).collect());
        }
    }

    // ---- Indentation-based mode ----
    // First pass: strip `--` / `//` comments and collect (indent_level, content) pairs.
    let raw_lines: Vec<(usize, &str)> = source
        .lines()
        .map(|line| {
            let indent = line.len() - line.trim_start().len();
            let content = line.trim();
            (indent, content)
        })
        .collect();

    // Helpers to check if a line is a block opener
    fn is_block_opener(s: &str) -> bool {
        let t = s.trim();
        t.starts_with("kfn ")
            || t.starts_with("fn ")
            || t.starts_with("async kfn ")
            || t.starts_with("async fn ")
            || t.starts_with("if ")
            || t.starts_with("if(")
            || t == "else"
            || t.starts_with("else if ")
            || t.starts_with("else if(")
            || t.starts_with("elif ")
            || t.starts_with("while ")
            || t.starts_with("while(")
            || t == "try"
            || t == "finally"
            || t == "catch"
            || t.starts_with("catch ")
            || (t.starts_with("for ") && (t.contains(" in ") || t.contains(" of ")))
    }

    /// True if this line already opens a `{` block (`if x {`, `fn f() {`, …). Offside `{` insertion
    /// and indent stack must be skipped so we do not double-close with synthetic `}`.
    fn line_already_has_block_brace(s: &str) -> bool {
        let t = s.trim_end();
        t.ends_with('{') || t.contains(") {") || t.contains("){")
    }

    fn is_fn_signature_opener(s: &str) -> bool {
        let t = s.trim();
        t.starts_with("kfn ") || t.starts_with("fn ") || t.starts_with("async kfn ") || t.starts_with("async fn ")
    }

    // Second pass: insert `{` and `}` based on indentation changes.
    // Strategy (like Python's offside rule):
    //   - Maintain a stack of indent levels that opened blocks.
    //   - When a block-opener line is seen, the NEXT non-empty line's indent
    //     defines the block indent. Push that indent, emit `{`.
    //   - When current indent < top of stack, pop and emit `}` until stacks match.
    let mut out_lines: Vec<String> = Vec::new();
    let mut out_src: Vec<usize> = Vec::new(); // input line index of each entry of `out_lines`
    let mut indent_stack: Vec<usize> = vec![0]; // base indent = 0

    // We need to look ahead one line to determine block indent after an opener.
    let n = raw_lines.len();
    let mut i = 0;

    while i < n {
        let (indent, content) = raw_lines[i];

        // Skip blank lines
        if content.is_empty() {
            i += 1;
            continue;
        }

        // Strip full-line `--` / `//` comments
        if content.starts_with("--") || content.starts_with("//") {
            i += 1;
            continue;
        }

        // Inline `--` or `//` on a code line: strip from first marker not inside string
        let content = strip_trailing_line_comment(content);

        if content.is_empty() {
            i += 1;
            continue;
        }

        // Close blocks if we've de-dented
        while indent < *indent_stack.last().unwrap_or(&0) {
            indent_stack.pop();
            out_lines.push("}".to_string());
            out_src.push(i);
        }

        // Emit the content line
        out_lines.push(content.to_string());
        out_src.push(i);

        // If this is a block-opener, find the next non-empty non-comment line's indent
        // and push that as the new block indent, emitting `{` for Python-style bodies only.
        if is_block_opener(content) {
            if line_already_has_block_brace(content) {
                // Brace-delimited block — not offside.
            } else if is_fn_signature_opener(content)
                && (paren_depth_net(content) != 0 || square_bracket_depth(content) != 0)
            {
                // `kfn name(` continues on the next lines — do not inject `{` before `)` closes.
            } else if control_flow_skip_synthetic_open_brace(content, &raw_lines, i) {
                // `if (` / `if expr` + `&& …` / `for v of a[` … — header spans lines; do not inject `{` yet.
            } else {
                let mut next_indent = indent + 2; // default if no lookahead found
                for look in (i + 1)..n {
                    let (li, lc) = raw_lines[look];
                    if lc.is_empty() || lc.starts_with("--") || lc.starts_with("//") {
                        continue;
                    }
                    let lc_trimmed = strip_trailing_line_comment(lc);
                    if lc_trimmed.is_empty() {
                        continue;
                    }
                    next_indent = li;
                    break;
                }
                if next_indent > indent {
                    indent_stack.push(next_indent);
                    out_lines.push("{".to_string());
                    out_src.push(i);
                }
            }
            // else: no body (definition with no body follows — edge case, skip brace)
        }

        i += 1;
    }

    // Close any remaining open blocks
    while indent_stack.len() > 1 {
        indent_stack.pop();
        out_lines.push("}".to_string());
        out_src.push(n.saturating_sub(1));
    }

    if out_src.is_empty() {
        out_src.push(0);
    }
    (out_lines.join("\n"), out_src)
}

/// Pre-process @lang{} blocks before normalize_lines().
fn preprocess_polyglot(source: &str) -> String {
    preprocess_polyglot_mapped(source).0
}

/// [`preprocess_polyglot`] plus, for every output line, the index of the input line it came from
/// (a whole `@lang { ... }` block collapses onto the line that opens it).
fn preprocess_polyglot_mapped(source: &str) -> (String, Vec<usize>) {
    let src_lines: Vec<&str> = source.lines().collect();
    let mut out = String::new();
    let mut map: Vec<usize> = Vec::new();
    let (mut mapped_to, mut item_start) = (0usize, 0usize);
    let mut i = 0;

    while i < src_lines.len() {
        // attribute the lines emitted for the previous item to the line it started on
        let added = out[mapped_to..].matches('\n').count();
        map.extend(std::iter::repeat_n(item_start, added));
        mapped_to = out.len();
        item_start = i;
        let raw = src_lines[i];
        let trimmed = raw.trim();

        // Pass blanks and comments through unchanged
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            out.push_str(raw);
            out.push('\n');
            i += 1;
            continue;
        }

        // `@lang { ... }` blocks were already replaced by `polyglot_front::extract`, which rejects a
        // block it cannot close. A header still here (for example inside a Killer triple-quoted
        // string) is copied as written: blocks are never re-parsed by a second set of rules.
        out.push_str(raw);
        out.push('\n');
        i += 1;
    }
    let added = out[mapped_to..].matches('\n').count();
    map.extend(std::iter::repeat_n(item_start, added));
    map.push(item_start); // the empty text after the final newline
    (out, map)
}

/// Parse a line that may begin a polyglot block.
/// Returns `(assign_target, lang_name, rest_of_line_after_lang_ident)` or None.
/// `assign_target` is "" for statement form (`@lang …`) and "varname" for
/// assignment form (`varname = @lang …`).
fn parse_polyglot_header(line: &str) -> Option<(String, String, String)> {
    let at_pos = line.find('@')?;
    let prefix = &line[..at_pos];
    let after_at = &line[at_pos + 1..];

    // Read the language identifier
    let lang_end = after_at
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(after_at.len());
    if lang_end == 0 {
        return None; // bare `@` with no ident
    }
    let lang = after_at[..lang_end].to_string();
    let rest = after_at[lang_end..].trim().to_string();

    // Validate prefix: must be empty OR end with `=` after a valid identifier
    let prefix_trimmed = prefix.trim();
    let assign_target = if prefix_trimmed.is_empty() {
        String::new()
    } else {
        if !prefix_trimmed.ends_with('=') {
            return None;
        }
        let name = prefix_trimmed[..prefix_trimmed.len() - 1].trim().to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        name
    };

    Some((assign_target, lang, rest))
}

/// Byte index one past a matching `}` for `{` at `open_idx`, same line only (`None` if unclosed).
/// Respects `"` strings and nested `{}`.
fn consume_balanced_curly_line(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut i = open_idx;
    while i < bytes.len() {
        if in_string {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Tier 4 — line sugar: `ui native_window` → `ui_native_window()`, `x = ui version` → `x = ui_core_version()`, etc.
fn preprocess_ui_sugar(source: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in source.lines() {
        if let Some(changed) = try_ui_assign_sugar(line) {
            lines.push(changed);
            continue;
        }
        let trimmed = line.trim();
        let replacement = match trimmed {
            "ui native_window" => Some("ui_native_window()"),
            "ui headless_tick" => Some("ui_headless_tick()"),
            "ui snapshot_json" | "ui snapshot" => Some("ui_headless_snapshot_json()"),
            "ui tick" => Some("ui_headless_tick()"),
            "ui version" => Some("ui_core_version()"),
            "ui help" => Some("ui_help()"),
            "ui health" => Some("ui_health()"),
            _ => None,
        };
        if let Some(rep) = replacement {
            let prefix_len = line.len().saturating_sub(line.trim_start().len());
            let indent = &line[..prefix_len];
            lines.push(format!("{indent}{rep}"));
        } else {
            lines.push(line.to_string());
        }
    }
    let mut out = lines.join("\n");
    if source.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// `name = ui snapshot` → `name = ui_headless_snapshot_json()` (and `ui version`, `ui help`, …).
fn try_ui_assign_sugar(raw_line: &str) -> Option<String> {
    let t = raw_line.trim();
    // every form below ends with one of these words: anything else is rejected before the line is split
    // into words (a line holding a multi-megabyte literal was split and re-joined for nothing)
    if ![
        "version",
        "snapshot",
        "snapshot_json",
        "tick",
        "native_window",
        "help",
        "health",
    ]
    .iter()
    .any(|w| t.ends_with(w))
    {
        return None;
    }
    let parts: Vec<&str> = t.split_whitespace().collect();
    if parts.len() < 4 || parts[1] != "=" {
        return None;
    }
    let var = parts[0];
    let rhs = parts[2..].join(" ");
    let rhs_call = match rhs.as_str() {
        "ui version" => "ui_core_version()",
        "ui snapshot" | "ui snapshot_json" => "ui_headless_snapshot_json()",
        "ui headless_tick" | "ui tick" => "ui_headless_tick()",
        "ui native_window" => "ui_native_window()",
        "ui help" => "ui_help()",
        "ui health" => "ui_health()",
        _ => return None,
    };
    let prefix_len = raw_line.len().saturating_sub(raw_line.trim_start().len());
    let indent = &raw_line[..prefix_len];
    Some(format!("{indent}{var} = {rhs_call}"))
}

/// True when a `{` after `before` opens a dictionary literal rather than a block: it follows an
/// operator or opening bracket (`x = {`, `f({`, `[{`, `a, {`, `k: {`) or `return`.
/// How many arguments the function value wrapping builtin `name` takes, or `None` when the name is
/// not a builtin that can be used as a value.
fn builtin_value_arity(name: &str) -> Option<usize> {
    // ... exact arity of the original builtins; every other registered builtin is wrapped by
    // `emit_variadic_builtin_wrapper` (see `emit_builtin_value`)
    const BINARY: &[&str] = &[
        "pow",
        "push",
        "contains",
        "index_of",
        "join",
        "split",
        "concat",
        "gcd",
        "lcm",
        "divmod",
        "idiv",
        "mod",
        "rem",
        "atan2",
        "hypot",
        "min",
        "max",
        "starts_with",
        "ends_with",
        "repeat",
        "get",
        "powmod_2",
    ];
    const EXTRA: &[&str] = &[
        "print",
        "println",
        "float",
        "bool",
        "to_string",
        "to_int",
        "to_float",
        "parse_int",
        "parse_float",
        "chr",
        "ord",
        "sign",
        "trunc",
        "log",
        "exp",
        "factorial",
        "big",
        "isqrt",
        "len",
        "str",
        "int",
        "type",
        "abs",
    ];
    if BINARY.contains(&name) {
        return Some(2);
    }
    if EXTRA.contains(&name) || crate::builtin::BUILTIN_ID_TABLE.iter().any(|(n, _)| *n == name) {
        return Some(1);
    }
    None
}

/// Most arguments a first-class library builtin (`f = vec_search`) can be called with.
const VARIADIC_WRAPPER_MAX: usize = 6;

/// Body of the function value wrapping a library builtin whose arity is not fixed: calls it with
/// the arguments actually passed (trailing `null`s are treated as "not passed", so optional
/// parameters keep their defaults: `log_info("x")` does not become `log_info("x", null)`).
fn emit_variadic_builtin_wrapper(name: &str, state: &mut CompilerState) {
    for j in (1..=VARIADIC_WRAPPER_MAX).rev() {
        // if type(arg{j-1}) != "null" { return name(arg0 .. arg{j-1}) }
        state.instructions.push(param_ld(state.param_slots, j - 1));
        state.instructions.push(Instruction::CallBuiltin("type".to_string(), 1));
        state
            .instructions
            .push(Instruction::ConstStr("null".to_string().into()));
        state.instructions.push(Instruction::Ne);
        let jf = state.instructions.len();
        state.instructions.push(Instruction::JumpIfFalse(usize::MAX));
        for i in 0..j {
            state.instructions.push(param_ld(state.param_slots, i));
        }
        state.instructions.push(Instruction::CallBuiltin(name.to_string(), j));
        state.instructions.push(Instruction::Ret);
        let next = state.instructions.len();
        state.instructions[jf] = Instruction::JumpIfFalse(next);
    }
    state.instructions.push(Instruction::CallBuiltin(name.to_string(), 0));
    state.instructions.push(Instruction::Ret);
}

/// Push the value of builtin `name`: a script variable of that name if there is one at run time,
/// else a function value wrapping the builtin (the wrapper is emitted once per program).
fn emit_builtin_value(name: &str, state: &mut CompilerState) {
    let exact = builtin_value_arity(name);
    let arity = exact.unwrap_or(VARIADIC_WRAPPER_MAX);
    let start = match state.builtin_wrappers.get(name) {
        Some(&start) => start,
        None => {
            let skip = state.instructions.len();
            state.instructions.push(Instruction::Jump(usize::MAX));
            let start = state.instructions.len();
            state.function_arities.insert(start, arity);
            if exact.is_some() {
                for i in 0..arity {
                    state.instructions.push(param_ld(state.param_slots, i));
                }
                state
                    .instructions
                    .push(Instruction::CallBuiltin(name.to_string(), arity));
                state.instructions.push(Instruction::Ret);
            } else {
                emit_variadic_builtin_wrapper(name, state);
            }
            let after = state.instructions.len();
            state.instructions[skip] = Instruction::Jump(after);
            state.builtin_wrappers.insert(name.to_string(), start);
            start
        }
    };
    state.instructions.push(Instruction::LoadOrBuiltin {
        name: name.to_string(),
        start,
        arity,
    });
}

/// True when the text before a `{` is a control-statement header (`if x`, `for a in b`, `else`,
/// `while c`, `try`, `catch e`, ...) so the braces hold a block, even when it all fits on one line.
/// The statement a `{` belongs to: in `i = i + 1; if i > 3` that is `if i > 3`, not the whole text. A semicolon
/// inside a string is not a separator (see `split_statements_on_semicolon`).
fn statement_before_brace(before: &str) -> String {
    if before.trim_end().ends_with(';') {
        return String::new();
    }
    split_statements_on_semicolon(before).pop().unwrap_or_default()
}

fn brace_opens_control_block(before: &str) -> bool {
    let last = statement_before_brace(before);
    let b = last.trim();
    if brace_opens_literal(b) || b.ends_with(" in") || b.ends_with(" of") {
        return false;
    }
    // `fn name(...)`, `async fn name(...)`, `static fn name(...)`, `class Name`: a definition body,
    // even when the whole definition sits on one line (`fn f(x) { return x }`).
    let mut head = b;
    for m in ["async ", "static ", "pub "] {
        if let Some(r) = head.strip_prefix(m) {
            head = r.trim_start();
        }
    }
    for kw in ["fn ", "kfn ", "function "] {
        if let Some(r) = head.strip_prefix(kw) {
            let r = r.trim_start();
            if r.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                return true;
            }
        }
    }
    if let Some(r) = head.strip_prefix("class ") {
        if r.trim_start().starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return true;
        }
    }
    let word: String = b.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    let rest = &b[word.len()..];
    match word.as_str() {
        "if" | "elif" | "while" | "for" => rest.starts_with(|c: char| c.is_whitespace() || c == '('),
        "else" => rest.trim().is_empty() || rest.trim_start().starts_with("if"),
        "try" | "finally" | "do" => rest.trim().is_empty(),
        "catch" => true,
        _ => false,
    }
}

fn brace_opens_literal(before: &str) -> bool {
    let b = before.trim_end();
    b.ends_with(['=', '(', '[', ',', ':']) && !b.ends_with("==") || b == "return" || b.ends_with(" return")
}

/// A `{` at byte `open` of `line` that is not closed on that line, in expression position: join the
/// following source lines until the braces balance. Returns the joined text and the index of the
/// last source line consumed.
fn join_multiline_literal(lines: &[&str], line_index: usize, line: &str, open: usize) -> Option<(String, usize)> {
    let mut text = line.to_string();
    let mut j = line_index;
    // resumable scan: each appended line is scanned once (re-scanning the whole text per line made a
    // 10,000-line literal quadratic)
    let mut scan = CurlyScan {
        depth: 0,
        in_string: false,
        pos: open,
    };
    loop {
        if scan.advance(&text) {
            return Some((text, j));
        }
        j += 1;
        let next = lines.get(j)?.trim();
        if next.is_empty() || next.starts_with('#') || next.starts_with("//") {
            continue;
        }
        text.push(' ');
        text.push_str(strip_trailing_line_comment(next));
    }
}

/// Incremental form of [`consume_balanced_curly_line`]: `advance` continues where the last call
/// stopped and reports whether the braces opened at the start have balanced.
struct CurlyScan {
    depth: i32,
    in_string: bool,
    pos: usize,
}

impl CurlyScan {
    fn advance(&mut self, s: &str) -> bool {
        let bytes = s.as_bytes();
        let mut i = self.pos;
        while i < bytes.len() {
            let c = bytes[i];
            if self.in_string {
                if c == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    self.in_string = false;
                }
                i += 1;
                continue;
            }
            i += 1;
            match c {
                b'"' => self.in_string = true,
                b'{' => self.depth += 1,
                b'}' => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        self.pos = i;
                        return true;
                    }
                }
                _ => {}
            }
        }
        self.pos = i;
        false
    }
}

fn normalize_lines(source: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let source_lines: Vec<&str> = source.lines().collect();
    let mut line_index = 0usize;
    while line_index < source_lines.len() {
        let line_no = line_index + 1;
        let mut text = source_lines[line_index].trim().to_string();
        line_index += 1;
        if text.is_empty() || text.starts_with('#') || text.starts_with("//") {
            continue;
        }

        let mut current = String::new();
        let mut in_string = false; // inside "..." or K"..."
        let mut in_backtick = false; // inside `...`
                                     // inside a string, plain text up to the next quote / backslash is copied as one slice (a long literal
                                     // was copied one character at a time); `next_quote` remembers where the next `"` is, so a string with
                                     // many escapes is not searched again from every escape
        let mut next_quote: Option<usize> = None;
        let mut i = 0usize;
        while i < text.len() {
            if in_string {
                let q = match next_quote {
                    Some(q) if q >= i => q,
                    _ => {
                        let q = text[i..].find('"').map_or(text.len(), |p| i + p);
                        next_quote = Some(q);
                        q
                    }
                };
                let run_end = text[i..q].find('\\').map_or(q, |p| i + p);
                if run_end > i {
                    current.push_str(&text[i..run_end]);
                    i = run_end;
                    continue;
                }
            } else if in_backtick {
                let end = text[i..].find('`').map_or(text.len(), |p| i + p);
                if end > i {
                    current.push_str(&text[i..end]);
                    i = end;
                    continue;
                }
            }
            let rest = &text[i..];
            let ch = rest.chars().next().unwrap();
            let clen = ch.len_utf8();

            if in_backtick {
                current.push(ch);
                if ch == '`' {
                    in_backtick = false;
                }
                i += clen;
                continue;
            }
            if in_string {
                current.push(ch);
                if ch == '"' {
                    in_string = false;
                } else if ch == '\\' {
                    if let Some(nc) = rest[clen..].chars().next() {
                        current.push(nc);
                        i += clen + nc.len_utf8();
                        continue;
                    }
                }
                i += clen;
                continue;
            }

            match ch {
                '"' => {
                    in_string = true;
                    current.push(ch);
                    i += clen;
                }
                '`' => {
                    in_backtick = true;
                    current.push(ch);
                    i += clen;
                }
                '{' => {
                    if rest[clen..].starts_with('}') {
                        current.push_str("{}");
                        i += clen + 1;
                        continue;
                    }
                    // `if c { stmt }`, `for x in xs { stmt }`: a one-line block, not a dict literal
                    let one_line_block = brace_opens_control_block(&current);
                    if let (false, Some(end)) = (one_line_block, consume_balanced_curly_line(&text, i)) {
                        let literal = text[i..end].to_string();
                        current.push_str(&literal);
                        i = end;
                        continue;
                    }
                    // a dictionary literal spread over several lines
                    if brace_opens_literal(&current) {
                        // `text` already holds the source lines up to `line_index - 1` (a literal
                        // joined before): continue from there. Joining again from the statement's
                        // first line re-appended those lines, whose `}` closed the new `{` every
                        // time, so the text grew without end (fuzz_smoke: `d = {"a": 1, "{""bad"`
                        // then `} x [{"c":`).
                        if let Some((joined, last)) = join_multiline_literal(&source_lines, line_index - 1, &text, i) {
                            text = joined;
                            next_quote = None;
                            line_index = last + 1;
                            continue;
                        }
                    }
                    // `i = i + 1; if i > 3 {`: the statements before the block header are separate lines
                    for stmt in split_statements_on_semicolon(&current) {
                        out.push((line_no, stmt));
                    }
                    out.push((line_no, "{".to_string()));
                    current.clear();
                    i += clen;
                }
                '}' => {
                    for stmt in split_statements_on_semicolon(&current) {
                        out.push((line_no, stmt));
                    }
                    out.push((line_no, "}".to_string()));
                    current.clear();
                    i += clen;
                }
                _ => {
                    current.push(ch);
                    i += clen;
                }
            }
        }

        if !current.trim().is_empty() {
            out.push((line_no, current.trim().to_string()));
        }
    }
    out
}

fn extract_call_arg<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{}(", name);
    if line.starts_with(&prefix) && line.ends_with(')') {
        return Some(&line[prefix.len()..line.len() - 1]);
    }
    None
}

fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    if !(first.is_alphabetic() || first == '_') {
        return false;
    }

    chars.all(|c| c.is_alphanumeric() || c == '_')
}
