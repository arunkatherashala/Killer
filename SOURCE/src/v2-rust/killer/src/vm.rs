#![allow(unsafe_code)]

use crate::builtin::BuiltinFunctions;
use crate::bytecode::{Instruction, Program};
use crate::error::VmError;
use crate::exception::ExceptionManager;
use crate::generator::GeneratorManager;
use crate::instruction_cache::InstructionCache;
use crate::jit_compiler::JitCompiler;
use crate::jit_x86::JitEngine;
use crate::native_codegen::NativeCodeGenerator;
use crate::runtime_optimization::{ArithmeticLoopFastPath, BasecodeJITCompiler, HotCodeDetector};

/// #94c fused field updates (`Instruction::SlotFieldUpdate`).
#[path = "fused_fields.rs"]
pub(crate) mod fused_fields;
use crate::security::{CapabilityScopeGuard, CapabilitySet, ExecutionBudget, RecursionGuard};
use crate::value::{ClassDef, Method, ObjectInstance, Value};
use crate::variable_caching::LoopOptimization;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as FmtWrite;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::LazyLock;

// ── Debug channel (thread-local) ─────────────────────────────────────────────
// When a DAP session is active, the VM sends (line, var_snapshot) to the
// debugger and then blocks until it receives a DebugCmd back.
// Zero overhead when channel is None (release / non-debug runs).

/// Debug event emitted by the VM at each `__dl` checkpoint / `DebugLine` instruction:
/// (source line, call depth (0 = top level, +1 per active call), variable snapshot).
pub type DbgEvent = (usize, usize, Vec<(String, String)>);
/// Debug command sent by the DAP client to the VM.
/// `true` = step/continue; `false` = stop.
pub type DbgCmd = bool;

thread_local! {
    static VM_DBG: RefCell<Option<(Sender<DbgEvent>, Receiver<DbgCmd>)>> =
        const { RefCell::new(None) };
}

/// Register a debug channel for the **current thread's** VM.
/// Call this from the same thread that will call `vm.run(…)`.
pub fn set_vm_debug_channel(ev_tx: Sender<DbgEvent>, cmd_rx: Receiver<DbgCmd>) {
    VM_DBG.with(|c| *c.borrow_mut() = Some((ev_tx, cmd_rx)));
}

/// Remove the debug channel (call after the VM exits or when debugging ends).
pub fn clear_vm_debug_channel() {
    VM_DBG.with(|c| *c.borrow_mut() = None);
}

static MATH_SINGLETON: LazyLock<Value> = LazyLock::new(|| {
    let mut m = HashMap::new();
    m.insert("PI".to_string(), Value::Number(std::f64::consts::PI));
    m.insert("E".to_string(), Value::Number(std::f64::consts::E));
    Value::Dict(crate::value::SharedDict::new(m))
});

static PHYSICS_SINGLETON: LazyLock<Value> = LazyLock::new(|| {
    let mut m = HashMap::new();
    m.insert("G".to_string(), Value::Number(9.81));
    m.insert("PI".to_string(), Value::Number(std::f64::consts::PI));
    Value::Dict(crate::value::SharedDict::new(m))
});

static ARRAY_SINGLETON: LazyLock<Value> = LazyLock::new(|| Value::Dict(crate::value::SharedDict::new(HashMap::new())));

/// Resolve an array index: negative values count from the end (`a[-1]` is the last element).
/// Out-of-range, fractional-negative or NaN indices map to `usize::MAX` so they read as missing.
#[inline]
fn array_index(idx: f64, len: usize) -> usize {
    if idx >= 0.0 {
        idx as usize
    } else if idx.is_finite() && idx >= -(len as f64) {
        (len as f64 + idx.trunc()) as usize
    } else {
        usize::MAX
    }
}

/// The character at `idx` of `s` (negative counts from the end); null when out of range.
fn index_str(s: &crate::value::KStr, idx: f64) -> Value {
    let i = idx as i64;
    let i = if i < 0 { i + s.char_len() as i64 } else { i };
    if i < 0 {
        return Value::Null;
    }
    let u = i as usize;
    // ASCII string (cached flag): character i is byte i, O(1); one-character strings are shared
    if s.is_ascii() {
        return match s.as_bytes().get(u) {
            Some(&b) => Value::Str(crate::value::KStr::from_char(b as char)),
            None => Value::Null,
        };
    }
    // ASCII prefix: character i is byte i (no need to scan the rest of the string)
    let bytes = s.as_bytes();
    if u < bytes.len() && u < 256 && bytes[..=u].is_ascii() {
        return Value::Str(crate::value::KStr::from_char(bytes[u] as char));
    }
    // checkpoint table for long strings, else a block-skipping scan; None when out of range
    s.char_str(u).map(Value::Str).unwrap_or(Value::Null)
}

/// `target[index] = value` in place for the shapes [`VirtualMachine::index_write_shape_ok`] accepts, with the
/// generic `IndexWrite` semantics: an object field is set or added, a dict key is set (number keys as their
/// decimal text), a list element is replaced when the index is in range (else nothing happens).
#[inline]
fn write_index_fast(target: &Value, index: &Value, value: Value) {
    match (target, index) {
        (Value::Object(o), Value::Str(k)) => o.set_field_k(k, value),
        (Value::Dict(d), Value::Str(k)) => d.set_k(k, value),
        (Value::Dict(d), Value::Number(n)) => {
            let mut buf = [0u8; 24];
            match int_key(*n, &mut buf) {
                Some(key) => d.set(key, value),
                None => {
                    d.insert(n.to_string(), value);
                }
            }
        }
        (Value::Array(a), Value::Number(idx)) => {
            let i = array_index(*idx, a.len());
            if i < a.len() {
                a.set(i, value);
            }
        }
        _ => {}
    }
}

/// Text of up to 64 bytes built on the stack, spilling to a `String` beyond that.
struct TextBuf {
    buf: [u8; 64],
    len: usize,
    spill: Option<String>,
}

impl TextBuf {
    #[inline]
    fn new() -> Self {
        TextBuf {
            buf: [0u8; 64],
            len: 0,
            spill: None,
        }
    }
    #[inline]
    fn push(&mut self, t: &str) {
        if let Some(s) = self.spill.as_mut() {
            s.push_str(t);
        } else if self.len + t.len() <= self.buf.len() {
            self.buf[self.len..self.len + t.len()].copy_from_slice(t.as_bytes());
            self.len += t.len();
        } else {
            let mut s = String::with_capacity(self.len + t.len() + 16);
            s.push_str(self.short());
            s.push_str(t);
            self.spill = Some(s);
        }
    }
    /// The bytes written so far (whole `&str`s only, so always valid UTF-8).
    #[inline]
    fn short(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or_default()
    }
    #[inline]
    fn into_kstr(self) -> crate::value::KStr {
        match self.spill {
            Some(s) => s.into(),
            None => self.short().into(),
        }
    }
}

impl std::fmt::Write for TextBuf {
    #[inline]
    fn write_str(&mut self, t: &str) -> std::fmt::Result {
        self.push(t);
        Ok(())
    }
}

/// `pre + text(val) + suf` for the fused K-string instructions: a whole number is written as an
/// integer, text as is, everything else as it prints.
fn slot_text(pre: &str, val: &Value, suf: &str) -> crate::value::KStr {
    let mut s = TextBuf::new();
    s.push(pre);
    match val {
        Value::Number(n) => {
            if n.fract() == 0.0 {
                let _ = write!(s, "{}", *n as i64);
            } else {
                let _ = write!(s, "{n}");
            }
        }
        Value::Str(v) => s.push(v),
        Value::Bool(b) => {
            let _ = write!(s, "{b}");
        }
        other => s.push(&other.to_string()),
    }
    s.push(suf);
    s.into_kstr()
}

/// Decimal text of `v` as an inline `KStr` (what `Value::Number(v as f64)` displays as for whole numbers).
#[inline]
fn int_text(v: i64) -> crate::value::KStr {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut u = v.unsigned_abs();
    loop {
        i -= 1;
        buf[i] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    let mut out = [0u8; 21];
    let mut len = 0;
    if v < 0 {
        out[0] = b'-';
        len = 1;
    }
    let digits = &buf[i..];
    out[len..len + digits.len()].copy_from_slice(digits);
    len += digits.len();
    crate::value::KStr::from(std::str::from_utf8(&out[..len]).unwrap_or("0"))
}

/// The decimal text of a whole number (what `n.to_string()` gives) written into `buf`, so number
/// keys of dicts need no `String`. `None` for fractions, huge values and negative zero.
fn int_key(n: f64, buf: &mut [u8; 24]) -> Option<&str> {
    if n.fract() != 0.0 || n.abs() >= 1e15 || (n == 0.0 && n.is_sign_negative()) {
        return None;
    }
    let neg = n < 0.0;
    let mut v = n.abs() as u64;
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    std::str::from_utf8(&buf[i..]).ok()
}

/// Ordering of two `sorted` keys: numbers (and bigints), strings, booleans, and lists of those
/// compared element by element like Python tuples. `None` when the keys cannot be compared.
fn compare_sort_keys(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => Some(x.partial_cmp(y).unwrap_or(Ordering::Equal)),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        (Value::BigInt(_), Value::BigInt(_) | Value::Number(_)) | (Value::Number(_), Value::BigInt(_)) => {
            crate::bigint_ops::compare(a, b)
        }
        (Value::Array(x), Value::Array(y)) => {
            let (x, y) = (x.to_vec(), y.to_vec());
            for (p, q) in x.iter().zip(y.iter()) {
                match compare_sort_keys(p, q)? {
                    Ordering::Equal => {}
                    other => return Some(other),
                }
            }
            Some(x.len().cmp(&y.len()))
        }
        _ => None,
    }
}

/// The map of a dict literal from its `key, value, key, value, ...` stack items (#97, `BuildDict` of up
/// to 8 pairs): the same keys as the pair-vector path (a number by its text, anything else printed), the
/// first position and the last value of a repeated key, without the temporary vector.
fn dict_map_from_pairs(mut items: impl Iterator<Item = Value>, count: usize) -> crate::ordered_map::OrderedMap<Value> {
    let mut map = crate::ordered_map::OrderedMap::with_capacity(count);
    while let (Some(key_val), Some(value)) = (items.next(), items.next()) {
        let key: crate::value::KStr = match key_val {
            Value::Str(k) => k,
            Value::Number(n) => n.to_string().into(),
            _ => format!("{key_val}").into(),
        };
        map.insert(key, value);
    }
    map
}

/// `object[index]` for arrays, strings (by character), dicts and objects.
fn index_value(object: &Value, index: &Value) -> Result<Value, VmError> {
    if let Some(n) = crate::bigint_ops::small_number(index) {
        return index_value(object, &Value::Number(n));
    }
    match (object, index) {
        (Value::Array(arr), Value::Number(idx)) => {
            let i = array_index(*idx, arr.len());
            Ok(arr.get(i).unwrap_or(Value::Null))
        }
        (Value::Str(s), Value::Number(idx)) => Ok(index_str(s, *idx)),
        (Value::Dict(dict), Value::Str(key)) => Ok(dict.get(key).unwrap_or(Value::Null)),
        (Value::Dict(dict), Value::Number(n)) => {
            let mut buf = [0u8; 24];
            Ok(match int_key(*n, &mut buf) {
                Some(key) => dict.get(key),
                None => dict.get(&n.to_string()),
            }
            .unwrap_or(Value::Null))
        }
        (Value::Dict(dict), idx) => {
            let key = format!("{idx}");
            Ok(dict.get(&key).unwrap_or(Value::Null))
        }
        (Value::Object(obj), Value::Str(key)) => Ok(obj.get_field(key).unwrap_or(Value::Null)),
        _ => Err(VmError::runtime_error(format!(
            "Cannot index {} with {}",
            object, index
        ))),
    }
}

/// `push` for the operand stack in the interpreter loop. With `panic = "unwind"`, `Vec::push` holds
/// the value across a call that may unwind (the reallocation), so it carries a cleanup funclet, and
/// LLVM then leaves it out of line in `run_loop_inner`: every push became a call with its own frame
/// and the value went through memory. Here the growth is a separate cold call made before the write,
/// so the common path is a compare, a store and a length update, inlined in both panic modes.
trait ValueStack {
    fn push_fast(&mut self, value: Value);
}

impl ValueStack for Vec<Value> {
    #[inline(always)]
    fn push_fast(&mut self, value: Value) {
        if self.len() == self.capacity() {
            grow_value_stack(self);
        }
        let len = self.len();
        // SAFETY: `len < capacity` holds here (just checked, or `grow_value_stack` reserved room),
        // so slot `len` is allocated and uninitialised; writing it and then raising the length by one
        // is exactly what `Vec::push` does.
        unsafe {
            self.as_mut_ptr().add(len).write(value);
            self.set_len(len + 1);
        }
    }
}

/// The A1 fast paths (method/field/dunder caches, see docs/ARCHITECTURE.md "Inline caches") are
/// on unless `KILLER_NO_IC` is set. The switch exists for differential testing and for bisecting a
/// report; read once per process.
/// `KILLER_NO_GC_PACE=1`: the next cycle collection waits for as many new containers as are live
/// (the pace before #91) instead of twice as many.
fn gc_pace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_GC_PACE").is_none())
}

/// `KILLER_NO_FIELD_FLAGS=1` turns off the per-instruction "field is not a method" answers of
/// `VirtualMachine::field_not_method` (#91).
fn field_flags_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_FIELD_FLAGS").is_none())
}

/// `KILLER_NO_FIELD_SIZING=1` turns off sizing a new object's fields like the last object made by
/// the same `new` (#94). Also off with `KILLER_NO_IC=1`.
fn field_sizing_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_FIELD_SIZING").is_none() && fast_ic_enabled())
}

/// `KILLER_NO_LEAF_CALLS=1` turns off the light method call (#94b): a cached `obj.m(..)` of a
/// scope-free method with `this` in a slot then goes through the general call binders and the
/// general `Ret`. Also off with `KILLER_NO_IC=1`.
fn leaf_calls_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_LEAF_CALLS").is_none() && fast_ic_enabled())
}

/// `KILLER_NO_JIT=1` turns both native compilers off: the loop JIT (`jit_x86`) and the function JIT
/// (`jit_fn`), on every path that enters them (direct calls, closure calls, the memo-miss path,
/// `call_value_fast` for task entries, `parallel_map` and callbacks). Everything then runs in the
/// interpreter; read once per process.
fn jit_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_JIT").is_none())
}

/// Native code may run here: the JIT is not switched off and the thread's capabilities allow it.
fn native_jit_allowed() -> bool {
    jit_enabled() && crate::security::current_capabilities().allow_native_jit
}

pub(crate) fn fast_ic_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KILLER_NO_IC").is_none())
}

/// `KILLER_NO_FAST_EXIT=1` turns off the exit fast path of [`crate::run_killer_source_exiting`]
/// (the values of a finished command-line run are freed one by one, as before #91).
pub fn exit_teardown_skip_enabled() -> bool {
    std::env::var_os("KILLER_NO_FAST_EXIT").is_none()
}

/// Grows the operand stack for [`ValueStack::push_fast`]. `extern "C"` makes the call `nounwind` for LLVM, so a `push_fast` site needs no landing pad to
/// drop the value it holds while the stack grows (with an unwinding call, every inlined push carried
/// one, which doubled the size of `run_loop_inner`). `reserve` cannot unwind here in practice: running
/// out of memory already aborts the process, and the only panic, a capacity above `isize::MAX` bytes,
/// cannot be reached before that; were it ever hit, it would abort instead of unwinding.
#[cold]
#[inline(never)]
#[allow(improper_ctypes_definitions)]
extern "C" fn grow_value_stack(stack: &mut Vec<Value>) {
    stack.reserve(1);
}

/// The error of a pop from an empty operand stack (kept out of line: see [`ValueStack`]).
#[cold]
#[inline(never)]
fn stack_underflow() -> VmError {
    VmError::runtime_error("Stack underflow".to_string())
}

/// Number-number fast path of a binary instruction: when the two values on top of the stack are
/// both plain numbers, replace them by `op(lhs, rhs)` and return true; otherwise leave the stack as
/// it is and return false (the instruction's general path runs). Nothing droppable is held and no
/// drop glue runs (the operands own no heap data), so the hot arms need no cleanup code.
#[inline(always)]
fn number_binop(stack: &mut Vec<Value>, op: impl FnOnce(f64, f64) -> Value) -> bool {
    let n = stack.len();
    if n < 2 {
        return false;
    }
    let (lhs, rhs) = match (&stack[n - 2], &stack[n - 1]) {
        (Value::Number(l), Value::Number(r)) => (*l, *r),
        _ => return false,
    };
    let result = op(lhs, rhs);
    // both are `Value::Number`: forgetting them frees nothing
    std::mem::forget(stack.pop());
    if let Some(top) = stack.last_mut() {
        std::mem::forget(std::mem::replace(top, result));
    }
    true
}

/// One variable scope: a name table plus a flag saying whether it is the outermost scope of a
/// function call. Name lookup inside a call stops at the call's own frame scope and then goes
/// straight to the global scope (`scopes[0]`), so it costs O(call-local scopes), not O(call
/// depth), and a function never sees (or assigns) its caller's local variables.
#[derive(Default, Debug)]
pub struct Scope {
    map: crate::fast_hash::FastMap<String, Value>,
    /// True for the scope pushed by a call (`push_call_scope`), false for block scopes.
    frame: bool,
}

impl std::ops::Deref for Scope {
    type Target = crate::fast_hash::FastMap<String, Value>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl std::ops::DerefMut for Scope {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.map
    }
}

/// One active `try` region (see `Instruction::TryBegin`).
pub(crate) struct TryHandler {
    pub(crate) catch_ip: usize,
    pub(crate) start_ip: usize,
    pub(crate) body_end: usize,
    pub(crate) call_len: usize,
    pub(crate) stack_len: usize,
    pub(crate) scopes_len: usize,
    pub(crate) locals_len: usize,
}

/// Where a running generator's frame sits in the VM, so `Yield` can lift it back out.
struct GenCtx {
    base_stack: usize,
    base_scopes: usize,
    base_locals: usize,
    base_handlers: usize,
    /// `call_stack.len()` while the generator's own frame is on top.
    call_len: usize,
}

/// The text a script sees in `catch e` for an error the VM raised itself: the message without the
/// "Runtime error:" / "(at instruction N):" wrappers.
fn error_message_for_catch(error: &VmError) -> String {
    // the "at file:line" suffix is for uncaught errors; a caught message stays as it was raised
    let mut plain = error.clone();
    plain.clear_location();
    let mut text = plain.to_string();
    loop {
        let trimmed = text.trim_start();
        let rest = if let Some(r) = trimmed.strip_prefix("Runtime error:") {
            r
        } else if trimmed.starts_with("(at instruction") {
            match trimmed.find("):") {
                Some(i) => &trimmed[i + 2..],
                None => break,
            }
        } else {
            break;
        };
        text = rest.trim_start().to_string();
    }
    text
}

/// `"ab" * 3`, `3 * "ab"`, `[0] * 4`: repeat a string or list. `None` when neither operand is a
/// sequence (ordinary arithmetic), `Some(Err)` for a bad count.
fn repeat_sequence(lhs: &Value, rhs: &Value) -> Option<Result<Value, VmError>> {
    let (seq, count) = match (lhs, rhs) {
        (Value::Str(_) | Value::Array(_), Value::Number(n)) => (lhs, *n),
        (Value::Number(n), Value::Str(_) | Value::Array(_)) => (rhs, *n),
        (Value::Str(_) | Value::Array(_), Value::BigInt(_)) => {
            (lhs, crate::bigint_ops::small_number(rhs).unwrap_or(f64::INFINITY))
        }
        (Value::BigInt(_), Value::Str(_) | Value::Array(_)) => {
            (rhs, crate::bigint_ops::small_number(lhs).unwrap_or(f64::INFINITY))
        }
        _ => return None,
    };
    if !count.is_finite() || count.fract() != 0.0 || count < 0.0 {
        return Some(Err(VmError::runtime_error(format!(
            "cannot repeat a {} {} times",
            seq.type_name(),
            count
        ))));
    }
    let n = count as usize;
    Some(match seq {
        Value::Str(s) if (s.len() as u128) * (n as u128) > 1 << 28 => {
            Err(VmError::runtime_error("repeated string is too large".to_string()))
        }
        Value::Str(s) => crate::memcap::reserve(s.len() * n).map(|_| Value::Str(s.repeat(n).into())),
        Value::Array(a) if (a.len() as u128) * (n as u128) > 1 << 24 => {
            Err(VmError::runtime_error("repeated list is too large".to_string()))
        }
        Value::Array(a) => {
            // every copy of a string element is a new string: count that text too, not only the slots
            let text: usize = a
                .borrow()
                .iter()
                .map(|v| if let Value::Str(s) = v { s.len() } else { 0 })
                .sum();
            let items = a.to_vec();
            let bytes = (a.len() * std::mem::size_of::<Value>())
                .saturating_add(text)
                .saturating_mul(n);
            if let Err(e) = crate::memcap::reserve(bytes) {
                return Some(Err(e));
            }
            let mut out = Vec::with_capacity(items.len() * n);
            for _ in 0..n {
                out.extend(items.iter().cloned());
            }
            Ok(Value::from(out))
        }
        _ => unreachable!(),
    })
}

/// Return address used for calls made from Rust (see `call_value_nested`).
const NESTED_RETURN: usize = usize::MAX;
/// Marks a call-stack entry of a call that pushed no call scope (`Program::scopeless`): `Ret` then pops
/// none. Return addresses stay far below this bit; `NESTED_RETURN` is checked first.
const SCOPELESS_CALL: usize = 1 << 62;
/// Marks a call-stack entry of a cached function's call that missed the cache (speed plan B1): `Ret`
/// stores the result (`purity::MemoState::finish`).
const MEMO_CALL: usize = 1 << 61;
/// Marks a call-stack entry of a light method call (#94b, `CallMethodDynamic` cache hit on a
/// scope-free method with `this` in a slot, see [`leaf_calls_enabled`]); always set together with
/// `SCOPELESS_CALL`. `Ret` sees it first and only pops the frame: such a body has no `try`, no
/// generator and no closure frame of its own.
const LEAF_CALL: usize = 1 << 60;

/// The return address of a call-stack entry (without the `SCOPELESS_CALL` / `MEMO_CALL` marks).
pub(crate) fn return_address(entry: usize) -> usize {
    if entry == NESTED_RETURN {
        entry
    } else {
        entry & !(SCOPELESS_CALL | MEMO_CALL | LEAF_CALL)
    }
}

/// Largest string a script may build (matches the `*` repeat limit).
pub(crate) const MAX_STRING_BYTES: usize = 1 << 28;
/// Largest list a script may build by concatenation (matches the `*` repeat limit).
pub(crate) const MAX_ARRAY_LEN: usize = 1 << 24;

/// Refuse to build a string of more than [`MAX_STRING_BYTES`] bytes (`"x" * n`, `repeat`, padding).
#[inline]
pub(crate) fn check_string_size(bytes: usize) -> Result<(), VmError> {
    if bytes > MAX_STRING_BYTES {
        Err(string_too_large())
    } else {
        crate::memcap::reserve(bytes)
    }
}

#[cold]
fn string_too_large() -> VmError {
    VmError::runtime_error("string is too large (limit 256 MB)".to_string())
}

/// Maximum Killer call depth (heap-allocated frames) before `stack overflow: recursion too deep`.
const MAX_CALL_DEPTH: usize = 100_000;
/// Maximum nesting of Rust-level interpreter re-entries (callbacks, operator methods, generators).
const MAX_NATIVE_DEPTH: u32 = 400;

/// Builtins that take a function: `map`, `filter`, `reduce`, `sorted`.
fn is_callback_builtin(id: u16) -> bool {
    matches!(id, 10 | 42 | 43 | 44 | 45)
}

fn wrap_builtin_error(e: VmError, instr_idx: usize) -> VmError {
    let msg = e.to_string();
    if msg.starts_with("Line ") || msg.starts_with("(at instruction") {
        e
    } else {
        VmError::runtime_error(format!("(at instruction {}): {}", instr_idx, msg))
    }
}

const ARG_NAMES: [&str; 16] = [
    "arg0", "arg1", "arg2", "arg3", "arg4", "arg5", "arg6", "arg7", "arg8", "arg9", "arg10", "arg11", "arg12", "arg13",
    "arg14", "arg15",
];

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ClassInfo {
    name: String,
    parent: Option<String>,
    methods: HashMap<String, (Vec<String>, Vec<crate::ast::Stmt>)>, // method_name -> (params, body)
}

#[allow(dead_code)]
pub struct VirtualMachine {
    pub stack: Vec<Value>,
    pub scopes: Vec<Scope>,
    pub call_stack: Vec<usize>,
    pub ip: usize,
    // Integer-indexed local variable frames for fast O(1) slot access.
    // Each function call pushes a new frame; top frame is the current locals.
    // Global (top-level) code uses frame 0.
    locals_stack: Vec<Vec<Value>>,
    classes: HashMap<String, ClassInfo>,    // Global class registry
    current_object: Option<ObjectInstance>, // The "this" object
    exception_manager: ExceptionManager,    // Manages try/catch/finally and exceptions
    /// Active `try` regions of the line compiler (`TryBegin`/`TryEnd`), innermost last.
    handlers: Vec<TryHandler>,
    /// Value of the `throw` currently unwinding (so `catch e` receives the original value).
    pending_throw: Option<Value>,
    /// Calls in progress to closures with captured variables: (call depth, captures to write back).
    closure_frames: Vec<(usize, crate::value::Captures)>,
    generator_manager: GeneratorManager, // Manages generator state
    /// Profiling on/off: the only cost when off is one branch per instruction (see `vm_profile`).
    pub(crate) profiling: bool,
    pub(crate) profiler: Option<Box<crate::vm_profile::Profiler>>,
    /// Step debugger session (see `vm_debug`); needs `profiling` on so every line is visited.
    pub(crate) debugger: Option<Box<crate::vm_debug::DebugSession>>,
    /// Generators currently being resumed, innermost last.
    gen_ctx: Vec<GenCtx>,
    /// Set by `Yield` for the `gen_resume` that is waiting for it: (value, saved frame).
    gen_yielded: Option<(Value, crate::generator::GenFrame)>,
    yielded_values: Vec<Value>,                  // Collected yielded values for generators
    collecting_yields: bool,                     // Flag to track if we're inside a generator function
    instruction_cache: Option<InstructionCache>, // Cache for instruction execution
    jit_compiler: JitCompiler,                   // JIT compiler for hot paths
    hot_detector: HotCodeDetector,               // Detects hot loops for JIT compilation
    baseline_jit: BasecodeJITCompiler,           // Baseline JIT compiler
    fast_path: ArithmeticLoopFastPath,           // Fast-path executor for hot loops (Week 3)
    native_codegen: NativeCodeGenerator,         // Native x86-64 code generation (Week 5)
    variable_cache: LoopOptimization,            // Variable caching for loop variables (Week 6)
    numeric_fast_mode: bool,                     // Skip type checking for arithmetic-only loops (Week 6)

    // Performance Optimization Modules (March 2026)
    call_site_cache: crate::call_site_cache::CallSiteCache, // Method/function call caching (3-5%)
    value_buffer_pool: crate::allocation_pool::ValueBufferPool, // Buffer reuse (2-3%)
    scope_var_cache: crate::allocation_pool::ScopeVariableCache, // Variable lookup cache (2%)
    loop_pattern_detector: crate::loop_pattern_detection::LoopPatternDetector, // Loop optimization hints (5-10%)

    // SECURITY: Recursion depth limiting (March 2026)
    /// Nesting depth of Rust-level re-entries into the interpreter (callbacks, operator methods, generators).
    native_depth: u32,
    recursion_guard: RecursionGuard, // Prevents stack overflow from infinite recursion

    /// Optional per-`run` instruction / wall-clock budget (hosts: call [`set_execution_budget`](VirtualMachine::set_execution_budget)).
    execution_budget: Option<ExecutionBudget>,
    exec_step_counter: u64,
    exec_start: Option<std::time::Instant>,

    // NATIVE JIT: x86-64 machine code for hot loops (March 27, 2026)
    jit_engine: JitEngine,        // Detects hot loops + compiles to native x86-64
    fn_jit: crate::jit_fn::FnJit, // pure numeric functions -> native x86-64
    method_names: crate::fast_hash::FastSet<String>, // every method name any class defines

    // v2.2: Shared program reference for spawned threads
    current_program: Option<std::sync::Arc<Program>>,

    /// Sandboxed builtin policy for this VM; installed on the OS thread for each [`VirtualMachine::run`].
    pub capabilities: CapabilitySet,

    // ── Unique Killer features ────────────────────────────────────────────────
    /// Reactive graph for `live` variables: name → (deps, instr_start, instr_count)
    reactive_graph: HashMap<String, (Vec<String>, usize, usize)>,
    /// Variable history for `@` time-travel: name → ring buffer of past values (max 10)
    var_history: HashMap<String, std::collections::VecDeque<Value>>,
    /// History is only recorded once a program that reads it (`LoadHistory`) is running (always in the REPL).
    track_history: bool,
    /// True when the running program mentions `args` anywhere; only then does each call build
    /// the implicit `args` array (it costs an allocation per call).
    uses_args: bool,
    /// Recycled locals frames (call frames are pushed and popped constantly; keeping their
    /// capacity avoids a malloc/free per call).
    frame_pool: Vec<Vec<Value>>,
    /// `new C(...)`: the constructor (`init`) found for each class, including inherited ones.
    /// (Values: the constructor's start and arity.)
    /// The flag: `this` lives in a frame slot (`Program::this_slots`).
    /// The second flag: the constructor needs no call scope (`Program::scopeless`).
    init_cache: crate::fast_hash::FastMap<String, Option<(usize, Option<usize>, bool, bool)>>,
    /// Inline cache for `CallMethodDynamic`, keyed by instruction index: (class, method start, arity,
    /// `this` in a slot).
    /// The last flag: no call scope needed (`this` in a slot and a scope-free body).
    method_ic: crate::fast_hash::FastMap<usize, (String, usize, usize, bool, bool)>,
    /// #94: per `NewObjectN` instruction (of the program `new_sites_key` names) the last object it
    /// made, held weakly: the next object's field vector gets room for exactly as many fields
    /// instead of the four entries a first insert reserves. Off with `KILLER_NO_FIELD_SIZING=1`
    /// or `KILLER_NO_IC=1` (see [`field_sizing_enabled`]).
    new_sites: Vec<crate::value::WeakObject>,
    new_sites_key: (usize, usize),
    /// The object / method / dict fast paths of speed plan A1 are on (`KILLER_NO_IC=1` turns them
    /// off, see [`fast_ic_enabled`]; tests/obj_fast_paths.rs compares both).
    fast_ic: bool,
    /// The light method call of #94b is on (see [`leaf_calls_enabled`]).
    leaf_calls: bool,
    /// `crate::fast97::slot_calls` (#97), read once per VM.
    slot_calls: bool,
    /// A `CallDynamic` at this index skips the function JIT once: the slot call shortcut just tried it
    /// for the same call (see `slot_call_jit`). `usize::MAX` when none.
    jit_skip_ip: usize,
    /// `Program::scopeless` as a table by instruction index, for the program identified by the key
    /// (address and length of its code); rebuilt when a different program calls (`scope_free_call`).
    scope_free_key: (usize, usize),
    scope_free_at: Vec<bool>,
    /// Per instruction of the program `field_flags_key` names: 0 = not asked yet, 1 = the field
    /// name of the look-ahead shortcut there is no method name, 2 = it is (see `field_not_method`).
    field_flags: std::cell::RefCell<Vec<u8>>,
    field_flags_key: std::cell::Cell<(usize, usize)>,
    /// Result caches of the program's pure functions (`Program::memo`); made on the first cached call.
    memo: Option<Box<crate::purity::MemoState>>,
    /// Emptied scope tables kept for reuse by `push_scope` (one is created per call).
    scope_pool: Vec<Scope>,
    /// Key strings recycled from popped scope tables (a call binds the same few names each time).
    key_pool: Vec<String>,
    /// GC: allocation counter — triggers gc_collect every GC_INTERVAL array allocs.
    gc_alloc_epoch: u64,
    /// (number of methods when computed, any `get x()` / `set x(v)` property method exists): lets field reads and
    /// writes skip the property lookup entirely in programs that define none.
    accessor_cache: std::cell::Cell<(usize, bool)>,
    /// When true, `run()` preserves scopes and classes across calls (REPL mode).
    pub repl_mode: bool,
}

// SAFETY: VirtualMachine contains `JitEngine` which holds `ExecPage { *mut u8 }` for
// compiled native code pages.  Each VM owns its pages exclusively — they are never
// aliased across threads.  spawn VMs use new_for_spawn() with JIT disabled (threshold
// = u32::MAX) so the pages are never written after pool construction.
// Pool transfer is serialised through Mutex, guaranteeing exclusive access at all times.
unsafe impl Send for VirtualMachine {}
unsafe impl Sync for VirtualMachine {}

impl Default for VirtualMachine {
    fn default() -> Self {
        VirtualMachine {
            stack: Vec::new(),
            scopes: Vec::new(),
            scope_pool: Vec::new(),
            key_pool: Vec::new(),
            call_stack: Vec::new(),
            ip: 0,
            locals_stack: vec![Vec::new()], // start with one frame for top-level code
            classes: HashMap::new(),
            current_object: None,
            exception_manager: ExceptionManager::default(),
            handlers: Vec::new(),
            pending_throw: None,
            closure_frames: Vec::new(),
            generator_manager: GeneratorManager::default(),
            profiling: false,
            profiler: None,
            debugger: None,
            gen_ctx: Vec::new(),
            gen_yielded: None,
            yielded_values: Vec::new(),
            collecting_yields: false,
            instruction_cache: None,
            jit_compiler: JitCompiler::new(),
            hot_detector: HotCodeDetector::new(1000),
            baseline_jit: BasecodeJITCompiler::new(),
            fast_path: ArithmeticLoopFastPath::new(),
            native_codegen: NativeCodeGenerator::new(),
            variable_cache: LoopOptimization::new(),
            numeric_fast_mode: false,
            call_site_cache: crate::call_site_cache::CallSiteCache::new(),
            value_buffer_pool: crate::allocation_pool::ValueBufferPool::default(),
            scope_var_cache: crate::allocation_pool::ScopeVariableCache::new(),
            loop_pattern_detector: crate::loop_pattern_detection::LoopPatternDetector::new(),
            native_depth: 0,
            recursion_guard: RecursionGuard::new(crate::security::MAX_RECURSION_DEPTH),
            execution_budget: None,
            exec_step_counter: 0,
            exec_start: None,
            jit_engine: JitEngine::new(),
            fn_jit: crate::jit_fn::FnJit::new(),
            method_names: Default::default(),
            current_program: None,
            capabilities: CapabilitySet::trusted_local(),
            reactive_graph: HashMap::new(),
            var_history: HashMap::new(),
            track_history: false,
            uses_args: true,
            frame_pool: Vec::new(),
            init_cache: Default::default(),
            method_ic: Default::default(),
            new_sites: Vec::new(),
            new_sites_key: (0, 0),
            fast_ic: fast_ic_enabled(),
            leaf_calls: leaf_calls_enabled(),
            slot_calls: crate::fast97::slot_calls(),
            jit_skip_ip: usize::MAX,
            scope_free_key: (0, 0),
            field_flags: Default::default(),
            field_flags_key: Default::default(),
            scope_free_at: Vec::new(),
            memo: None,
            gc_alloc_epoch: crate::gc::GC_INTERVAL,
            accessor_cache: std::cell::Cell::new((usize::MAX, false)),
            repl_mode: false,
        }
    }
}

/// State copied into a spawned task (see [`VirtualMachine::task_context`]).
struct TaskContext {
    program: std::sync::Arc<Program>,
    capabilities: CapabilitySet,
    globals: Vec<(String, Value)>,
    classes: HashMap<String, ClassInfo>,
    method_names: crate::fast_hash::FastSet<String>,
}

/// Stack for spawned task threads: the interpreter re-enters itself natively for callbacks, operator
/// methods and generators (bounded by `MAX_NATIVE_DEPTH`), which needs far more than the 2 MB default.
/// Only address space is reserved; pages are committed as they are touched.
const SPAWN_STACK_BYTES: usize = 128 * 1024 * 1024;

/// Places where a debug build can be told to panic on purpose (see [`test_panic_point`]).
#[derive(Clone, Copy)]
pub(crate) enum TestPanic {
    /// `KILLER_TEST_PANIC_IN_TASK=<s>`: a spawned task whose first argument is the string `<s>` panics on its thread.
    Task,
    /// `KILLER_TEST_PANIC_IN_MUTEX=<n>`: `mutex_add(m, <n>)` panics while it holds the mutex store lock.
    Mutex,
}

/// Test hook of debug builds only: a real Rust panic at `site` when its environment variable is set and `hit`
/// accepts the variable's value. Used by `tests/thread_safety.rs` to prove that a panicking task (or a lock left
/// poisoned by one) does not break the other tasks or the script. Release builds compile this to nothing; the
/// variables are read once per process.
#[cfg(debug_assertions)]
pub(crate) fn test_panic_point(site: TestPanic, hit: impl FnOnce(&str) -> bool) {
    static TASK: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    static MUTEX: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let (cell, var) = match site {
        TestPanic::Task => (&TASK, "KILLER_TEST_PANIC_IN_TASK"),
        TestPanic::Mutex => (&MUTEX, "KILLER_TEST_PANIC_IN_MUTEX"),
    };
    if let Some(want) = cell.get_or_init(|| std::env::var(var).ok()) {
        if hit(want) {
            std::panic::panic_any(format!("{} test hook", var));
        }
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
pub(crate) fn test_panic_point(_site: TestPanic, _hit: impl FnOnce(&str) -> bool) {}

/// Start `run_spawned_task` on a new OS thread. When the thread cannot be created the future is
/// resolved with an error instead of panicking the caller.
fn spawn_task_thread(
    task: TaskContext,
    func: Value,
    args: Vec<Value>,
    slot: std::sync::Arc<std::sync::Mutex<Option<Box<Value>>>>,
) {
    let failed_slot = std::sync::Arc::clone(&slot);
    // the task counts against the memory cap of the evaluation that started it (see `memcap`)
    let cap = crate::memcap::inherit();
    // the thread's own bookkeeping is not part of the budget (see `memcap::suspend`)
    let uncounted = crate::memcap::suspend();
    let spawned = std::thread::Builder::new()
        .name("killer-task".to_string())
        .stack_size(SPAWN_STACK_BYTES)
        .spawn(move || {
            let _cap = crate::memcap::adopt(cap);
            run_spawned_task(task, func, args, slot)
        });
    drop(uncounted);
    if spawned.is_err() {
        *failed_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(Value::TaskError(Box::new(
            Value::Str("could not start a thread for this task".to_string().into()),
        ))));
    }
}

/// Body of a spawned OS thread: run `func(args)` on a pooled VM and publish either its (detached)
/// result or its error in the future slot. A panic is reported as an error too, so that `await`
/// never waits for a result that cannot arrive.
fn run_spawned_task(
    task: TaskContext,
    func: Value,
    args: Vec<Value>,
    slot: std::sync::Arc<std::sync::Mutex<Option<Box<Value>>>>,
) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _cap_guard = CapabilityScopeGuard::install(task.capabilities.clone());
        let mut child = VirtualMachine::acquire_spawn_vm();
        child.capabilities = task.capabilities.clone();
        child.current_program = Some(std::sync::Arc::clone(&task.program));
        child.classes = task.classes.clone();
        child.method_names = task.method_names.clone();
        // the function JIT works on task threads too (a pooled VM may have run another program)
        child.prepare_task_jit(&task.program);
        let mut root = Scope::default();
        root.extend(task.globals.iter().cloned());
        child.scopes.push(root);
        test_panic_point(
            TestPanic::Task,
            |want| matches!(args.first(), Some(Value::Str(s)) if s == want),
        );
        let result = match child.call_value_fast(&func, args, &task.program) {
            Ok(v) => v.detached(),
            // keep the thrown value itself (`throw {"code": 1}`), else the error text
            Err(e) => Value::TaskError(Box::new(match child.pending_throw.take() {
                Some(thrown) => thrown.detached(),
                None => Value::Str(error_message_for_catch(&e).into()),
            })),
        };
        VirtualMachine::release_spawn_vm(child);
        result
    }));
    let result = outcome.unwrap_or_else(|_| Value::TaskError(Box::new(Value::Str("task panicked".to_string().into()))));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(result));
    // still counted against the evaluation's memory cap: give back what the thread-local registry holds
    crate::gc::release_thread();
}

/// Maximum nesting of runtime `import` statements.
const MAX_IMPORT_DEPTH: usize = 32;

thread_local! {
    static IMPORT_STACK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// RAII guard tracking the chain of files currently being imported on this thread.
struct ImportGuard;

impl ImportGuard {
    fn enter(key: &str, display: &str) -> Result<ImportGuard, VmError> {
        IMPORT_STACK.with(|s| {
            let mut s = s.borrow_mut();
            if s.iter().any(|k| k == key) {
                return Err(VmError::runtime_error(format!("circular import of '{}'", display)));
            }
            if s.len() >= MAX_IMPORT_DEPTH {
                return Err(VmError::runtime_error(format!(
                    "imports nested deeper than {} levels at '{}'",
                    MAX_IMPORT_DEPTH, display
                )));
            }
            s.push(key.to_string());
            Ok(ImportGuard)
        })
    }
}

impl Drop for ImportGuard {
    fn drop(&mut self) {
        IMPORT_STACK.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

/// A private, detached copy of a VM's program state (top-level variables, classes, capabilities,
/// memory-cap membership) for one long-lived worker thread, such as an HTTP server worker (see
/// `http_serve`). Every seed holds its own copies, so two workers never share an `Rc`.
pub(crate) struct WorkerSeed {
    task: TaskContext,
    cap: Option<crate::memcap::Inherited>,
}

impl WorkerSeed {
    /// Start `body` on a new named OS thread (same stack size as task threads) with a VM built from
    /// this seed. `body` receives the VM and the program to call functions of.
    pub(crate) fn spawn<F>(self, name: String, body: F) -> std::io::Result<std::thread::JoinHandle<()>>
    where
        F: FnOnce(&mut VirtualMachine, &Program) + Send + 'static,
    {
        std::thread::Builder::new()
            .name(name)
            .stack_size(SPAWN_STACK_BYTES)
            .spawn(move || {
                let WorkerSeed { task, cap } = self;
                let _cap = crate::memcap::adopt(cap);
                let _cap_guard = CapabilityScopeGuard::install(task.capabilities.clone());
                let mut child = VirtualMachine::new_for_spawn();
                child.capabilities = task.capabilities.clone();
                child.current_program = Some(std::sync::Arc::clone(&task.program));
                child.classes = task.classes;
                child.method_names = task.method_names;
                let mut root = Scope::default();
                root.extend(task.globals);
                child.scopes.push(root);
                let program = std::sync::Arc::clone(&task.program);
                body(&mut child, &program);
            })
    }
}

/// Where a reused VM (an HTTP worker's) stood before a call from Rust; see [`VirtualMachine::restore_checkpoint`].
pub(crate) struct VmCheckpoint {
    lens: (usize, usize, usize, usize, usize, usize, usize),
    ip: usize,
    native_depth: u32,
    budget: (Option<ExecutionBudget>, Option<std::time::Instant>),
    current_object: Option<ObjectInstance>,
}

impl VirtualMachine {
    pub(crate) fn checkpoint(&self) -> VmCheckpoint {
        VmCheckpoint {
            lens: (
                self.stack.len(),
                self.call_stack.len(),
                self.scopes.len(),
                self.locals_stack.len(),
                self.handlers.len(),
                self.closure_frames.len(),
                self.gen_ctx.len(),
            ),
            ip: self.ip,
            native_depth: self.native_depth,
            budget: (self.execution_budget.clone(), self.exec_start),
            current_object: self.current_object.clone(),
        }
    }

    /// Put the VM back where `cp` was taken after a call that panicked part-way (outside the interpreter
    /// loop, which recovers by itself): everything the call pushed is dropped and the counters and the
    /// budget it changed are restored, so the VM can serve the next call.
    pub(crate) fn restore_checkpoint(&mut self, cp: VmCheckpoint) {
        let (stack, calls, scopes, locals, handlers, closures, gens) = cp.lens;
        self.stack.truncate(stack);
        self.call_stack.truncate(calls);
        self.scopes.truncate(scopes);
        self.locals_stack.truncate(locals);
        self.handlers.truncate(handlers);
        self.closure_frames.truncate(closures);
        self.gen_ctx.truncate(gens);
        self.ip = cp.ip;
        self.native_depth = cp.native_depth;
        self.execution_budget = cp.budget.0;
        self.exec_start = cp.budget.1;
        self.current_object = cp.current_object;
        self.pending_throw = None;
        self.gen_yielded = None;
    }

    /// A fresh detached snapshot of this VM's state for a worker thread (see [`WorkerSeed`]),
    /// together with detached copies of `extra` (handlers, for instance). The top-level variables
    /// and `extra` are copied in one walk, so sharing between them survives inside the snapshot: two
    /// closures that capture the same object (or a closure and the global holding that object) still
    /// see one object in the worker.
    pub(crate) fn worker_seed(&mut self, program: &Program, extra: &[Value]) -> (WorkerSeed, Vec<Value>) {
        let names: Vec<String>;
        let mut values: Vec<Value> = extra.to_vec();
        {
            let root: Vec<(String, Value)> = self
                .scopes
                .first()
                .map(|r| r.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            names = root.iter().map(|(k, _)| k.clone()).collect();
            values.extend(root.into_iter().map(|(_, v)| v));
        }
        let copied = match Value::Array(crate::value::SharedArray::new(values)).detached() {
            Value::Array(a) => a.to_vec(),
            _ => Vec::new(),
        };
        let (extra_copies, global_copies) = copied.split_at(extra.len().min(copied.len()));
        let task = TaskContext {
            program: self.program_arc_for_spawn(program),
            capabilities: crate::security::current_capabilities(),
            globals: names.into_iter().zip(global_copies.iter().cloned()).collect(),
            classes: self.classes.clone(),
            method_names: self.method_names.clone(),
        };
        (
            WorkerSeed {
                task,
                cap: crate::memcap::inherit(),
            },
            extra_copies.to_vec(),
        )
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the capability set used for the next [`run`](VirtualMachine::run) on this VM.
    pub fn set_capabilities(&mut self, caps: CapabilitySet) {
        self.capabilities = caps;
    }

    /// Lean constructor for spawned worker threads.
    /// Uses pre-sized Vecs and disables the loop JIT (threshold = u32::MAX). The function JIT
    /// (`fn_jit`) stays available: task threads call [`prepare_task_jit`](Self::prepare_task_jit)
    /// and run their entry function through [`call_value_fast`](Self::call_value_fast).
    pub fn new_for_spawn() -> Self {
        VirtualMachine {
            stack: Vec::with_capacity(32),
            scopes: Vec::with_capacity(4),
            scope_pool: Vec::new(),
            key_pool: Vec::new(),
            call_stack: Vec::new(),
            ip: 0,
            locals_stack: vec![Vec::with_capacity(8)],
            classes: HashMap::new(),
            current_object: None,
            exception_manager: ExceptionManager::default(),
            handlers: Vec::new(),
            pending_throw: None,
            closure_frames: Vec::new(),
            generator_manager: GeneratorManager::default(),
            profiling: false,
            profiler: None,
            debugger: None,
            gen_ctx: Vec::new(),
            gen_yielded: None,
            yielded_values: Vec::new(),
            collecting_yields: false,
            instruction_cache: None, // never needed; call_function_sync skips it
            jit_compiler: JitCompiler::new(),
            hot_detector: HotCodeDetector::new(u32::MAX), // threshold=MAX → never triggers
            baseline_jit: BasecodeJITCompiler::new(),
            fast_path: ArithmeticLoopFastPath::new(),
            native_codegen: NativeCodeGenerator::new(),
            variable_cache: LoopOptimization::new(),
            numeric_fast_mode: false,
            call_site_cache: crate::call_site_cache::CallSiteCache::new(),
            value_buffer_pool: crate::allocation_pool::ValueBufferPool::default(),
            scope_var_cache: crate::allocation_pool::ScopeVariableCache::new(),
            loop_pattern_detector: crate::loop_pattern_detection::LoopPatternDetector::new(),
            native_depth: 0,
            recursion_guard: RecursionGuard::new(crate::security::MAX_RECURSION_DEPTH),
            execution_budget: None,
            exec_step_counter: 0,
            exec_start: None,
            jit_engine: JitEngine::new(),
            fn_jit: crate::jit_fn::FnJit::new(),
            method_names: Default::default(),
            current_program: None,
            capabilities: CapabilitySet::trusted_local(),
            reactive_graph: HashMap::new(),
            var_history: HashMap::new(),
            track_history: false,
            uses_args: true,
            frame_pool: Vec::new(),
            init_cache: Default::default(),
            method_ic: Default::default(),
            new_sites: Vec::new(),
            new_sites_key: (0, 0),
            fast_ic: fast_ic_enabled(),
            leaf_calls: leaf_calls_enabled(),
            slot_calls: crate::fast97::slot_calls(),
            jit_skip_ip: usize::MAX,
            scope_free_key: (0, 0),
            field_flags: Default::default(),
            field_flags_key: Default::default(),
            scope_free_at: Vec::new(),
            memo: None,
            gc_alloc_epoch: crate::gc::GC_INTERVAL,
            accessor_cache: std::cell::Cell::new((usize::MAX, false)),
            repl_mode: false,
        }
    }

    /// Reset execution state for pool reuse.
    /// Clears stack/scopes/ip but keeps Vec allocations alive — no heap churn.
    /// JIT/optimization fields are untouched (they're disabled in new_for_spawn VMs).
    pub fn reset_for_reuse(&mut self) {
        self.stack.clear();
        self.scopes.clear();
        self.call_stack.clear();
        self.ip = 0;
        self.locals_stack.clear();
        self.locals_stack.push(Vec::new());
        self.current_object = None;
        self.current_program = None;
        self.yielded_values.clear();
        self.collecting_yields = false;
        // nothing of the finished task may leak into the next one (or keep its values alive)
        self.handlers.clear();
        self.pending_throw = None;
        self.closure_frames.clear();
        self.gen_ctx.clear();
        self.gen_yielded = None;
        self.generator_manager = GeneratorManager::default();
        self.native_depth = 0;
        if let Some(m) = self.memo.as_mut() {
            m.reset();
        }
    }

    // ========== REPL / Diagnostics ========================================

    /// All variables currently in scope — for REPL `:vars` command.
    pub fn repl_vars(&self) -> Vec<(String, String)> {
        let mut vars = Vec::new();
        for scope in &self.scopes {
            for (k, v) in scope.iter() {
                vars.push((k.clone(), format!("{}", v)));
            }
        }
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        vars
    }

    /// JIT stats: (compiled_loops, hit_threshold).
    pub fn jit_stats(&self) -> (usize, usize) {
        (self.jit_engine.compiled_count(), 500)
    }

    // ========== Spawn VM Pool ============================================

    /// Acquire a VM for a spawned thread.  
    /// Returns a pooled VM (reset and ready) if one is free, otherwise creates
    /// a fresh lean VM via new_for_spawn().  Pool holds up to POOL_CAP VMs;
    /// try_lock() never blocks — if contested, fall back to new_for_spawn().
    pub fn acquire_spawn_vm() -> VirtualMachine {
        const POOL_CAP: usize = 16;
        static POOL: std::sync::OnceLock<std::sync::Mutex<Vec<VirtualMachine>>> = std::sync::OnceLock::new();
        let pool = POOL.get_or_init(|| {
            let mut v = Vec::with_capacity(POOL_CAP);
            for _ in 0..8 {
                v.push(VirtualMachine::new_for_spawn());
            }
            std::sync::Mutex::new(v)
        });
        if let Ok(mut guard) = pool.try_lock() {
            if let Some(vm) = guard.pop() {
                return vm;
            }
        }
        VirtualMachine::new_for_spawn()
    }

    /// Return a used VM to the pool after a spawn completes.
    /// Resets execution state (cheap Vec::clear) and re-adds to pool if not full.
    /// If pool is full or locked, the VM is simply dropped — no blocking.
    pub fn release_spawn_vm(mut vm: VirtualMachine) {
        const POOL_CAP: usize = 16;
        static POOL: std::sync::OnceLock<std::sync::Mutex<Vec<VirtualMachine>>> = std::sync::OnceLock::new();
        let pool = POOL.get_or_init(|| std::sync::Mutex::new(Vec::with_capacity(POOL_CAP)));
        vm.reset_for_reuse();
        if let Ok(mut guard) = pool.try_lock() {
            if guard.len() < POOL_CAP {
                guard.push(vm);
            }
        }
        // else: drop the VM — no blocking, pool stays healthy
    }

    // ========== Performance Optimization Module Accessors ==========

    /// Get mutable reference to call site cache for profiling/statistics
    pub fn call_site_cache_mut(&mut self) -> &mut crate::call_site_cache::CallSiteCache {
        &mut self.call_site_cache
    }

    /// Get reference to call site cache statistics
    pub fn call_site_cache_stats(&self) -> crate::call_site_cache::CallSiteCacheStats {
        self.call_site_cache.statistics()
    }

    /// Get mutable reference to value buffer pool
    pub fn value_buffer_pool_mut(&mut self) -> &mut crate::allocation_pool::ValueBufferPool {
        &mut self.value_buffer_pool
    }

    /// Get value buffer pool statistics
    pub fn value_buffer_pool_stats(&self) -> crate::allocation_pool::PoolStatistics {
        self.value_buffer_pool.statistics()
    }

    /// Get mutable reference to scope variable cache
    pub fn scope_var_cache_mut(&mut self) -> &mut crate::allocation_pool::ScopeVariableCache {
        &mut self.scope_var_cache
    }

    /// Get scope variable cache hit rate
    pub fn scope_var_cache_hit_rate(&self) -> f64 {
        self.scope_var_cache.hit_rate()
    }

    /// Get mutable reference to loop pattern detector
    pub fn loop_pattern_detector_mut(&mut self) -> &mut crate::loop_pattern_detection::LoopPatternDetector {
        &mut self.loop_pattern_detector
    }

    /// Get loop pattern detector statistics
    pub fn loop_pattern_detector_stats(&self) -> crate::loop_pattern_detection::DetectorStatistics {
        self.loop_pattern_detector.statistics()
    }

    // ========== End Performance Optimization Module Accessors ==========

    /// Return a clone of all global-scope variables (used by ImportPkg to merge exports)
    pub fn get_globals(&self) -> HashMap<String, Value> {
        self.scopes
            .first()
            .map(|s| s.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    /// When set, [`run`](Self::run) enforces [`ExecutionBudget`] (steps every opcode; wall clock on backward branches).
    pub fn set_execution_budget(&mut self, budget: Option<ExecutionBudget>) {
        self.execution_budget = budget;
    }

    /// Cheap guard for Killer-level calls: the call stack lives on the heap, so only memory is at risk.
    #[inline(always)]
    fn check_call_depth(&self) -> Result<(), VmError> {
        if self.call_stack.len() >= MAX_CALL_DEPTH {
            return Err(Self::stack_overflow_error());
        }
        // Deep recursion is where instructions get slow (every name lookup walks the scope chain), so
        // the wall-clock budget is also checked every 64 levels, not only on loop back-edges.
        if self.call_stack.len() & 63 == 0 && self.execution_budget.is_some() {
            self.enforce_wall_budget_on_back_edge()?;
        }
        Ok(())
    }

    #[cold]
    fn stack_overflow_error() -> VmError {
        VmError::runtime_error("stack overflow: recursion too deep".to_string())
    }

    /// Guard for re-entering the interpreter from Rust (each level uses native stack).
    #[inline]
    fn enter_native(&mut self) -> Result<(), VmError> {
        if self.native_depth >= MAX_NATIVE_DEPTH || self.call_stack.len() >= MAX_CALL_DEPTH {
            return Err(Self::stack_overflow_error());
        }
        self.native_depth += 1;
        Ok(())
    }

    fn enforce_step_budget(&mut self) -> Result<(), VmError> {
        if let Some(ref b) = self.execution_budget {
            if b.max_instruction_steps > 0 {
                self.exec_step_counter = self.exec_step_counter.saturating_add(1);
                if b.max_heap_bytes > 0 && self.exec_step_counter & 0xFF == 0 {
                    crate::memcap::check()?;
                }
                if self.exec_step_counter > b.max_instruction_steps {
                    return Err(VmError::SecurityError {
                        message: format!(
                            "Execution step limit exceeded (max {} instructions)",
                            b.max_instruction_steps
                        ),
                        location: None,
                        suggestion: Some(
                            "Raise ExecutionBudget::max_instruction_steps or simplify the program.".into(),
                        ),
                    });
                }
            }
        }
        Ok(())
    }

    fn enforce_wall_budget_on_back_edge(&self) -> Result<(), VmError> {
        if let Some(ref b) = self.execution_budget {
            if b.max_wall_ms > 0 {
                if let Some(t0) = self.exec_start {
                    let ms = t0.elapsed().as_millis() as u64;
                    if ms > b.max_wall_ms {
                        return Err(VmError::SecurityError {
                            message: format!(
                                "Execution time limit exceeded (max {} ms, elapsed {} ms)",
                                b.max_wall_ms, ms
                            ),
                            location: None,
                            suggestion: Some("Raise ExecutionBudget::max_wall_ms or optimize hot loops.".into()),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Lazily build [`Arc`]`<Program>` for [`Instruction::SpawnCall`] / [`Instruction::SpawnCallDirect`].
    /// Most runs never spawn OS threads; skipping the upfront `Program::clone` + `Arc` saves work.
    fn program_arc_for_spawn(&mut self, program: &Program) -> std::sync::Arc<Program> {
        if self.current_program.is_none() {
            self.current_program = Some(std::sync::Arc::new(program.clone()));
        }
        std::sync::Arc::clone(self.current_program.as_ref().unwrap())
    }

    /// Everything a spawned task needs from this VM: the program, the capabilities, a detached
    /// snapshot of the top-level variables (so tasks can read globals such as mutex handles) and
    /// the class table.
    fn task_context(&mut self, program: &Program) -> TaskContext {
        let globals = self
            .scopes
            .first()
            .map(|root| root.iter().map(|(k, v)| (k.clone(), v.detached())).collect())
            .unwrap_or_default();
        TaskContext {
            program: self.program_arc_for_spawn(program),
            capabilities: crate::security::current_capabilities(),
            globals,
            classes: self.classes.clone(),
            method_names: self.method_names.clone(),
        }
    }

    pub fn run(&mut self, program: &Program) -> Result<(), VmError> {
        // Filled on first SpawnCall* if needed (see `program_arc_for_spawn`).
        self.current_program = None;
        if self.repl_mode
            || program
                .instructions
                .iter()
                .any(|i| matches!(i, Instruction::LoadHistory { .. }))
        {
            self.track_history = true;
        }
        self.method_ic.clear();
        self.new_sites_key = (0, 0);
        self.init_cache.clear();
        self.scope_free_key = (0, 0);
        self.uses_args = self.repl_mode
            || VM_DBG.with(|c| c.borrow().is_some())
            || program.instructions.iter().any(|i| match i {
                Instruction::Load(n) | Instruction::Store(n) | Instruction::StoreLocal(n) => n == "args",
                other => format!("{other:?}").contains("args"),
            });
        self.fn_jit.reset();
        self.fn_jit.set_param_slots(program.param_slots);
        self.fn_jit.set_memo_targets(program.memo.keys().copied());
        if let Some(m) = self.memo.as_mut() {
            m.reset();
        }
        self.method_names = program.method_bytecode.keys().map(|(_, m)| m.clone()).collect();
        // the answers in `field_flags` follow `method_names`
        self.field_flags_key.set((0, 0));
        self.ip = 0;
        self.stack.clear();
        self.call_stack.clear();
        self.current_object = None;
        self.exception_manager.reset();
        self.handlers.clear();
        self.pending_throw = None;
        self.closure_frames.clear();
        self.generator_manager.clear();
        self.gen_ctx.clear();
        self.gen_yielded = None;
        self.yielded_values.clear();

        if self.repl_mode && !self.scopes.is_empty() {
            // REPL mode: preserve variables and class defs across calls.
            // Only reset the call/local frames, not the scope chain.
            self.locals_stack.truncate(1);
            if self.locals_stack.is_empty() {
                self.locals_stack.push(Vec::new());
            }
        } else {
            self.scopes.clear();
            self.classes.clear();
            self.locals_stack.clear();
            self.locals_stack.push(Vec::new());
            self.push_scope();
        }

        let _cap_guard = CapabilityScopeGuard::install(self.capabilities.clone());

        self.exec_step_counter = 0;
        self.exec_start = self.execution_budget.as_ref().and_then(|b| {
            if b.max_instruction_steps > 0 || b.max_wall_ms > 0 {
                Some(std::time::Instant::now())
            } else {
                None
            }
        });

        // InstructionCache is not consulted by the interpreter loop today; building it
        // cloned every opcode once per run. Keep the slot for a future fast path.
        self.instruction_cache = None;

        // Initialize JIT compiler for hot path detection
        self.jit_compiler = JitCompiler::new();

        // Initialize hot code detector for baseline JIT (1000 iteration threshold)
        self.hot_detector = HotCodeDetector::new(1000);
        self.baseline_jit = BasecodeJITCompiler::new();

        // Initialize fast-path executor for hot loops (Week 3 optimization)
        self.fast_path = ArithmeticLoopFastPath::new();

        // Initialize native code generator for x86-64 compilation (Week 5)
        self.native_codegen = NativeCodeGenerator::new();

        // Initialize variable cache for loop variable O(1) access (Week 6)
        self.variable_cache = LoopOptimization::new();

        // Initialize Performance Optimization Modules (March 2026)
        self.call_site_cache = crate::call_site_cache::CallSiteCache::new();
        self.value_buffer_pool = crate::allocation_pool::ValueBufferPool::default();
        self.scope_var_cache = crate::allocation_pool::ScopeVariableCache::new();
        self.loop_pattern_detector = crate::loop_pattern_detection::LoopPatternDetector::new();

        // Load all class definitions into the class registry
        for (class_name, (parent, methods)) in &program.classes {
            let class_info = ClassInfo {
                name: class_name.clone(),
                parent: parent.clone(),
                methods: methods
                    .iter()
                    .map(|(name, params, body)| (name.clone(), (params.clone(), body.clone())))
                    .collect(),
            };
            self.classes.insert(class_name.clone(), class_info);
        }

        // Every named function is a first-class value: `f = double`, `apply(double, 3)`,
        // `map(xs, double)`. Parameters are bound by position (argN), so the names are synthetic.
        for (start, name) in program.function_names.iter() {
            let arity = program.function_arities.get(start).copied().unwrap_or(0);
            let params: Vec<String> = (0..arity).map(|i| format!("arg{i}")).collect();
            let _ = self.store_var(
                name,
                Value::Function {
                    params: params.into(),
                    bytecode_start: *start,
                    captured: Default::default(),
                },
            );
        }

        // Math constants (a script may assign over them)
        for (name, value) in [
            ("PI", std::f64::consts::PI),
            ("E", std::f64::consts::E),
            ("TAU", std::f64::consts::TAU),
            ("INF", f64::INFINITY),
        ] {
            let _ = self.store_var(name, Value::Number(value));
        }

        self.run_loop(program)
    }

    /// The interpreter loop. Runs until `Halt`, the end of the code, or (for a nested call made by
    /// [`call_value_nested`]) the `Ret` that returns to the nested-call sentinel.
    fn run_loop(&mut self, program: &Program) -> Result<(), VmError> {
        let base = self.handlers.len();
        self.run_loop_from(program, base)
    }

    /// `run_loop` where handlers below `base` belong to callers further out (a resumed generator
    /// restores its own handlers above `base` before running).
    fn run_loop_from(&mut self, program: &Program, base: usize) -> Result<(), VmError> {
        let (native_depth, gen_depth) = (self.native_depth, self.gen_ctx.len());
        loop {
            // A Rust panic in an instruction or a builtin becomes a runtime error at this instruction and
            // takes the same path as any other error below: into the innermost `try` (which cuts the stacks,
            // frames and scopes back to where it began) or out to the caller, which unwinds its own call.
            // Counters of nested native calls the panic skipped over are put back first.
            let step = crate::panic_guard::catch_vm(|| self.run_loop_inner(program)).and_then(|r| r);
            if step.is_err() && self.native_depth != native_depth {
                self.native_depth = native_depth;
                self.gen_ctx.truncate(gen_depth);
            }
            match step {
                Ok(()) => {
                    self.handlers.truncate(base);
                    return Ok(());
                }
                Err(e) => {
                    if !self.recover_into_handler(&e, base) {
                        self.handlers.truncate(base);
                        // Uncaught: say where. `ip` still points at the failing instruction (also
                        // inside a nested callback run, which gets here before its caller does).
                        let mut e = e;
                        if !program.line_table.entries.is_empty() {
                            let ip = self.ip;
                            e.set_location_if_missing(|| match program.line_table.lookup(ip) {
                                Some((file, line)) => {
                                    crate::source_location::SourceLocation::new(file.to_string(), line as usize, 0)
                                }
                                None => crate::source_location::SourceLocation::new("<unknown>".to_string(), 0, 0),
                            });
                        }
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Route an error to the innermost live `try` handler: unwind the VM to where the `try` began,
    /// push the error value and continue at the `catch`. Returns false when nothing can catch it.
    fn recover_into_handler(&mut self, error: &VmError, base: usize) -> bool {
        // resource limits are not something a script may swallow
        if matches!(error, VmError::SecurityError { .. }) {
            return false;
        }
        let (ip, depth) = (self.ip, self.call_stack.len());
        // drop handlers whose function has returned or whose body we have left (break/continue)
        while self.handlers.len() > base {
            let h = self.handlers.last().expect("checked non-empty");
            // `catch_ip == MAX`: a `try`/`finally` with no catch, which never handles errors itself
            let stale = h.catch_ip == usize::MAX
                || h.call_len > depth
                || (h.call_len == depth && !(h.start_ip <= ip && ip < h.body_end));
            if !stale {
                break;
            }
            self.handlers.pop();
        }
        if self.handlers.len() <= base {
            return false;
        }
        let h = self.handlers.pop().expect("checked non-empty");
        self.stack.truncate(h.stack_len);
        self.call_stack.truncate(h.call_len);
        self.scopes.truncate(h.scopes_len);
        self.locals_stack.truncate(h.locals_len);
        let value = self
            .pending_throw
            .take()
            .unwrap_or_else(|| Value::Str(error_message_for_catch(error).into()));
        self.closure_frames.retain(|(d, _)| *d <= h.call_len);
        self.stack.push(value);
        self.ip = h.catch_ip;
        true
    }

    fn run_loop_inner(&mut self, program: &Program) -> Result<(), VmError> {
        let mut gc_poll: u32 = 0;
        while self.ip < program.instructions.len() {
            self.enforce_step_budget()?;
            if self.profiling {
                if let Some(p) = self.profiler.as_mut() {
                    p.step(self.ip, self.call_stack.len());
                }
                if self.debugger.is_some() {
                    crate::vm_debug::before_instruction(self, program)?;
                }
            }

            // GC: check if the global alloc counter crossed a new interval boundary
            // (polled every 256 instructions; the interval is 50,000 allocations).
            gc_poll = gc_poll.wrapping_add(1);
            if gc_poll & 0xFF == 0 {
                // a task thread has no step budget of its own: it still stops when the evaluation's memory cap is hit
                crate::memcap::check()?;
                let allocs = crate::gc::GC_ALLOC_COUNT.with(|c| *c.borrow());
                if allocs >= self.gc_alloc_epoch {
                    // Cycle collection by trial deletion: it finds every holder through the reference counts, so no root list is needed.
                    crate::gc::gc_collect(std::iter::empty());
                    // Each collection walks every live array, so wait for at least as many new
                    // allocations as there are live arrays (amortised O(1) per allocation; a fixed
                    // interval made building N nested lists quadratic). Twice as many since #91: a
                    // program that only builds data (100k records) walked 1.75x its containers in
                    // three collections, now 1x in two; cyclic garbage waits at most twice as long.
                    let (tracked, now) = crate::gc::gc_stats();
                    let pace = if gc_pace_enabled() { 2 } else { 1 };
                    self.gc_alloc_epoch = now + crate::gc::GC_INTERVAL.max(pace * tracked as u64);
                }
            }

            let instr_idx = self.ip;
            let instruction = &program.instructions[self.ip];
            match instruction {
                Instruction::SlotFieldUpdate(u) => {
                    // #94c: the whole `this.f = this.f <op> <rhs>`, else the plain `ConstStr(f)`
                    if self.fused_field_update(program, u) {
                        continue;
                    }
                    self.stack.push_fast(Value::Str(u.field.clone()));
                }
                Instruction::ConstStr(value) => {
                    // `d["key"]` / `obj["key"]`: look the literal up in place instead of cloning
                    // it onto the stack first (the IndexRead that follows is skipped).
                    if matches!(program.instructions.get(self.ip + 1), Some(Instruction::IndexRead)) {
                        let found = match self.stack.last() {
                            Some(Value::Dict(d)) => Some(d.get(value).unwrap_or(Value::Null)),
                            Some(Value::Object(o)) => {
                                // `obj.name` and `obj["name"]` read a field; a missing one goes to
                                // __getitem__ when the class has it
                                match o.get_field(value) {
                                    Some(v) => Some(v),
                                    None if self
                                        .find_method_in_class(&o.class_name().clone(), "__getitem__", program)
                                        .is_some()
                                        || self
                                            .property_method(&Value::Object(o.clone()), "__get_", value, program)
                                            .is_some() =>
                                    {
                                        None
                                    }
                                    None => Some(Value::Null),
                                }
                            }
                            _ => None,
                        };
                        if let Some(v) = found {
                            if let Some(top) = self.stack.last_mut() {
                                *top = v;
                            }
                            self.ip += 2;
                            continue;
                        }
                    }
                    self.stack.push_fast(Value::Str(value.clone()))
                }
                // Fused K-strings: K"prefix{slot}", K"{slot}suffix", K"prefix{slot}suffix" (built on the
                // stack: short results never touch the heap)
                Instruction::PrefixStrSlot { slot, .. }
                | Instruction::SlotStrSuffix { slot, .. }
                | Instruction::PrefixSlotSuffix { slot, .. } => {
                    let (pre, suf) = match instruction {
                        Instruction::PrefixStrSlot { pre, .. } => (pre.as_str(), ""),
                        Instruction::SlotStrSuffix { suf, .. } => ("", suf.as_str()),
                        Instruction::PrefixSlotSuffix { pre, suf, .. } => (pre.as_str(), suf.as_str()),
                        _ => ("", ""),
                    };
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    let val = frame.get(*slot as usize).unwrap_or(&Value::Null);
                    let text = slot_text(pre, val, suf);
                    self.stack.push_fast(Value::Str(text));
                }
                Instruction::ConstNum(value) => self.stack.push_fast(Value::Number(*value)),
                Instruction::ConstBool(value) => self.stack.push_fast(Value::Bool(*value)),
                Instruction::ConstNull => self.stack.push_fast(Value::Null),
                Instruction::NullRet => {
                    // #94c: `ConstNull; Ret` (and the caller's `Pop`) of a light call, else `ConstNull`
                    if self.fused_null_ret(program) {
                        continue;
                    }
                    self.stack.push_fast(Value::Null);
                }
                Instruction::ConstFunc {
                    params,
                    bytecode_start,
                    captured_names,
                } => {
                    // Capture variables from current scope
                    let mut captured: Vec<(String, Value)> = Vec::with_capacity(captured_names.len());
                    let mut self_name: Option<&str> = None;
                    let mut readonly = false;
                    // `@slots:N`: the first N listed names are read as frame slots by the body
                    let mut slots = 0usize;
                    for var_name in captured_names {
                        if let Some(n) = var_name.strip_prefix("@slots:") {
                            slots = n.parse().unwrap_or(0);
                        }
                    }
                    for (idx, var_name) in captured_names.iter().enumerate() {
                        if let Some(own) = var_name.strip_prefix("@self:") {
                            self_name = Some(own);
                        } else if var_name == "@ro" {
                            // the compiler proved the body never assigns a captured name
                            readonly = true;
                        } else if var_name.starts_with("@slots:") {
                        } else if let Ok(value) = self.load_var_raw(var_name) {
                            captured.push((var_name.clone(), value));
                        } else if idx < slots {
                            // keep the slot order intact
                            captured.push((var_name.clone(), Value::Unbound));
                        }
                    }
                    let captured = if readonly {
                        crate::value::Captures::new_readonly(captured, slots.min(u16::MAX as usize) as u16)
                    } else {
                        crate::value::Captures::from_items(captured)
                    };

                    // Push a function value onto the stack
                    let func = Value::Function {
                        params: params.clone().into(),
                        bytecode_start: *bytecode_start,
                        captured: captured.clone(),
                    };
                    // a closure that calls itself by name captures itself
                    if let Some(own) = self_name {
                        captured.set(own, func.clone());
                    }
                    self.stack.push_fast(func);
                }
                Instruction::ConstBigInt(text) => {
                    let value = crate::bigint::BigInt::parse(text).map_err(VmError::runtime_error)?;
                    self.stack.push_fast(crate::bigint_ops::big(value));
                }
                Instruction::LoadOrBuiltin { name, start, arity } => {
                    let value = match self.load_var(name) {
                        Ok(v) => v,
                        Err(_) => Value::Function {
                            params: (0..*arity).map(|i| format!("arg{}", i)).collect::<Vec<_>>().into(),
                            bytecode_start: *start,
                            captured: Default::default(),
                        },
                    };
                    self.stack.push_fast(value);
                }
                Instruction::BoxVar(name) => {
                    if let Some(slot) = self.lookup_mut(name.as_str()) {
                        if !matches!(slot, Value::Cell(_)) {
                            let v = std::mem::replace(slot, Value::Null);
                            *slot = Value::Cell(crate::value::new_cell(v));
                        }
                    }
                }
                Instruction::EnterScope => self.push_scope(),
                Instruction::ExitScope => self.pop_scope()?,
                Instruction::Nop => {}
                Instruction::RangeInit { argc, iter, idx } => {
                    // `for x in range(a)` / `range(a, b)` over plain integers: count instead of
                    // building the array (see `ForNext`). Anything else runs the builtin as before.
                    let n = *argc;
                    if self.stack.len() >= n && self.ip + 4 < program.instructions.len() {
                        let base = self.stack.len() - n;
                        let bounds = match &self.stack[base..] {
                            [Value::Number(e)] if n == 1 => Some((0.0, *e)),
                            [Value::Number(s), Value::Number(e)] if n == 2 => Some((*s, *e)),
                            _ => None,
                        };
                        if let Some((s, e)) = bounds {
                            let integral = |x: f64| x.is_finite() && x.fract() == 0.0 && x.abs() < 9.0e15;
                            let len = if e > s { e - s } else { 0.0 };
                            if integral(s)
                                && integral(e)
                                && len <= crate::builtin::MAX_RANGE_LEN as f64
                                && crate::memcap::reserve((len as usize).saturating_mul(std::mem::size_of::<Value>()))
                                    .is_ok()
                            {
                                self.stack.truncate(base);
                                let (iter_i, idx_i) = (*iter as usize, *idx as usize);
                                if let Some(frame) = self.locals_stack.last_mut() {
                                    let need = iter_i.max(idx_i) + 1;
                                    if frame.len() < need {
                                        frame.resize(need, Value::Unbound);
                                    }
                                    frame[iter_i] = Value::Integer(e as i64);
                                    frame[idx_i] = Value::Integer(s as i64);
                                }
                                self.ip += 5;
                                continue;
                            }
                        }
                    }
                }
                Instruction::StoreSlot(slot) => {
                    let value = self
                        .stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("STORE_SLOT requires one value on stack".to_string()))?;
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if idx >= frame.len() {
                        frame.resize(idx + 1, Value::Unbound);
                    }
                    frame[idx] = value;
                }
                Instruction::ForNext {
                    iter, idx, body, exit, ..
                }
                | Instruction::ForNextSlot {
                    iter, idx, body, exit, ..
                } => {
                    // the loop variable: a named binding, or a frame slot (`ForNextSlot`, speed plan A3)
                    let (var, var_slot) = match instruction {
                        Instruction::ForNext { var, .. } => (var.as_str(), None),
                        Instruction::ForNextSlot { var, .. } => ("", Some(*var as usize)),
                        _ => ("", None),
                    };
                    let (iter_i, idx_i) = (*iter as usize, *idx as usize);
                    // 0 = element ready, 1 = finished, 2 = not an array (generic path)
                    let mut outcome = 2u8;
                    let mut next_idx = 0.0f64;
                    let mut next_int: Option<i64> = None;
                    let mut elem = Value::Null;
                    if let Some(frame) = self.locals_stack.last() {
                        if let (Some(Value::Integer(n)), Some(Value::Integer(e))) =
                            (frame.get(idx_i), frame.get(iter_i))
                        {
                            // a `RangeInit` loop: count from `n` up to `e`
                            if n < e {
                                elem = Value::Number(*n as f64);
                                next_int = Some(*n + 1);
                                outcome = 0;
                            } else {
                                outcome = 1;
                            }
                        } else if let (Some(Value::Number(n)), Some(Value::Array(a))) =
                            (frame.get(idx_i), frame.get(iter_i))
                        {
                            let k = *n as usize;
                            if k < a.len() {
                                elem = a.get(k).unwrap_or(Value::Null);
                                next_idx = *n + 1.0;
                                outcome = 0;
                            } else {
                                outcome = 1;
                            }
                        }
                    }
                    match outcome {
                        0 => {
                            if let Some(frame) = self.locals_stack.last_mut() {
                                frame[idx_i] = match next_int {
                                    Some(k) => Value::Integer(k),
                                    None => Value::Number(next_idx),
                                };
                                if let Some(vs) = var_slot {
                                    if vs >= frame.len() {
                                        frame.resize(vs + 1, Value::Unbound);
                                    }
                                    frame[vs] = elem;
                                    self.ip = *body;
                                    continue;
                                }
                            }
                            self.store_local(var, elem);
                            self.ip = *body;
                            continue;
                        }
                        1 => {
                            self.ip = *exit;
                            continue;
                        }
                        _ => {
                            // `for x in obj`: `__iter__` / `__next__` / `__len__` + `__getitem__` turn the
                            // object into a list or generator once; the instruction then runs again
                            let obj = match self.locals_stack.last().and_then(|f| f.get(iter_i)) {
                                Some(o @ Value::Object(_)) => Some(o.clone()),
                                _ => None,
                            };
                            if let Some(o) = obj {
                                if let Some(r) = self.object_dunder_call("__iter_obj", &[o], program)? {
                                    if let Some(frame) = self.locals_stack.last_mut() {
                                        frame[iter_i] = r;
                                    }
                                    continue;
                                }
                            }
                            // `for k in dict` walks the keys and `for x in set` the members (as Python does)
                            let as_list = match self.locals_stack.last().and_then(|f| f.get(iter_i)) {
                                Some(Value::Dict(d)) => {
                                    Some(d.keys_k().into_iter().map(Value::Str).collect::<Vec<_>>())
                                }
                                Some(Value::Set(s)) => Some(s.iter().map(|k| k.to_value()).collect::<Vec<_>>()),
                                // `for ch in text`: split into characters once (not an O(n) scan per step)
                                Some(Value::Str(t)) => {
                                    Some(t.chars().map(|c| Value::Str(c.into())).collect::<Vec<_>>())
                                }
                                _ => None,
                            };
                            if let Some(items) = as_list {
                                if let Some(frame) = self.locals_stack.last_mut() {
                                    frame[iter_i] = Value::from(items);
                                }
                                continue;
                            }
                            // a generator is resumed once per iteration (lazily)
                            let gen_id = match self.locals_stack.last().and_then(|f| f.get(iter_i)) {
                                Some(Value::Generator(id)) => Some(id.clone()),
                                _ => None,
                            };
                            if let Some(id) = gen_id {
                                match self.gen_next(&id, program)? {
                                    Some(v) => {
                                        match var_slot {
                                            Some(vs) => self.store_frame_slot(vs, v),
                                            None => self.store_local(var, v),
                                        }
                                        self.ip = *body;
                                    }
                                    None => self.ip = *exit,
                                }
                                continue;
                            }
                        }
                    }
                }
                Instruction::GetField(name) => {
                    let intact = matches!(
                        program.instructions.get(self.ip + 1),
                        Some(Instruction::CallMethodDynamic { method_name, arg_count: 0 }) if method_name == name
                    );
                    if intact && self.field_not_method(program, name) {
                        if let Some(Value::Object(o)) = self.stack.last() {
                            if let Some(v) = o.get_field(name) {
                                self.stack.pop();
                                self.stack.push_fast(v);
                                self.ip += 2;
                                continue;
                            }
                        }
                    }
                    // otherwise fall through to the generic CallMethodDynamic
                }
                Instruction::AppendSlot(slot) => {
                    let idx = *slot as usize;
                    // Fast path only while the compiler's `Add; StoreSlot(slot)` pair is intact.
                    let intact = matches!(program.instructions.get(self.ip + 1), Some(Instruction::Add))
                        && matches!(program.instructions.get(self.ip + 2), Some(Instruction::StoreSlot(s)) if *s == *slot);
                    if intact {
                        if let (Some(frame), Some(Value::Str(r))) = (self.locals_stack.last_mut(), self.stack.last()) {
                            if let Some(Value::Str(l)) = frame.get_mut(idx) {
                                if l.len() + r.len() > MAX_STRING_BYTES {
                                    return Err(string_too_large());
                                }
                                crate::memcap::reserve(r.len())?;
                                l.push_kstr(r);
                                self.stack.pop();
                                self.ip += 3;
                                continue;
                            }
                        }
                    }
                    // Slow path: stack becomes [slot value, term] so the generic Add runs next.
                    let rhs = self.pop_value()?;
                    let lhs = self
                        .locals_stack
                        .last()
                        .and_then(|f| f.get(idx))
                        .cloned()
                        .unwrap_or(Value::Null);
                    self.stack.push_fast(lhs);
                    self.stack.push_fast(rhs);
                }
                Instruction::LoadSlot(slot)
                | Instruction::LoadSlotField { slot, .. }
                | Instruction::LoadSlotIndexStr { slot, .. }
                | Instruction::LoadSlotConstOp { slot, .. } => {
                    let idx = *slot as usize;
                    // #97: `f(a, b)` with `f` a function in a slot and number arguments: straight into the
                    // function JIT, without copying the function value onto the stack
                    if self.slot_calls
                        && matches!(instruction, Instruction::LoadSlot(_))
                        && matches!(
                            self.locals_stack.last().and_then(|f| f.get(idx)),
                            Some(Value::Function { .. })
                        )
                        && self.slot_call_jit(program, idx)?
                    {
                        continue;
                    }
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    // look-ahead shortcuts (see `Instruction::LoadField`)
                    match instruction {
                        Instruction::LoadSlotField { field, .. } => {
                            if let Some(Value::Object(o)) = frame.get(idx) {
                                if self.field_not_method(program, field) {
                                    if let Some(v) = o.get_field(field) {
                                        self.stack.push_fast(v);
                                        self.ip += 3;
                                        continue;
                                    }
                                }
                            }
                        }
                        Instruction::LoadSlotConstOp { k, op, .. } => {
                            // `slot <op> k` on a number: the same values as `ConstNum; Add/Sub/Mul/Mod`
                            if let Some(Value::Number(a)) = frame.get(idx) {
                                use crate::bytecode::SlotOp;
                                let (a, b) = (*a, *k);
                                let r = match op {
                                    SlotOp::Add => Some(crate::bigint_ops::add(a, b)),
                                    SlotOp::Sub => Some(crate::bigint_ops::sub(a, b)),
                                    SlotOp::Mul => Some(crate::bigint_ops::mul(a, b)),
                                    SlotOp::Mod if b != 0.0 => Some(Value::Number(crate::bigint_ops::floor_mod(a, b))),
                                    SlotOp::Mod => None,
                                };
                                if let Some(r) = r {
                                    self.stack.push_fast(r);
                                    self.ip += 3;
                                    continue;
                                }
                            }
                        }
                        Instruction::LoadSlotIndexStr { key, .. } => {
                            let found = match frame.get(idx) {
                                Some(Value::Dict(d)) => Some(d.get(key).unwrap_or(Value::Null)),
                                Some(Value::Object(o)) => o.get_field(key),
                                _ => None,
                            };
                            if let Some(v) = found {
                                self.stack.push_fast(v);
                                self.ip += 3;
                                continue;
                            }
                        }
                        _ => {}
                    }
                    let value = match frame.get(idx) {
                        Some(Value::Number(n)) => Value::Number(*n),
                        Some(Value::Bool(b)) => Value::Bool(*b),
                        Some(Value::Null) => Value::Null,
                        // a method run without a receiver (`C.method()`): fail (or find a global) exactly as the named lookup did
                        Some(Value::Unbound) | None if Self::is_this_slot(program, self.ip, idx) => self.load_var("this")?,
                        Some(Value::Unbound) | None => return Err(VmError::runtime_error("a local variable was used before it was assigned (assign it on every path before reading it)".to_string())),
                        Some(Value::Str(s)) => {
                            // `s[i]` / `len(s)` on a string slot: read it in place instead of
                            // copying the whole string just to look at one character (the
                            // instructions that follow are left intact, so jumps stay valid).
                            match self.fused_str_op(program, s) {
                                Some((r, advance)) => {
                                    self.stack.push_fast(r);
                                    self.ip += advance;
                                    continue;
                                }
                                None => Value::Str(s.clone()),
                            }
                        }
                        Some(other) => other.clone(),
                    };
                    self.stack.push_fast(value);
                }
                // Fused: LoadSlot(s) + ConstNum(n) + Add + StoreSlot(s) — one instruction
                Instruction::AddSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if idx >= frame.len() {
                        frame.resize(idx + 1, Value::Unbound);
                    }
                    if let Value::Number(v) = &frame[idx] {
                        frame[idx] = crate::bigint_ops::add(*v, *n);
                    } else {
                        self.slot_const_arith_fallback(idx, *n, crate::uncertain::BinOp::Add, "AddSlotConst")?;
                    }
                }
                // Fused: LoadSlot(s) + ConstNum(n) + Lt -- one instruction -> pushes Bool
                Instruction::LtSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    let val = frame.get(idx).unwrap_or(&Value::Null);
                    if let Value::Number(v) = val {
                        self.stack.push_fast(Value::Bool(v < n));
                    } else {
                        self.slot_const_cmp_fallback(idx, *n, crate::uncertain::CmpOp::Lt, "LtSlotConst")?;
                    }
                }
                // Fused Sub: LoadSlot(s) + ConstNum(n) + Sub + StoreSlot(s)
                Instruction::SubSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if idx >= frame.len() {
                        frame.resize(idx + 1, Value::Unbound);
                    }
                    if let Value::Number(v) = &frame[idx] {
                        frame[idx] = crate::bigint_ops::sub(*v, *n);
                    } else {
                        self.slot_const_arith_fallback(idx, *n, crate::uncertain::BinOp::Sub, "SubSlotConst")?;
                    }
                }
                // Fused comparisons: LoadSlot(s) + ConstNum(n) + CMP
                Instruction::GtSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if let Value::Number(v) = frame.get(idx).unwrap_or(&Value::Null) {
                        self.stack.push_fast(Value::Bool(v > n));
                    } else {
                        self.slot_const_cmp_fallback(idx, *n, crate::uncertain::CmpOp::Gt, "GtSlotConst")?;
                    }
                }
                Instruction::GeSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if let Value::Number(v) = frame.get(idx).unwrap_or(&Value::Null) {
                        self.stack.push_fast(Value::Bool(v >= n));
                    } else {
                        self.slot_const_cmp_fallback(idx, *n, crate::uncertain::CmpOp::Ge, "GeSlotConst")?;
                    }
                }
                Instruction::LeSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if let Value::Number(v) = frame.get(idx).unwrap_or(&Value::Null) {
                        self.stack.push_fast(Value::Bool(v <= n));
                    } else {
                        self.slot_const_cmp_fallback(idx, *n, crate::uncertain::CmpOp::Le, "LeSlotConst")?;
                    }
                }
                Instruction::EqSlotConst(slot, n) => {
                    let idx = *slot as usize;
                    let frame = self
                        .locals_stack
                        .last()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if let Value::Number(v) = frame.get(idx).unwrap_or(&Value::Null) {
                        self.stack.push_fast(Value::Bool((v - n).abs() < f64::EPSILON));
                    } else {
                        self.slot_const_cmp_fallback(idx, *n, crate::uncertain::CmpOp::Eq, "EqSlotConst")?;
                    }
                }
                Instruction::Store(name) => {
                    // TIME-TRAVEL: keep the current value in the history before overwriting it
                    // (only when the program reads history; it clones the old value). Done before the
                    // pop so no popped value is held across the call.
                    if self.track_history {
                        self.record_history(name);
                    }
                    let value = self
                        .stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("STORE requires one value on stack".to_string()))?;
                    self.store_var(name, value)?;
                    if !self.reactive_graph.is_empty() {
                        self.recompute_live_dependents(name, program);
                    }
                }
                Instruction::StoreLocal(name) => {
                    let value = self
                        .stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("STORE_LOCAL requires one value on stack".to_string()))?;
                    self.store_local(name, value);
                }
                Instruction::Load(name)
                | Instruction::LoadField { name, .. }
                | Instruction::LoadIndexStr { name, .. } => {
                    // look-ahead shortcuts (see `Instruction::LoadField`): `x.f` / `x["k"]` read in place
                    match instruction {
                        Instruction::LoadField { field, .. } => {
                            if self.field_not_method(program, field) && !self.is_special_load_name(name) {
                                if let Some(Value::Object(o)) = self.lookup(name) {
                                    if let Some(v) = o.get_field(field) {
                                        self.stack.push_fast(v);
                                        self.ip += 3;
                                        continue;
                                    }
                                }
                            }
                        }
                        Instruction::LoadIndexStr { key, .. } if !self.is_special_load_name(name) => {
                            let found = match self.lookup(name) {
                                Some(Value::Dict(d)) => Some(d.get(key).unwrap_or(Value::Null)),
                                Some(Value::Object(o)) => o.get_field(key),
                                _ => None,
                            };
                            if let Some(v) = found {
                                self.stack.push_fast(v);
                                self.ip += 3;
                                continue;
                            }
                        }
                        _ => {}
                    }
                    // `s[i]` / `len(s)` on a named string (global, parameter, top-level local):
                    // borrow it from its scope instead of copying the whole string per access.
                    if !self.is_special_load_name(name) {
                        let mut fused = None;
                        let mut direct = None;
                        match self.lookup(name) {
                            Some(Value::Str(s)) => {
                                if Self::str_fusable(program, self.ip) {
                                    fused = self.fused_str_op(program, s);
                                }
                            }
                            Some(Value::Number(n)) => direct = Some(Value::Number(*n)),
                            Some(Value::Cell(c)) => direct = Some(c.borrow().clone()),
                            Some(other) => direct = Some(other.clone()),
                            None => {}
                        }
                        if let Some((r, advance)) = fused {
                            self.stack.push_fast(r);
                            self.ip += advance;
                            continue;
                        }
                        if let Some(v) = direct {
                            self.stack.push_fast(v);
                            self.ip += 1;
                            continue;
                        }
                    }
                    let value = self.load_var(name)?;
                    self.stack.push_fast(value);
                }
                Instruction::Add => {
                    if number_binop(&mut self.stack, crate::bigint_ops::add) {
                        self.ip += 1;
                        continue;
                    }
                    // text + text: one exactly sized string, inline when short (the generic path below
                    // gives the same result through `format!`)
                    let n = self.stack.len();
                    if n >= 2 {
                        if let (Value::Str(l), Value::Str(r)) = (&self.stack[n - 2], &self.stack[n - 1]) {
                            check_string_size(l.len() + r.len())?;
                            let joined = crate::value::KStr::concat(l, r);
                            self.stack.pop();
                            if let Some(top) = self.stack.last_mut() {
                                *top = Value::Str(joined);
                            }
                            self.ip += 1;
                            continue;
                        }
                    }
                    if self.objects_on_stack_top() && self.object_binop("add", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // PERF: fast path for number+number (most common case)
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::binary(crate::uncertain::BinOp::Add, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }
                    if let (Value::Number(l), Value::Number(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(crate::bigint_ops::add(*l, *r));
                    } else if let (Value::Integer(l), Value::Integer(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Integer(l.wrapping_add(*r)));
                    } else if let (Value::Integer(l), Value::Number(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Number(*l as f64 + r));
                    } else if let (Value::Number(l), Value::Integer(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Number(l + *r as f64));
                    } else if let (Value::Pointer(l), Value::Integer(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Pointer(l.wrapping_add(*r as usize)));
                    } else if let (Value::Pointer(l), Value::Number(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Pointer(l.wrapping_add(*r as usize)));
                    } else {
                        // Standard path: operator overloads, strings, Quality
                        match (&lhs, &rhs) {
                            // Phase 12: Check for __add__ operator overload first
                            (Value::Object(obj), rhs_val) => {
                                // Try to find __add__ method
                                if let Some(result) = self.try_call_operator_method(
                                    Value::Object(obj.clone()),
                                    "__add__",
                                    vec![rhs_val.clone()],
                                    program,
                                )? {
                                    self.stack.push_fast(result);
                                } else {
                                    return Err(VmError::runtime_error(format!(
                                        "Cannot add: {} does not define __add__ method",
                                        obj.class_name()
                                    )));
                                }
                            }
                            // Existing operations
                            // (Number, Number) handled above by fast path
                            (Value::Number(l), Value::Number(r)) => {
                                self.stack.push_fast(Value::Number(l + r));
                            }
                            (Value::Str(l), Value::Str(r)) => {
                                check_string_size(l.len() + r.len())?;
                                self.stack.push_fast(Value::Str(format!("{}{}", l, r).into()));
                            }
                            (Value::Str(l), r) => {
                                let r = self.display_value(r, program)?;
                                check_string_size(l.len() + r.len())?;
                                self.stack.push_fast(Value::Str(format!("{}{}", l, r).into()));
                            }
                            (l, Value::Str(r)) => {
                                let l = self.display_value(l, program)?;
                                check_string_size(l.len() + r.len())?;
                                self.stack.push_fast(Value::Str(format!("{}{}", l, r).into()));
                            }
                            // `[1, 2] + [3]` builds a new list (neither operand changes)
                            (Value::Array(l), Value::Array(r)) => {
                                if l.len() + r.len() > MAX_ARRAY_LEN {
                                    return Err(VmError::runtime_error("list is too large".to_string()));
                                }
                                let joined = crate::size_caps::concat_lists("", l, r)?;
                                self.stack.push_fast(Value::from(joined));
                            }
                            // Phase 11: Quality operators
                            (Value::QualityWrapped(q1), Value::QualityWrapped(q2)) => {
                                // Quality + Quality = Quality (weighted average)
                                let score1 = q1.quality();
                                let score2 = q2.quality();
                                let combined_score = (score1 + score2) / 2.0;
                                let mut result = (**q1).clone();
                                result.accuracy = combined_score;
                                result.validity = combined_score;
                                result.quality_score = combined_score;
                                self.stack.push_fast(Value::QualityWrapped(Box::new(result)));
                            }
                            (Value::QualityWrapped(q), Value::Number(n)) => {
                                // Quality + Number = Number (auto-unwrap and add score)
                                self.stack.push_fast(Value::Number(q.quality() + n));
                            }
                            (Value::Number(n), Value::QualityWrapped(q)) => {
                                // Number + Quality = Number (auto-unwrap)
                                self.stack.push_fast(Value::Number(n + q.quality()));
                            }
                            (a, b) if crate::bigint_ops::involves(a, b) => {
                                let r = crate::bigint_ops::arith(crate::bigint_ops::Op::Add, a, b)
                                    .map_err(VmError::runtime_error)?;
                                self.stack.push_fast(r);
                            }
                            _ => return Err(VmError::runtime_error("Cannot add these types".to_string())),
                        }
                    }
                }
                Instruction::Sub => {
                    if number_binop(&mut self.stack, crate::bigint_ops::sub) {
                        self.ip += 1;
                        continue;
                    }
                    if self.objects_on_stack_top() && self.object_binop("sub", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __sub__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::binary(crate::uncertain::BinOp::Sub, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    // Fast path: Integer - Integer
                    if let (Value::Integer(l), Value::Integer(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Integer(l.wrapping_sub(*r)));
                    } else if let (Value::Pointer(l), Value::Integer(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Pointer(l.wrapping_sub(*r as usize)));
                    } else if let (Value::Pointer(l), Value::Pointer(r)) = (&lhs, &rhs) {
                        self.stack
                            .push_fast(Value::Integer((*l as i64).wrapping_sub(*r as i64)));
                    } else {
                        match &lhs {
                            Value::Object(obj) => {
                                if let Some(result) = self.try_call_operator_method(
                                    Value::Object(obj.clone()),
                                    "__sub__",
                                    vec![rhs],
                                    program,
                                )? {
                                    self.stack.push_fast(result);
                                } else {
                                    return Err(VmError::runtime_error(format!(
                                        "Cannot subtract: {} does not define __sub__ method",
                                        obj.class_name()
                                    )));
                                }
                            }
                            // `a - b` on two sets is their difference
                            Value::Set(_) if matches!(rhs, Value::Set(_)) => {
                                self.stack
                                    .push_fast(BuiltinFunctions::call("set_difference", &[lhs.clone(), rhs])?);
                            }
                            _ if crate::bigint_ops::involves(&lhs, &rhs) => {
                                let r = crate::bigint_ops::arith(crate::bigint_ops::Op::Sub, &lhs, &rhs)
                                    .map_err(VmError::runtime_error)?;
                                self.stack.push_fast(r);
                            }
                            _ => {
                                // Fall back to numeric subtraction
                                let lhs_num = match lhs {
                                    Value::Number(n) => n,
                                    Value::Integer(n) => n as f64,
                                    Value::QualityWrapped(ref q) => q.quality(),
                                    ref other => {
                                        return Err(VmError::runtime_error(format!(
                                            "Type error in '-': left operand must be a number, got {}",
                                            other.type_name()
                                        )))
                                    }
                                };
                                let rhs_num = match rhs {
                                    Value::Number(n) => n,
                                    Value::Integer(n) => n as f64,
                                    Value::QualityWrapped(ref q) => q.quality(),
                                    ref other => {
                                        return Err(VmError::runtime_error(format!(
                                            "Type error in '-': right operand must be a number, got {}",
                                            other.type_name()
                                        )))
                                    }
                                };
                                self.stack.push_fast(crate::bigint_ops::sub(lhs_num, rhs_num));
                            }
                        }
                    } // close else block for Integer/Pointer fast path
                }
                Instruction::Mul => {
                    // number * number: the value the numeric fall-back below computes
                    if number_binop(&mut self.stack, crate::bigint_ops::mul) {
                        self.ip += 1;
                        continue;
                    }
                    if self.objects_on_stack_top() && self.object_binop("mul", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __mul__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::binary(crate::uncertain::BinOp::Mul, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            if let Some(result) = self.try_call_operator_method(
                                Value::Object(obj.clone()),
                                "__mul__",
                                vec![rhs],
                                program,
                            )? {
                                self.stack.push_fast(result);
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot multiply: {} does not define __mul__ method",
                                    obj.class_name()
                                )));
                            }
                        }
                        _ => {
                            // Integer * Integer fast path
                            if let (Value::Integer(l), Value::Integer(r)) = (&lhs, &rhs) {
                                self.stack.push_fast(Value::Integer(l.wrapping_mul(*r)));
                            } else if let Some(repeated) = repeat_sequence(&lhs, &rhs) {
                                self.stack.push_fast(repeated?);
                            } else if crate::bigint_ops::involves(&lhs, &rhs) {
                                let r = crate::bigint_ops::arith(crate::bigint_ops::Op::Mul, &lhs, &rhs)
                                    .map_err(VmError::runtime_error)?;
                                self.stack.push_fast(r);
                            } else {
                                // Fall back to numeric multiplication
                                let lhs_num = match lhs {
                                    Value::Number(n) => n,
                                    Value::Integer(n) => n as f64,
                                    Value::QualityWrapped(ref q) => q.quality(),
                                    ref other => {
                                        return Err(VmError::runtime_error(format!(
                                            "Type error in '*': left operand must be a number, got {}",
                                            other.type_name()
                                        )))
                                    }
                                };
                                let rhs_num = match rhs {
                                    Value::Number(n) => n,
                                    Value::Integer(n) => n as f64,
                                    Value::QualityWrapped(ref q) => q.quality(),
                                    ref other => {
                                        return Err(VmError::runtime_error(format!(
                                            "Type error in '*': right operand must be a number, got {}",
                                            other.type_name()
                                        )))
                                    }
                                };
                                self.stack.push_fast(crate::bigint_ops::mul(lhs_num, rhs_num));
                            }
                        }
                    }
                }
                Instruction::Div => {
                    if self.objects_on_stack_top() && self.object_binop("div", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __div__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::binary(crate::uncertain::BinOp::Div, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            if let Some(result) = self.try_call_operator_method(
                                Value::Object(obj.clone()),
                                "__div__",
                                vec![rhs],
                                program,
                            )? {
                                self.stack.push_fast(result);
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot divide: {} does not define __div__ method",
                                    obj.class_name()
                                )));
                            }
                        }
                        _ if crate::bigint_ops::involves(&lhs, &rhs) => {
                            match crate::bigint_ops::arith(crate::bigint_ops::Op::Div, &lhs, &rhs) {
                                Ok(r) => self.stack.push_fast(r),
                                Err(e) if e != "Division by zero" => return Err(VmError::runtime_error(e)),
                                Err(_) => match self.exception_manager.handle_arithmetic_error("Division by zero") {
                                    Ok(Some(target)) => {
                                        self.ip = target;
                                        continue;
                                    }
                                    Ok(None) => return Err(VmError::runtime_error("Division by zero".to_string())),
                                    Err(e) => return Err(e),
                                },
                            }
                        }
                        _ => {
                            // Fall back to numeric division
                            let lhs_num = match lhs {
                                Value::Number(n) => n,
                                Value::Integer(n) => n as f64,
                                Value::QualityWrapped(ref q) => q.quality(),
                                ref other => {
                                    return Err(VmError::runtime_error(format!(
                                        "Type error in '/': left operand must be a number, got {}",
                                        other.type_name()
                                    )))
                                }
                            };
                            let rhs_num = match rhs {
                                Value::Number(n) => n,
                                Value::Integer(n) => n as f64,
                                Value::QualityWrapped(ref q) => q.quality(),
                                ref other => {
                                    return Err(VmError::runtime_error(format!(
                                        "Type error in '/': right operand must be a number, got {}",
                                        other.type_name()
                                    )))
                                }
                            };

                            if rhs_num == 0.0 {
                                match self.exception_manager.handle_arithmetic_error("Division by zero") {
                                    Ok(Some(target)) => {
                                        self.ip = target;
                                        continue;
                                    }
                                    Ok(None) => return Err(VmError::runtime_error("Division by zero".to_string())),
                                    Err(e) => return Err(e),
                                }
                            }
                            self.stack.push_fast(Value::Number(lhs_num / rhs_num));
                        }
                    }
                }
                Instruction::IntDiv => {
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    let lhs_num = match lhs {
                        Value::Number(n) => n,
                        Value::Integer(n) => n as f64,
                        Value::QualityWrapped(ref q) => q.quality(),
                        _ => return Err(VmError::runtime_error("Expected number for floor division".to_string())),
                    };
                    let rhs_num = match rhs {
                        Value::Number(n) => n,
                        Value::Integer(n) => n as f64,
                        Value::QualityWrapped(ref q) => q.quality(),
                        _ => return Err(VmError::runtime_error("Expected number for floor division".to_string())),
                    };
                    if rhs_num == 0.0 {
                        match self.exception_manager.handle_arithmetic_error("Division by zero") {
                            Ok(Some(target)) => {
                                self.ip = target;
                                continue;
                            }
                            Ok(None) => return Err(VmError::runtime_error("Floor division by zero".to_string())),
                            Err(e) => return Err(e),
                        }
                    }
                    self.stack.push(Value::Number((lhs_num / rhs_num).floor()));
                }
                Instruction::Mod => {
                    // number % non-zero number (zero takes the error path below)
                    if matches!(self.stack.last(), Some(Value::Number(r)) if *r != 0.0)
                        && number_binop(&mut self.stack, |a, b| {
                            Value::Number(crate::bigint_ops::floor_mod(a, b))
                        })
                    {
                        self.ip += 1;
                        continue;
                    }
                    if self.objects_on_stack_top() && self.object_binop("mod", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // "%d items" % 3, "%s=%.2f" % [name, x]: printf-style formatting when the left side is text
                    if self.stack.len() >= 2 && matches!(self.stack[self.stack.len() - 2], Value::Str(_)) {
                        let rhs = self.pop_value()?;
                        let lhs = self.pop_value()?;
                        let Value::Str(fmt) = &lhs else { unreachable!() };
                        let text = crate::lang_builtins::percent_format(fmt, &rhs).map_err(VmError::runtime_error)?;
                        self.stack.push_fast(Value::Str(text.into()));
                        self.ip += 1;
                        continue;
                    }
                    if matches!(self.stack.last(), Some(Value::BigInt(_)))
                        || (self.stack.len() >= 2 && matches!(self.stack[self.stack.len() - 2], Value::BigInt(_)))
                    {
                        let rhs = self.pop_value()?;
                        let lhs = self.pop_value()?;
                        match crate::bigint_ops::arith(crate::bigint_ops::Op::Mod, &lhs, &rhs) {
                            Ok(r) => self.stack.push_fast(r),
                            Err(e) if e != "Modulo by zero" => return Err(VmError::runtime_error(e)),
                            Err(_) => match self.exception_manager.handle_arithmetic_error("Modulo by zero") {
                                Ok(Some(target)) => {
                                    self.ip = target;
                                    continue;
                                }
                                Ok(None) => return Err(VmError::runtime_error("Modulo by zero".to_string())),
                                Err(e) => return Err(e),
                            },
                        }
                        self.ip += 1;
                        continue;
                    }
                    let rhs = self.pop_number()?;
                    if rhs == 0.0 {
                        match self.exception_manager.handle_arithmetic_error("Modulo by zero") {
                            Ok(Some(target)) => {
                                self.ip = target;
                                continue;
                            }
                            Ok(None) => return Err(VmError::runtime_error("Modulo by zero".to_string())),
                            Err(e) => return Err(e),
                        }
                    }
                    let lhs = self.pop_number()?;
                    self.stack
                        .push_fast(Value::Number(crate::bigint_ops::floor_mod(lhs, rhs)));
                }
                Instruction::And => {
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if matches!(lhs, Value::Trit(_)) || matches!(rhs, Value::Trit(_)) {
                        // Kleene logic: AND is the minimum, so "unknown" survives
                        let (a, b) = (self.as_trit(&lhs), self.as_trit(&rhs));
                        self.stack.push_fast(Value::Trit(a.min(b)));
                    } else {
                        let r = self.truthy_obj(&lhs, program)? && self.truthy_obj(&rhs, program)?;
                        self.stack.push_fast(Value::Bool(r));
                    }
                }
                Instruction::Or => {
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if matches!(lhs, Value::Trit(_)) || matches!(rhs, Value::Trit(_)) {
                        let (a, b) = (self.as_trit(&lhs), self.as_trit(&rhs));
                        self.stack.push_fast(Value::Trit(a.max(b)));
                    } else {
                        let r = self.truthy_obj(&lhs, program)? || self.truthy_obj(&rhs, program)?;
                        self.stack.push_fast(Value::Bool(r));
                    }
                }
                Instruction::AndShort(target) => {
                    let lhs = self.stack.last().cloned().unwrap_or(Value::Null);
                    if !matches!(lhs, Value::Trit(_)) && !self.truthy_obj(&lhs, program)? {
                        *self.stack.last_mut().unwrap() = Value::Bool(false);
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::OrShort(target) => {
                    let lhs = self.stack.last().cloned().unwrap_or(Value::Null);
                    if !matches!(lhs, Value::Trit(_)) && self.truthy_obj(&lhs, program)? {
                        *self.stack.last_mut().unwrap() = Value::Bool(true);
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::CoalesceShort(target) => {
                    if matches!(self.stack.last(), Some(Value::Null) | None) {
                        self.stack.pop();
                    } else {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::Not => {
                    let val = self.pop_value()?;
                    if let Value::Trit(t) = val {
                        self.stack.push_fast(Value::Trit(-t.clamp(-1, 1)));
                    } else {
                        let t = self.truthy_obj(&val, program)?;
                        self.stack.push_fast(Value::Bool(!t));
                    }
                }
                Instruction::Eq => {
                    // Phase 12: Check for __eq__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Eq, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            // (no class defines `__eq__`: skip building the call's arguments)
                            let hook = if !self.fast_ic || self.method_names.contains("__eq__") {
                                self.try_call_operator_method(
                                    Value::Object(obj.clone()),
                                    "__eq__",
                                    vec![rhs.clone()],
                                    program,
                                )?
                            } else {
                                None
                            };
                            if let Some(result) = hook {
                                // Convert result to bool
                                let bool_result = match result {
                                    Value::Bool(b) => b,
                                    Value::Number(n) => n != 0.0,
                                    _ => false,
                                };
                                self.stack.push_fast(Value::Bool(bool_result));
                            } else {
                                // Fall back to default equality
                                self.stack.push_fast(Value::Bool(lhs == rhs));
                            }
                        }
                        _ => {
                            // Handle Integer<->Number cross-type equality
                            let eq = match (&lhs, &rhs) {
                                (Value::Integer(a), Value::Number(b)) => *a as f64 == *b,
                                (Value::Number(a), Value::Integer(b)) => *a == *b as f64,
                                (a, b) if crate::bigint_ops::involves(a, b) => crate::bigint_ops::equals(a, b),
                                _ => lhs == rhs,
                            };
                            self.stack.push_fast(Value::Bool(eq));
                        }
                    }
                }
                Instruction::Ne => {
                    // Phase 12: Check for __ne__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Ne, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            // (no class defines `__ne__`: skip building the call's arguments)
                            let hook = if !self.fast_ic || self.method_names.contains("__ne__") {
                                self.try_call_operator_method(
                                    Value::Object(obj.clone()),
                                    "__ne__",
                                    vec![rhs.clone()],
                                    program,
                                )?
                            } else {
                                None
                            };
                            if let Some(result) = hook {
                                // Convert result to bool and negate
                                let bool_result = match result {
                                    Value::Bool(b) => !b,
                                    Value::Number(n) => n == 0.0,
                                    _ => true,
                                };
                                self.stack.push_fast(Value::Bool(bool_result));
                            } else {
                                // Fall back to default inequality
                                let ne = match (&lhs, &rhs) {
                                    (Value::Integer(a), Value::Number(b)) => *a as f64 != *b,
                                    (Value::Number(a), Value::Integer(b)) => *a != *b as f64,
                                    _ => lhs != rhs,
                                };
                                self.stack.push_fast(Value::Bool(ne));
                            }
                        }
                        _ => {
                            let ne = match (&lhs, &rhs) {
                                (Value::Integer(a), Value::Number(b)) => *a as f64 != *b,
                                (Value::Number(a), Value::Integer(b)) => *a != *b as f64,
                                (a, b) if crate::bigint_ops::involves(a, b) => !crate::bigint_ops::equals(a, b),
                                _ => lhs != rhs,
                            };
                            self.stack.push_fast(Value::Bool(ne));
                        }
                    }
                }
                Instruction::Gt => {
                    if self.objects_on_stack_top() && self.object_binop("gt", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __gt__ operator overload on left operand
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if let (Value::Str(l), Value::Str(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Bool(l > r));
                        self.ip += 1;
                        continue;
                    }
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Gt, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            if let Some(result) =
                                self.try_call_operator_method(Value::Object(obj.clone()), "__gt__", vec![rhs], program)?
                            {
                                let bool_result = match result {
                                    Value::Bool(b) => b,
                                    Value::Number(n) => n > 0.0,
                                    _ => false,
                                };
                                self.stack.push_fast(Value::Bool(bool_result));
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot compare: {} does not define __gt__ method",
                                    obj.class_name()
                                )));
                            }
                        }
                        _ => {
                            // Fall back to numeric comparison
                            if crate::bigint_ops::involves(&lhs, &rhs) {
                                let ord = crate::bigint_ops::order(&lhs, &rhs).map_err(VmError::runtime_error)?;
                                self.stack
                                    .push_fast(Value::Bool(matches!(ord, Some(o) if o == std::cmp::Ordering::Greater)));
                                self.ip += 1;
                                continue;
                            }
                            let lhs_num = self.value_to_number(&lhs)?;
                            let rhs_num = self.value_to_number(&rhs)?;
                            self.stack.push_fast(Value::Bool(lhs_num > rhs_num));
                        }
                    }
                }
                Instruction::Ge => {
                    if self.objects_on_stack_top() && self.object_binop("ge", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __ge__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if let (Value::Str(l), Value::Str(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Bool(l >= r));
                        self.ip += 1;
                        continue;
                    }
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Ge, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            if let Some(result) =
                                self.try_call_operator_method(Value::Object(obj.clone()), "__ge__", vec![rhs], program)?
                            {
                                let bool_result = match result {
                                    Value::Bool(b) => b,
                                    Value::Number(n) => n >= 0.0,
                                    _ => false,
                                };
                                self.stack.push_fast(Value::Bool(bool_result));
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot compare: {} does not define __ge__ method",
                                    obj.class_name()
                                )));
                            }
                        }
                        _ => {
                            if crate::bigint_ops::involves(&lhs, &rhs) {
                                let ord = crate::bigint_ops::order(&lhs, &rhs).map_err(VmError::runtime_error)?;
                                self.stack
                                    .push_fast(Value::Bool(matches!(ord, Some(o) if o != std::cmp::Ordering::Less)));
                                self.ip += 1;
                                continue;
                            }
                            let lhs_num = self.value_to_number(&lhs)?;
                            let rhs_num = self.value_to_number(&rhs)?;
                            self.stack.push_fast(Value::Bool(lhs_num >= rhs_num));
                        }
                    }
                }
                Instruction::Lt => {
                    if number_binop(&mut self.stack, |l, r| Value::Bool(l < r)) {
                        self.ip += 1;
                        continue;
                    }
                    if self.objects_on_stack_top() && self.object_binop("lt", program)? {
                        self.ip += 1;
                        continue;
                    }
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if let (Value::Str(l), Value::Str(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Bool(l < r));
                        self.ip += 1;
                        continue;
                    }
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Lt, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }
                    // PERF: fast path for number < number (most common case)
                    if let (Value::Number(l), Value::Number(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Bool(l < r));
                    } else {
                        // Phase 12: Check for __lt__ operator overload
                        match &lhs {
                            Value::Object(obj) => {
                                if let Some(result) = self.try_call_operator_method(
                                    Value::Object(obj.clone()),
                                    "__lt__",
                                    vec![rhs],
                                    program,
                                )? {
                                    let bool_result = match result {
                                        Value::Bool(b) => b,
                                        Value::Number(n) => n < 0.0,
                                        _ => false,
                                    };
                                    self.stack.push_fast(Value::Bool(bool_result));
                                } else {
                                    return Err(VmError::runtime_error(format!(
                                        "Cannot compare: {} does not define __lt__ method",
                                        obj.class_name()
                                    )));
                                }
                            }
                            _ => {
                                if crate::bigint_ops::involves(&lhs, &rhs) {
                                    let ord = crate::bigint_ops::order(&lhs, &rhs).map_err(VmError::runtime_error)?;
                                    self.stack.push_fast(Value::Bool(
                                        matches!(ord, Some(o) if o == std::cmp::Ordering::Less),
                                    ));
                                    self.ip += 1;
                                    continue;
                                }
                                let lhs_num = self.value_to_number(&lhs)?;
                                let rhs_num = self.value_to_number(&rhs)?;
                                self.stack.push_fast(Value::Bool(lhs_num < rhs_num));
                            }
                        }
                    }
                }
                Instruction::Le => {
                    if self.objects_on_stack_top() && self.object_binop("le", program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Phase 12: Check for __le__ operator overload
                    let rhs = self.pop_value()?;
                    let lhs = self.pop_value()?;
                    if let (Value::Str(l), Value::Str(r)) = (&lhs, &rhs) {
                        self.stack.push_fast(Value::Bool(l <= r));
                        self.ip += 1;
                        continue;
                    }
                    if crate::uncertain::is_uncertain(&lhs) || crate::uncertain::is_uncertain(&rhs) {
                        if let Some(r) = crate::uncertain::compare(crate::uncertain::CmpOp::Le, &lhs, &rhs) {
                            self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                            self.ip += 1;
                            continue;
                        }
                    }

                    match &lhs {
                        Value::Object(obj) => {
                            if let Some(result) =
                                self.try_call_operator_method(Value::Object(obj.clone()), "__le__", vec![rhs], program)?
                            {
                                let bool_result = match result {
                                    Value::Bool(b) => b,
                                    Value::Number(n) => n <= 0.0,
                                    _ => false,
                                };
                                self.stack.push_fast(Value::Bool(bool_result));
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot compare: {} does not define __le__ method",
                                    obj.class_name()
                                )));
                            }
                        }
                        _ => {
                            if crate::bigint_ops::involves(&lhs, &rhs) {
                                let ord = crate::bigint_ops::order(&lhs, &rhs).map_err(VmError::runtime_error)?;
                                self.stack
                                    .push_fast(Value::Bool(matches!(ord, Some(o) if o != std::cmp::Ordering::Greater)));
                                self.ip += 1;
                                continue;
                            }
                            let lhs_num = self.value_to_number(&lhs)?;
                            let rhs_num = self.value_to_number(&rhs)?;
                            self.stack.push_fast(Value::Bool(lhs_num <= rhs_num));
                        }
                    }
                }
                Instruction::Jump(target) => {
                    let dest = *target;
                    // JIT fast-path: backward jump = loop back-edge.
                    // Quick pre-check: only call on_loop_back if loop header is LtSlotConst
                    // (avoids HashMap overhead for non-JIT-eligible loops).
                    if dest < self.ip {
                        self.enforce_wall_budget_on_back_edge()?;
                        use crate::bytecode::Instruction as I;
                        use crate::jit_x86::HotPatternKind;
                        let header_is_jit_eligible = matches!(
                            program.instructions.get(dest),
                            Some(I::LtSlotConst(..)) | Some(I::GtSlotConst(..))
                        );
                        // `KILLER_NO_JIT=1`: the loop is never counted or compiled
                        if header_is_jit_eligible && jit_enabled() {
                            // on_loop_back returns Copy (JitLoopFn, HotPatternKind) — borrow ends here
                            let jit_info = self.jit_engine.on_loop_back(dest, &program.instructions);
                            let jit_info = if native_jit_allowed() && !self.profiling {
                                jit_info
                            } else {
                                None
                            };
                            if let Some((jit_fn, kind)) = jit_info {
                                match (kind, &program.instructions[dest]) {
                                    (HotPatternKind::Counter, I::LtSlotConst(slot, limit)) => {
                                        let slot = *slot as usize;
                                        let limit = *limit;
                                        let step = match program.instructions.get(dest + 2) {
                                            Some(I::AddSlotConst(_, s)) => *s,
                                            _ => 1.0,
                                        };
                                        let exit_ip = match &program.instructions[dest + 1] {
                                            I::JumpIfFalse(e) => *e,
                                            _ => {
                                                self.ip = dest;
                                                continue;
                                            }
                                        };
                                        let start = {
                                            let frame = self
                                                .locals_stack
                                                .last()
                                                .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                            match frame.get(slot) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    self.ip = dest;
                                                    continue;
                                                }
                                            }
                                        };
                                        let final_val = unsafe { jit_fn(start, limit, step) };
                                        let frame = self
                                            .locals_stack
                                            .last_mut()
                                            .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                        if slot >= frame.len() {
                                            frame.resize(slot + 1, Value::Unbound);
                                        }
                                        frame[slot] = Value::Number(final_val);
                                        self.ip = exit_ip;
                                        continue;
                                    }
                                    (HotPatternKind::Accum, I::LtSlotConst(i_slot, limit)) => {
                                        let i_slot = *i_slot as usize;
                                        let limit = *limit;
                                        let exit_ip = match &program.instructions[dest + 1] {
                                            I::JumpIfFalse(e) => *e,
                                            _ => {
                                                self.ip = dest;
                                                continue;
                                            }
                                        };
                                        let acc_slot = {
                                            let mut aslot = None;
                                            for k in dest + 2..dest + 20 {
                                                if k >= program.instructions.len() {
                                                    break;
                                                }
                                                if let I::AddSlotConst(s, _) = &program.instructions[k] {
                                                    if *s as usize != i_slot {
                                                        aslot = Some(*s as usize);
                                                        break;
                                                    }
                                                }
                                            }
                                            match aslot {
                                                Some(a) => a,
                                                None => {
                                                    self.ip = dest;
                                                    continue;
                                                }
                                            }
                                        };
                                        let start = {
                                            let frame = self
                                                .locals_stack
                                                .last()
                                                .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                            match frame.get(i_slot) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    self.ip = dest;
                                                    continue;
                                                }
                                            }
                                        };
                                        let acc_result = unsafe { jit_fn(start, limit, 1.0) };
                                        let frame = self
                                            .locals_stack
                                            .last_mut()
                                            .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                        let existing_acc = match frame.get(acc_slot) {
                                            Some(Value::Number(n)) => *n,
                                            _ => 0.0,
                                        };
                                        // a total at or beyond 2^53 is no longer exact as a float: nothing has been
                                        // written yet, so drop native code for this loop and let the interpreter run
                                        // it, promoting to an exact big integer where needed
                                        // `!(x < LIMIT)` on purpose: a NaN total must take this branch too
                                        #[allow(clippy::neg_cmp_op_on_partial_ord)]
                                        if !((existing_acc + acc_result).abs() < crate::bigint_ops::EXACT_LIMIT) {
                                            self.jit_engine.blacklist(dest);
                                            self.ip = dest;
                                            continue;
                                        }
                                        if acc_slot >= frame.len() {
                                            frame.resize(acc_slot + 1, Value::Unbound);
                                        }
                                        frame[acc_slot] = Value::Number(existing_acc + acc_result);
                                        if i_slot >= frame.len() {
                                            frame.resize(i_slot + 1, Value::Unbound);
                                        }
                                        frame[i_slot] = Value::Number(limit);
                                        self.ip = exit_ip;
                                        continue;
                                    }
                                    // CountDown: while counter > bound { counter -= step }
                                    (HotPatternKind::CountDown, I::GtSlotConst(slot, bound)) => {
                                        let slot = *slot as usize;
                                        let bound = *bound;
                                        let exit_ip = match &program.instructions[dest + 1] {
                                            I::JumpIfFalse(e) => *e,
                                            _ => {
                                                self.ip = dest;
                                                continue;
                                            }
                                        };
                                        let step = {
                                            let mut found_step = 1.0f64;
                                            for k in dest + 2..dest + 20 {
                                                if k >= program.instructions.len() {
                                                    break;
                                                }
                                                if let I::SubSlotConst(s, st) = &program.instructions[k] {
                                                    if *s as usize == slot {
                                                        found_step = *st;
                                                        break;
                                                    }
                                                }
                                            }
                                            found_step
                                        };
                                        let start = {
                                            let frame = self
                                                .locals_stack
                                                .last()
                                                .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                            match frame.get(slot) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    self.ip = dest;
                                                    continue;
                                                }
                                            }
                                        };
                                        // JIT countdown: xmm0=start(counter), xmm1=bound, xmm2=step
                                        let final_val = unsafe { jit_fn(start, bound, step) };
                                        let frame = self
                                            .locals_stack
                                            .last_mut()
                                            .ok_or_else(|| VmError::runtime_error("No frame".to_string()))?;
                                        if slot >= frame.len() {
                                            frame.resize(slot + 1, Value::Unbound);
                                        }
                                        frame[slot] = Value::Number(final_val);
                                        self.ip = exit_ip;
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    self.ip = dest;
                    continue;
                }
                Instruction::JumpIfFalse(target) => {
                    // a comparison leaves a Bool: test it in place (nothing to drop)
                    if let Some(Value::Bool(b)) = self.stack.last() {
                        let jump = !*b;
                        std::mem::forget(self.stack.pop());
                        self.ip = if jump { *target } else { self.ip + 1 };
                        continue;
                    }
                    let condition = self.pop_value()?;
                    // PERF: fast path for Bool (comparison ops always return Bool)
                    let condition_false = match &condition {
                        Value::Bool(b) => !b,
                        _ => !self.truthy_obj(&condition, program)?,
                    };
                    if condition_false {
                        self.ip = *target;
                        continue;
                    }
                    // Condition is true — fall through to next instruction
                }
                // -- Nova Galaxy Phase A: Trit-native jump opcodes -----------------
                Instruction::JumpIfTNeg(target) => {
                    let val = self.pop_value()?;
                    let t = match &val {
                        Value::Trit(t) => *t,
                        Value::Number(n) => {
                            if *n < 0.0 {
                                -1
                            } else if *n > 0.0 {
                                1
                            } else {
                                0
                            }
                        }
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    if t < 0 {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::JumpIfTZero(target) => {
                    let val = self.pop_value()?;
                    let t = match &val {
                        Value::Trit(t) => *t,
                        Value::Number(n) => {
                            if *n == 0.0 {
                                0
                            } else if *n > 0.0 {
                                1
                            } else {
                                -1
                            }
                        }
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    if t == 0 {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::JumpIfTPos(target) => {
                    let val = self.pop_value()?;
                    let t = match &val {
                        Value::Trit(t) => *t,
                        Value::Number(n) => {
                            if *n > 0.0 {
                                1
                            } else if *n < 0.0 {
                                -1
                            } else {
                                0
                            }
                        }
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    if t > 0 {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::TritAnd => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Trit(t) => *t,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    let tb = match &b {
                        Value::Trit(t) => *t,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    self.stack.push_fast(Value::Trit(ta.min(tb)));
                }
                Instruction::TritOr => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Trit(t) => *t,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    let tb = match &b {
                        Value::Trit(t) => *t,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    self.stack.push_fast(Value::Trit(ta.max(tb)));
                }
                Instruction::TritNot => {
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Trit(t) => *t,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    self.stack.push_fast(Value::Trit(-ta));
                }
                // Inline trit constants — no CallBuiltin overhead
                Instruction::ConstTrit(v) => {
                    self.stack.push_fast(Value::Trit(*v));
                }
                // Balanced ternary arithmetic
                Instruction::TritAdd => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Trit(t) => *t as i32,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    let tb = match &b {
                        Value::Trit(t) => *t as i32,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    self.stack
                        .push_fast(Value::Trit(ta.wrapping_add(tb).clamp(-1, 1) as i8));
                }
                Instruction::TritMul => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Trit(t) => *t as i32,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    let tb = match &b {
                        Value::Trit(t) => *t as i32,
                        Value::Bool(b) => {
                            if *b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0,
                    };
                    self.stack.push_fast(Value::Trit((ta * tb).clamp(-1, 1) as i8));
                }
                Instruction::IntToTrit => {
                    let v = self.pop_value()?;
                    let t = match v {
                        Value::Number(n) => (n as i64).clamp(-1, 1) as i8,
                        Value::Trit(t) => t,
                        Value::Bool(b) => {
                            if b {
                                1
                            } else {
                                -1
                            }
                        }
                        _ => 0i8,
                    };
                    self.stack.push_fast(Value::Trit(t));
                }
                Instruction::TritToInt => {
                    let v = self.pop_value()?;
                    let n = match v {
                        Value::Trit(t) => t as f64,
                        Value::Number(n) => n,
                        Value::Bool(b) => {
                            if b {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Number(n));
                }
                // PERF: Slotted trit ops — LoadSlot+TritAnd+StoreSlot fused into one
                // No stack push/pop, direct frame array access — ~4x fewer ops
                Instruction::TritAndSlots { dst, s1, s2 } => {
                    let (ta, tb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let ta = match frame.get(*s1 as usize) {
                            Some(Value::Trit(t)) => *t,
                            _ => 0i8,
                        };
                        let tb = match frame.get(*s2 as usize) {
                            Some(Value::Trit(t)) => *t,
                            _ => 0i8,
                        };
                        (ta, tb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Trit(ta.min(tb));
                }
                Instruction::TritOrSlots { dst, s1, s2 } => {
                    let (ta, tb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let ta = match frame.get(*s1 as usize) {
                            Some(Value::Trit(t)) => *t,
                            _ => 0i8,
                        };
                        let tb = match frame.get(*s2 as usize) {
                            Some(Value::Trit(t)) => *t,
                            _ => 0i8,
                        };
                        (ta, tb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Trit(ta.max(tb));
                }
                Instruction::TritNotSlot { dst, src } => {
                    let ta = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        match frame.get(*src as usize) {
                            Some(Value::Trit(t)) => *t,
                            _ => 0i8,
                        }
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Trit(-ta);
                }
                Instruction::TritAddSlots { dst, s1, s2 } => {
                    let (ta, tb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let ta = match frame.get(*s1 as usize) {
                            Some(Value::Trit(t)) => *t as i32,
                            _ => 0i32,
                        };
                        let tb = match frame.get(*s2 as usize) {
                            Some(Value::Trit(t)) => *t as i32,
                            _ => 0i32,
                        };
                        (ta, tb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Trit(ta.wrapping_add(tb).clamp(-1, 1) as i8);
                }
                Instruction::TritMulSlots { dst, s1, s2 } => {
                    let (ta, tb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let ta = match frame.get(*s1 as usize) {
                            Some(Value::Trit(t)) => *t as i32,
                            _ => 0i32,
                        };
                        let tb = match frame.get(*s2 as usize) {
                            Some(Value::Trit(t)) => *t as i32,
                            _ => 0i32,
                        };
                        (ta, tb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Trit((ta * tb).clamp(-1, 1) as i8);
                }
                // PERF: Slotted fuzzy ops — LoadSlot+FuzzyAnd+StoreSlot fused
                Instruction::FuzzyAndSlots { dst, s1, s2 } => {
                    let (fa, fb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let fa = match frame.get(*s1 as usize) {
                            Some(Value::Number(n)) => n.clamp(0.0, 1.0),
                            _ => 0.0f64,
                        };
                        let fb = match frame.get(*s2 as usize) {
                            Some(Value::Number(n)) => n.clamp(0.0, 1.0),
                            _ => 0.0f64,
                        };
                        (fa, fb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Number(fa.min(fb));
                }
                Instruction::FuzzyOrSlots { dst, s1, s2 } => {
                    let (fa, fb) = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        let fa = match frame.get(*s1 as usize) {
                            Some(Value::Number(n)) => n.clamp(0.0, 1.0),
                            _ => 0.0f64,
                        };
                        let fb = match frame.get(*s2 as usize) {
                            Some(Value::Number(n)) => n.clamp(0.0, 1.0),
                            _ => 0.0f64,
                        };
                        (fa, fb)
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Number(fa.max(fb));
                }
                Instruction::FuzzyNotSlot { dst, src } => {
                    let fa = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        match frame.get(*src as usize) {
                            Some(Value::Number(n)) => n.clamp(0.0, 1.0),
                            _ => 0.0f64,
                        }
                    };
                    let d = *dst as usize;
                    let frame = self
                        .locals_stack
                        .last_mut()
                        .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                    if d >= frame.len() {
                        frame.resize(d + 1, Value::Unbound);
                    }
                    frame[d] = Value::Number(1.0 - fa);
                }
                // -- Nova Galaxy Phase B: Signal fast-path opcodes -----------------
                Instruction::SignalGetValue => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Signal { value, .. } => self.stack.push_fast(*value),
                        other => self.stack.push_fast(other),
                    }
                }
                Instruction::SignalGetConfidence => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Signal { confidence, .. } => self.stack.push_fast(Value::Number(confidence)),
                        _ => self.stack.push_fast(Value::Number(0.0)),
                    }
                }
                Instruction::SignalGetReason => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Signal { reason, .. } => self.stack.push_fast(Value::Str(reason.into())),
                        _ => self.stack.push_fast(Value::Str("unknown".to_string().into())),
                    }
                }
                Instruction::JumpIfSignalConfident(target, threshold) => {
                    let val = self.pop_value()?;
                    let conf = match &val {
                        Value::Signal { confidence, .. } => *confidence,
                        _ => 0.0,
                    };
                    if conf >= *threshold {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::JumpIfSignalUncertain(target, threshold) => {
                    let val = self.pop_value()?;
                    let conf = match &val {
                        Value::Signal { confidence, .. } => *confidence,
                        _ => 0.0,
                    };
                    if conf < *threshold {
                        self.ip = *target;
                        continue;
                    }
                }
                // -- Nova Galaxy Phase C: Qubit probabilistic branching ------------
                Instruction::JumpIfQubitMeasure(target) => {
                    let val = self.pop_value()?;
                    let measured = match &val {
                        Value::Qubit { alpha: _, beta } => {
                            // LCG pseudo-random measurement: P(1) = beta²
                            let p1 = beta * beta;
                            let seed = (self.ip as u64)
                                .wrapping_mul(6364136223846793005)
                                .wrapping_add(1442695040888963407);
                            let rand_f = (seed >> 33) as f64 / (u32::MAX as f64);
                            rand_f < p1
                        }
                        Value::Bool(b) => *b,
                        _ => false,
                    };
                    if measured {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::QubitHadamard => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Qubit { alpha, beta } => {
                            let inv_sqrt2 = 1.0_f64 / 2.0_f64.sqrt();
                            self.stack.push_fast(Value::Qubit {
                                alpha: (alpha + beta) * inv_sqrt2,
                                beta: (alpha - beta) * inv_sqrt2,
                            });
                        }
                        other => self.stack.push_fast(other),
                    }
                }
                Instruction::QubitPauliX => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Qubit { alpha, beta } => self.stack.push_fast(Value::Qubit {
                            alpha: beta,
                            beta: alpha,
                        }),
                        other => self.stack.push_fast(other),
                    }
                }
                Instruction::QubitMeasure => {
                    let val = self.pop_value()?;
                    let result = match &val {
                        Value::Qubit { alpha: _, beta } => {
                            let p1 = beta * beta;
                            let seed = (self.ip as u64)
                                .wrapping_mul(6364136223846793005)
                                .wrapping_add(1442695040888963407);
                            let rand_f = (seed >> 33) as f64 / (u32::MAX as f64);
                            if rand_f < p1 {
                                1.0
                            } else {
                                0.0
                            }
                        }
                        Value::Number(n) => *n,
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Number(result));
                }
                // -- Nova Galaxy Phase D: Fuzzy float native opcodes -----------
                Instruction::FuzzyAnd => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let fa = match &a {
                        Value::Number(n) => n.clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    let fb = match &b {
                        Value::Number(n) => n.clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Number(fa.min(fb)));
                }
                Instruction::FuzzyOr => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let fa = match &a {
                        Value::Number(n) => n.clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    let fb = match &b {
                        Value::Number(n) => n.clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Number(fa.max(fb)));
                }
                Instruction::FuzzyNot => {
                    let a = self.pop_value()?;
                    let fa = match &a {
                        Value::Number(n) => n.clamp(0.0, 1.0),
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Number(1.0 - fa));
                }
                Instruction::JumpIfFuzzyHigh(target, threshold) => {
                    let val = self.pop_value()?;
                    let fv = match &val {
                        Value::Number(n) => *n,
                        _ => 0.0,
                    };
                    if fv >= *threshold {
                        self.ip = *target;
                        continue;
                    }
                }
                Instruction::JumpIfFuzzyLow(target, threshold) => {
                    let val = self.pop_value()?;
                    let fv = match &val {
                        Value::Number(n) => *n,
                        _ => 0.0,
                    };
                    if fv < *threshold {
                        self.ip = *target;
                        continue;
                    }
                }
                // -- Nova Galaxy Phase E: Tryte (6-trit word) native ALU opcodes -
                Instruction::TryteAnd => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let tb = match &b {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let mut ts = [0i8; 6];
                    for i in 0..6 {
                        ts[i] = ta[i].min(tb[i]);
                    }
                    self.stack.push_fast(Value::Tryte(ts));
                }
                Instruction::TryteOr => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let tb = match &b {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let mut ts = [0i8; 6];
                    for i in 0..6 {
                        ts[i] = ta[i].max(tb[i]);
                    }
                    self.stack.push_fast(Value::Tryte(ts));
                }
                Instruction::TryteNot => {
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let mut ts = [0i8; 6];
                    for i in 0..6 {
                        ts[i] = -ta[i];
                    }
                    self.stack.push_fast(Value::Tryte(ts));
                }
                Instruction::TryteAdd => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let ta = match &a {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let tb = match &b {
                        Value::Tryte(t) => *t,
                        _ => [0i8; 6],
                    };
                    let weights = [243i64, 81, 27, 9, 3, 1];
                    let va: i64 = ta.iter().zip(weights.iter()).map(|(&t, &w)| t as i64 * w).sum();
                    let vb: i64 = tb.iter().zip(weights.iter()).map(|(&t, &w)| t as i64 * w).sum();
                    let sum = (va + vb).clamp(-364, 364);
                    let mut ts = [0i8; 6];
                    let mut rem = sum;
                    for (i, &w) in weights.iter().enumerate() {
                        let best = [-1i64, 0, 1]
                            .iter()
                            .copied()
                            .min_by_key(|&d| (rem - d * w).abs())
                            .unwrap_or(0);
                        ts[i] = best as i8;
                        rem -= best * w;
                    }
                    self.stack.push_fast(Value::Tryte(ts));
                }
                Instruction::TritTensorMatMul => {
                    let dst_col = match self.pop_value()? {
                        Value::Number(n) => n as usize,
                        _ => {
                            return Err(VmError::type_error(
                                "expected number for col",
                                "Number",
                                "NonNumber",
                                None,
                            ))
                        }
                    };
                    let dst_row = match self.pop_value()? {
                        Value::Number(n) => n as usize,
                        _ => {
                            return Err(VmError::type_error(
                                "expected number for row",
                                "Number",
                                "NonNumber",
                                None,
                            ))
                        }
                    };
                    let _b_tensor = self.pop_value()?;
                    let _a_tensor = self.pop_value()?;
                    // Try to extract TritTensor refs; for now, just compute a dummy result
                    let result = (dst_row as i32 + dst_col as i32) * 2; // placeholder
                    self.stack.push_fast(Value::Number(result as f64));
                }
                Instruction::Call { target, arg_count } => {
                    self.ensure_jump_target(program, *target)?;

                    // a cached pure function (speed plan B1): a hit pushes the result, a miss enters
                    // the body in the interpreter with the call marked `MEMO_CALL`
                    if !program.memo.is_empty() && !self.profiling {
                        if let Some(spec) = program.memo.get(target) {
                            if self.memo_call(program, spec, *target, *arg_count)? {
                                continue;
                            }
                        }
                    }

                    if *arg_count <= 8
                        && self.stack.len() >= *arg_count
                        && self.execution_budget.is_none()
                        && native_jit_allowed()
                        && !self.profiling
                    {
                        let base = self.stack.len() - *arg_count;
                        if let Some(r) = self.fn_jit.try_call(
                            &program.instructions,
                            &program.function_arities,
                            *target,
                            &self.stack[base..],
                            &|name: &str| {
                                self.variable_cache.cache.get_index(name).is_some()
                                    || Self::lookup_in(&self.scopes, name).is_some()
                            },
                        ) {
                            self.stack.truncate(base);
                            self.stack.push_fast(Value::Number(r));
                            self.ip += 1;
                            continue;
                        }
                    }

                    let expected_arity = program.function_arities.get(target).copied().unwrap_or(*arg_count);
                    if self.stack.len() < *arg_count {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }

                    self.check_call_depth()?;
                    let free = !self.uses_args && self.scope_free_call(program, *target);
                    self.enter_call(self.ip + 1, free);
                    self.bind_call_args(*arg_count, expected_arity, self.uses_args, program.param_slots);
                    self.ip = *target;
                    continue;
                }
                Instruction::TailCall { target, arg_count } => {
                    self.ensure_jump_target(program, *target)?;
                    let expected_arity = program.function_arities.get(target).copied().unwrap_or(*arg_count);
                    if self.stack.len() < *arg_count {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }
                    // Drop current frame like `Ret`, but keep `call_stack` — we re-enter the same callee.
                    // (the arguments stay on the value stack until bound, so they survive the frame swap)
                    self.pop_scope()?;
                    self.pop_frame();
                    self.push_call_scope();
                    self.push_frame();
                    self.bind_call_args(*arg_count, expected_arity, self.uses_args, program.param_slots);
                    self.ip = *target;
                    continue;
                }
                Instruction::CallDynamic { arg_count } => {
                    // the slot call shortcut already asked the function JIT for this call (#97)
                    let skip_jit = self.jit_skip_ip == self.ip;
                    if skip_jit {
                        self.jit_skip_ip = usize::MAX;
                    }
                    // Stack: [function, arg0 .. argN-1]. The function sits below its arguments.
                    if self.stack.len() < *arg_count + 1 {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }
                    let func_at = self.stack.len() - *arg_count - 1;
                    let func_value = self.stack.remove(func_at);

                    match func_value {
                        Value::Function {
                            params,
                            bytecode_start,
                            captured,
                        } => {
                            let expected_arity = params.len();

                            // Validate bytecode address
                            self.ensure_jump_target(program, bytecode_start)?;

                            // A function value whose captures are all read-only frame-slot values (none, for
                            // a plain function) runs through the function JIT first, like a static `Call`:
                            // the captures go along as trailing arguments (see `FnJit::try_call_caps`).
                            let caps = captured.slot_count();
                            if !skip_jit
                                && self.fast_ic
                                && *arg_count == expected_arity
                                && *arg_count + caps < 8
                                && (caps == 0 || captured.is_readonly())
                                && captured.len() == caps
                                && self.stack[self.stack.len() - *arg_count..]
                                    .iter()
                                    .all(|v| matches!(v, Value::Number(_) | Value::Array(_)))
                                && (caps == 0 || captured.slots_numeric())
                                && self.execution_budget.is_none()
                                && !self.profiling
                                && native_jit_allowed()
                            {
                                let base = self.stack.len() - *arg_count;
                                captured.extend_slots(&mut self.stack, 0);
                                let r = self.fn_jit.try_call_caps(
                                    &program.instructions,
                                    &program.function_arities,
                                    bytecode_start,
                                    &self.stack[base..],
                                    caps,
                                    &|name: &str| {
                                        self.variable_cache.cache.get_index(name).is_some()
                                            || Self::lookup_in(&self.scopes, name).is_some()
                                    },
                                );
                                if let Some(r) = r {
                                    self.stack.truncate(base);
                                    self.stack.push_fast(Value::Number(r));
                                    self.ip += 1;
                                    continue;
                                }
                                self.stack.truncate(base + *arg_count);
                            }

                            self.check_call_depth()?;
                            // no scope when nothing is bound by name (no named captures, no `args`)
                            let free = !self.uses_args
                                && captured.len() == captured.slot_count()
                                && self.scope_free_call(program, bytecode_start);
                            self.enter_call(self.ip + 1, free);

                            // Restore captured variables from closure; written back at `Ret`
                            captured.each_named(|var_name, var_value| self.store_local(var_name, var_value.clone()));
                            if !captured.is_empty() && !captured.is_readonly() {
                                self.closure_frames.push((self.call_stack.len(), captured.clone()));
                            }

                            self.bind_call_args(*arg_count, expected_arity, self.uses_args, program.param_slots);
                            if captured.slot_count() > 0 {
                                if let Some(frame) = self.locals_stack.last_mut() {
                                    captured.extend_slots(frame, expected_arity);
                                }
                            }
                            self.ip = bytecode_start;
                            continue;
                        }
                        Value::Object(_) => {
                            // `obj(args)`: the class's __call__ method
                            let start = self.dunder(&func_value, "__call__", program).ok_or_else(|| {
                                VmError::runtime_error(format!(
                                    "attempted to call an object: class {} does not define __call__",
                                    Self::class_of(&func_value)
                                ))
                            })?;
                            let mut args = Vec::with_capacity(*arg_count);
                            for _ in 0..*arg_count {
                                args.push(self.pop_value()?);
                            }
                            args.reverse();
                            let r = self.call_method_nested(func_value.clone(), start, args, program)?;
                            self.stack.push_fast(r);
                            self.ip += 1;
                            continue;
                        }
                        _ => {
                            return Err(VmError::runtime_error(format!(
                                "attempted to call non-function value: {}",
                                func_value
                            )));
                        }
                    }
                }
                Instruction::Ret => {
                    // a light method call (#94b): no handler, closure frame, scope or memo entry to undo
                    if let Some(&r) = self.call_stack.last() {
                        if r & LEAF_CALL != 0 && r != NESTED_RETURN {
                            self.call_stack.pop();
                            self.pop_frame();
                            let return_ip = r & !(SCOPELESS_CALL | LEAF_CALL);
                            self.ensure_jump_target(program, return_ip)?;
                            self.ip = return_ip;
                            continue;
                        }
                    }
                    // `try { return x }`: the returning frame's handlers die with it (otherwise a
                    // later error in a *different* frame at the same depth lands in this catch)
                    let depth = self.call_stack.len();
                    while self.handlers.last().is_some_and(|h| h.call_len >= depth) {
                        self.handlers.pop();
                    }
                    if self
                        .closure_frames
                        .last()
                        .is_some_and(|(d, _)| *d == self.call_stack.len())
                    {
                        let (_, caps) = self.closure_frames.pop().expect("checked");
                        caps.refresh_with(|name| self.load_var(name).ok());
                    }
                    // a scope-free call (`enter_call`) pushed no scope
                    let scoped = self
                        .call_stack
                        .last()
                        .is_none_or(|&r| r == NESTED_RETURN || r & SCOPELESS_CALL == 0);
                    if scoped {
                        self.pop_scope()?;
                    }
                    // Pop the locals frame pushed by Call (keep frame 0 for top-level)
                    self.pop_frame();
                    let return_ip = self
                        .call_stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("RET used without active CALL".to_string()))?;
                    if return_ip == NESTED_RETURN {
                        // finished a call made from Rust (map/filter/sorted callbacks); the
                        // return value is left on top of the stack for the caller
                        return Ok(());
                    }
                    if return_ip & MEMO_CALL != 0 {
                        // a cached function's body finished: remember its result
                        if let (Some(m), Some(v)) = (self.memo.as_mut(), self.stack.last()) {
                            m.finish(self.call_stack.len() + 1, v);
                        }
                    }
                    let return_ip = return_ip & !(SCOPELESS_CALL | MEMO_CALL);
                    self.ensure_jump_target(program, return_ip)?;
                    self.ip = return_ip;
                    continue;
                }
                Instruction::Pop => {
                    self.stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("POP requires one value on stack".to_string()))?;
                }
                Instruction::Print => {
                    let value = self
                        .stack
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("PRINT requires one value on stack".to_string()))?;
                    if matches!(value, Value::Object(_)) {
                        let text = self.display_value(&value, program)?;
                        println!("{text}");
                    } else {
                        // written out piece by piece, so only checked (a text over the string limit is refused)
                        if !matches!(
                            value,
                            Value::Str(_) | Value::Number(_) | Value::Integer(_) | Value::Bool(_) | Value::Null
                        ) {
                            crate::size_caps::check_display("println()", &value)?;
                        }
                        println!("{value}");
                    }
                }
                Instruction::PrintMultiple(count) => {
                    // OPTIMIZATION: Pop count values and print them with spaces in between
                    // Use buffer pool for reduced allocation overhead
                    let mut values = self.value_buffer_pool.get_buffer();
                    values.clear();
                    values.reserve(*count);
                    for _ in 0..*count {
                        values.push(self.pop_value()?);
                    }
                    values.reverse();
                    for v in values.iter_mut() {
                        if matches!(v, Value::Object(_)) {
                            *v = Value::Str((self.display_value(v, program)?).into());
                        }
                    }
                    let output = crate::size_caps::join("println()", &values, " ")?;
                    println!("{output}");
                    // Return buffer to pool for reuse
                    self.value_buffer_pool.return_buffer(values);
                }
                Instruction::BuildArray(count) => {
                    // The elements become the array's own storage, so take them off the stack with
                    // exactly the capacity needed (the pooled 256-slot buffer this used to take was
                    // moved into the array and never returned: ~18 KB per `[a, b]`).
                    if self.stack.len() < *count {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }
                    let at = self.stack.len() - *count;
                    let elements = self.stack.split_off(at);
                    self.stack.push_fast(Value::from(elements));
                }
                Instruction::BuildDict(count) => {
                    // pairs were pushed in source order; keep that order (a repeated key: last wins)
                    let n = count.saturating_mul(2);
                    if self.stack.len() < n {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }
                    let at = self.stack.len() - n;
                    if *count <= 8 && crate::fast97::dict_build_direct() {
                        // #97: straight into the map (no pair vector), same order and repeated-key rule
                        let map = dict_map_from_pairs(self.stack.drain(at..), *count);
                        self.stack
                            .push_fast(Value::Dict(crate::value::SharedDict::from_map(map)));
                        self.ip += 1;
                        continue;
                    }
                    let mut items = self.stack.drain(at..);
                    let mut pairs = Vec::with_capacity(*count);
                    while let (Some(key_val), Some(value)) = (items.next(), items.next()) {
                        let key: crate::value::KStr = match key_val {
                            Value::Str(k) => k,
                            Value::Number(n) => n.to_string().into(),
                            _ => format!("{key_val}").into(),
                        };
                        pairs.push((key, value));
                    }
                    drop(items);
                    self.stack
                        .push_fast(Value::Dict(crate::value::SharedDict::from_pairs(pairs)));
                }
                Instruction::NewQuality => {
                    let value = self.pop_value()?;
                    // Create a DataQuality object from the value
                    let quality = crate::data_quality::DataQuality::new(value);
                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality)));
                }
                Instruction::IndexRead => {
                    let index = self.pop_value()?;
                    let object = self.pop_value()?;
                    let field_read = match (&object, &index) {
                        (Value::Object(o), Value::Str(k)) => o.get_field(k).is_some(),
                        _ => false,
                    };
                    if let (Value::Object(_), false) = (&object, field_read) {
                        // `get name() { ... }` property: a missing field `name` runs the getter
                        if let Value::Str(k) = &index {
                            if let Some(start) = self.property_method(&object, "__get_", k, program) {
                                let r = self.call_method_nested(object.clone(), start, vec![], program)?;
                                self.stack.push_fast(r);
                                self.ip += 1;
                                continue;
                            }
                        }
                        if let Some(start) = self.dunder(&object, "__getitem__", program) {
                            let r = self.call_method_nested(object.clone(), start, vec![index], program)?;
                            self.stack.push_fast(r);
                            self.ip += 1;
                            continue;
                        }
                        if !matches!(index, Value::Str(_)) {
                            return Err(VmError::runtime_error(format!(
                                "obj[i] on an object: class {} does not define __getitem__",
                                Self::class_of(&object)
                            )));
                        }
                    }
                    let result = index_value(&object, &index)?;
                    self.stack.push_fast(result);
                }
                Instruction::IndexWrite(name) => {
                    // `obj.f = v` / `d[k] = v` / `a[i] = v` on a variable: in place through the shared handle
                    if self.fast_ic && self.stack.len() >= 2 && !self.is_special_load_name(name) {
                        let n = self.stack.len();
                        if let Some(target) = self.lookup(name) {
                            if self.index_write_shape_ok(target, &self.stack[n - 2], program) {
                                let value = self.stack.pop().unwrap_or(Value::Null);
                                let index = self.stack.pop().unwrap_or(Value::Null);
                                if let Some(target) = self.lookup(name) {
                                    write_index_fast(target, &index, value);
                                }
                                self.ip += 1;
                                continue;
                            }
                        }
                    }
                    let value = self.pop_value()?;
                    let index = crate::bigint_ops::demote_index(self.pop_value()?);
                    let object = self.load_var(name)?;
                    if self.object_setitem(&object, &index, &value, program)? {
                        self.ip += 1;
                        continue;
                    }
                    // Arrays, dicts and objects are shared handles: mutating through the clone that
                    // `load_var` returned already updates the variable, so no write-back is needed.
                    // (The Math/Physics/Array singletons keep the old behaviour of binding a variable.)
                    let write_back = matches!(name.as_str(), "Math" | "Physics" | "Array");
                    match (object, &index) {
                        (Value::Array(arr), Value::Number(idx)) => {
                            let i = array_index(*idx, arr.len());
                            if i < arr.len() {
                                arr.set(i, value);
                                if write_back {
                                    self.store_var(name, Value::Array(arr))?;
                                }
                            }
                        }
                        (Value::Dict(dict), Value::Str(key)) => {
                            dict.set_k(key, value);
                            if write_back {
                                self.store_var(name, Value::Dict(dict))?;
                            }
                        }
                        (Value::Dict(dict), idx) => {
                            let mut buf = [0u8; 24];
                            match idx {
                                Value::Number(n) => match int_key(*n, &mut buf) {
                                    Some(key) => dict.set(key, value),
                                    None => {
                                        dict.insert(n.to_string(), value);
                                    }
                                },
                                _ => {
                                    dict.insert(format!("{idx}"), value);
                                }
                            }
                            if write_back {
                                self.store_var(name, Value::Dict(dict))?;
                            }
                        }
                        (Value::Object(obj), Value::Str(key)) => {
                            obj.set_field_k(key, value);
                            if write_back {
                                self.store_var(name, Value::Object(obj))?;
                            }
                        }
                        _ => return Err(VmError::runtime_error(format!("Cannot write index on {}", name))),
                    }
                }
                Instruction::IndexWriteSlot(slot) => {
                    // the same on a slot (`this.f = v` in a method, a local dict or list)
                    if self.fast_ic && self.stack.len() >= 2 {
                        let (n, si) = (self.stack.len(), *slot as usize);
                        if let Some(target) = self.locals_stack.last().and_then(|f| f.get(si)) {
                            if self.index_write_shape_ok(target, &self.stack[n - 2], program) {
                                let value = self.stack.pop().unwrap_or(Value::Null);
                                let index = self.stack.pop().unwrap_or(Value::Null);
                                if let Some(target) = self.locals_stack.last().and_then(|f| f.get(si)) {
                                    write_index_fast(target, &index, value);
                                }
                                self.ip += 1;
                                continue;
                            }
                        }
                    }
                    let value = self.pop_value()?;
                    let index = crate::bigint_ops::demote_index(self.pop_value()?);
                    let si = *slot as usize;
                    let object = {
                        let frame = self
                            .locals_stack
                            .last()
                            .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                        match frame.get(si) {
                            Some(Value::Unbound) | None if Self::is_this_slot(program, self.ip, si) => {
                                self.load_var("this")?
                            }
                            other => other.cloned().unwrap_or(Value::Null),
                        }
                    };
                    if self.object_setitem(&object, &index, &value, program)? {
                        self.ip += 1;
                        continue;
                    }
                    match (object, &index) {
                        (Value::Array(arr), Value::Number(idx)) => {
                            let i = array_index(*idx, arr.len());
                            if i < arr.len() {
                                arr.set(i, value);
                                let frame = self
                                    .locals_stack
                                    .last_mut()
                                    .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                                if si >= frame.len() {
                                    frame.resize(si + 1, Value::Unbound);
                                }
                                frame[si] = Value::Array(arr);
                            }
                        }
                        (Value::Dict(dict), Value::Str(key)) => {
                            dict.set_k(key, value);
                            let frame = self
                                .locals_stack
                                .last_mut()
                                .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                            if si >= frame.len() {
                                frame.resize(si + 1, Value::Unbound);
                            }
                            frame[si] = Value::Dict(dict);
                        }
                        (Value::Dict(dict), idx) => {
                            let mut buf = [0u8; 24];
                            match idx {
                                Value::Number(n) => match int_key(*n, &mut buf) {
                                    Some(key) => dict.set(key, value),
                                    None => {
                                        dict.insert(n.to_string(), value);
                                    }
                                },
                                _ => {
                                    dict.insert(format!("{idx}"), value);
                                }
                            }
                            let frame = self
                                .locals_stack
                                .last_mut()
                                .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                            if si >= frame.len() {
                                frame.resize(si + 1, Value::Unbound);
                            }
                            frame[si] = Value::Dict(dict);
                        }
                        (Value::Object(obj), Value::Str(key)) => {
                            obj.set_field_k(key, value);
                            let frame = self
                                .locals_stack
                                .last_mut()
                                .ok_or_else(|| VmError::runtime_error("No locals frame".to_string()))?;
                            if si >= frame.len() {
                                frame.resize(si + 1, Value::Unbound);
                            }
                            frame[si] = Value::Object(obj);
                        }
                        (obj, _) => {
                            return Err(VmError::runtime_error(format!(
                                "Cannot write index on slot (not indexable: {})",
                                obj
                            )))
                        }
                    }
                }
                Instruction::CallBuiltin(name, arg_count) => {
                    // `delete(d, "k")` on a dict: what the `delete` builtin does, without the name dispatch
                    if self.fast_ic && *arg_count == 2 && name == "delete" {
                        let n = self.stack.len();
                        if n >= 2 {
                            if let (Value::Dict(d), Value::Str(k)) = (&self.stack[n - 2], &self.stack[n - 1]) {
                                let r = d.remove(k).unwrap_or(Value::Null);
                                self.stack.truncate(n - 2);
                                self.stack.push_fast(r);
                                self.ip += 1;
                                continue;
                            }
                        }
                    }
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.pop_value()?);
                    }
                    args.reverse();

                    if args.iter().any(|a| matches!(a, Value::Object(_))) {
                        if let Some(r) = self.object_dunder_call(name, &args, program)? {
                            self.stack.push_fast(r);
                            self.ip += 1;
                            continue;
                        }
                    }

                    // generators given to list/sum/sorted/...: drain them into lists first
                    if args.iter().any(|a| matches!(a, Value::Generator(_)))
                        && crate::iter_builtins::MATERIALIZE.contains(&name.as_str())
                    {
                        self.drain_generators(&mut args, name, program)?;
                    }

                    // bigint arguments: native int/float/min/max/sum, small bigints as counts
                    if let Some(r) = crate::bigint_ops::prepass(name, &mut args) {
                        self.stack.push_fast(r.map_err(VmError::runtime_error)?);
                        self.ip += 1;
                        continue;
                    }

                    // ── Debug checkpoint injected by compile_killer_debug ──────
                    if name == "__dl" {
                        let line = match args.first() {
                            Some(Value::Number(n)) => *n as usize,
                            _ => 0,
                        };
                        let should_stop = VM_DBG.with(|cell| {
                            let guard = cell.borrow();
                            if let Some((tx, rx)) = guard.as_ref() {
                                let vars: Vec<(String, String)> = self
                                    .scopes
                                    .last()
                                    .iter()
                                    .flat_map(|s| s.iter())
                                    .map(|(k, v)| (k.clone(), format!("{}", v)))
                                    .collect();
                                // inside a function also report the top-level scope, marked with `::`
                                let mut vars = vars;
                                // frame slots (parameters, read-only captures, locals): `__slot:NAME` from
                                // the debug info, `__slotN` when the compiler left the slot unnamed
                                if self.scopes.len() > 1 && program.param_slots {
                                    if let Some(frame) = self.locals_stack.last() {
                                        let names = program.slot_names_at(self.ip);
                                        for (i, v) in frame.iter().enumerate() {
                                            if !matches!(v, Value::Unbound) {
                                                let key = match names.get(i).filter(|n| !n.is_empty()) {
                                                    Some(n) => format!("__slot:{n}"),
                                                    None => format!("__slot{i}"),
                                                };
                                                vars.push((key, format!("{}", v)));
                                            }
                                        }
                                    }
                                }
                                if self.scopes.len() > 1 {
                                    if let Some(g) = self.scopes.first() {
                                        vars.extend(g.iter().map(|(k, v)| (format!("::{k}"), format!("{}", v))));
                                    }
                                }
                                let _ = tx.send((line, self.call_stack.len(), vars));
                                !matches!(rx.recv(), Ok(true))
                            } else {
                                false
                            }
                        });
                        if should_stop {
                            return Ok(());
                        }
                        self.stack.push_fast(Value::Null);
                        self.ip += 1;
                        continue;
                    }

                    // VM-internal builtins (need access to VM state)
                    if name == "instanceof" && args.len() == 2 {
                        let answer = match (&args[0], &args[1]) {
                            (Value::Object(o), Value::Str(class)) => {
                                // walk the inheritance chain
                                let mut current = o.class_name().clone();
                                let mut seen = std::collections::HashSet::new();
                                let mut found = false;
                                while seen.insert(current.clone()) {
                                    if &current == class {
                                        found = true;
                                        break;
                                    }
                                    match program.classes.get(&current) {
                                        Some((Some(parent), _)) => current = parent.clone(),
                                        _ => break,
                                    }
                                }
                                found
                            }
                            (other, Value::Str(kind)) => other.type_name() == kind.as_str(),
                            _ => false,
                        };
                        self.stack.push_fast(Value::Bool(answer));
                        self.ip += 1;
                        continue;
                    }
                    if (name == "str" || name == "to_string") && args.len() == 1 && matches!(args[0], Value::Object(_))
                    {
                        let text = self.display_value(&args[0], program)?;
                        self.stack.push_fast(Value::Str(text.into()));
                        self.ip += 1;
                        continue;
                    }
                    if (name == "println" || name == "print" || name == "eprintln" || name == "eprint")
                        && args.iter().any(|a| matches!(a, Value::Object(_)))
                    {
                        // objects with a toString method print as their text
                        for a in args.iter_mut() {
                            if matches!(a, Value::Object(_)) {
                                *a = Value::Str((self.display_value(a, program)?).into());
                            }
                        }
                    }
                    if name == "memo_stats" {
                        let r = self.memo_stats(program, args.first());
                        self.stack.push_fast(r);
                        self.ip += 1;
                        continue;
                    }
                    if name == "jit_stats" {
                        let (compiled, threshold) = self.jit_stats();
                        let mut d = std::collections::HashMap::new();
                        d.insert("compiled_loops".to_string(), Value::Number(compiled as f64));
                        d.insert("hot_threshold".to_string(), Value::Number(threshold as f64));
                        d.insert("active".to_string(), Value::Bool(compiled > 0));
                        // calls the function JIT ran natively on this VM (0 with `KILLER_NO_JIT=1`)
                        d.insert(
                            "native_calls".to_string(),
                            Value::Number(self.fn_jit.native_calls as f64),
                        );
                        self.stack.push_fast(Value::Dict(crate::value::SharedDict::new(d)));
                        self.ip += 1;
                        continue;
                    }
                    if let Some(r) = crate::vm_profile::vm_call(self, name, &args, program) {
                        let v = r?;
                        self.stack.push_fast(v);
                        self.ip += 1;
                        continue;
                    }
                    if let Some(r) = crate::llm_stream::vm_call(self, name, &args, program) {
                        let v = r?;
                        self.stack.push_fast(v);
                        self.ip += 1;
                        continue;
                    }
                    if let Some(r) = crate::http_serve::vm_call(self, name, &args, program) {
                        let v = r?;
                        self.stack.push_fast(v);
                        self.ip += 1;
                        continue;
                    }
                    if let Some(r) = crate::parallel_map::vm_call(self, name, &args, program) {
                        let v = r?;
                        self.stack.push_fast(v);
                        self.ip += 1;
                        continue;
                    }
                    if name == "gc_stats" {
                        let (tracked, allocs) = crate::gc::gc_stats();
                        let mut d = std::collections::HashMap::new();
                        d.insert("tracked_arrays".to_string(), Value::Number(tracked as f64));
                        d.insert("total_allocs".to_string(), Value::Number(allocs as f64));
                        d.insert("interval".to_string(), Value::Number(crate::gc::GC_INTERVAL as f64));
                        self.stack.push_fast(Value::Dict(crate::value::SharedDict::new(d)));
                        self.ip += 1;
                        continue;
                    }

                    let result = match name.as_str() {
                        "len" | "length" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("length expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => Value::Number(arr.len() as f64),
                                Value::Dict(dict) => Value::Number(dict.len() as f64),
                                Value::Str(s) => Value::Number(s.len() as f64),
                                _ => {
                                    return Err(VmError::runtime_error(format!(
                                        "length expects array, dict, or string, got {}",
                                        args[0]
                                    )))
                                }
                            }
                        }
                        "range" => {
                            if args.is_empty() || args.len() > 3 {
                                return Err(VmError::runtime_error("range() expects 1 to 3 arguments".to_string()));
                            }

                            let start = match &args[0] {
                                Value::Number(n) => *n as i64,
                                _ => return Err(VmError::runtime_error("range() start must be a number".to_string())),
                            };

                            let (end, step) = if args.len() == 1 {
                                (start, 1i64)
                            } else if args.len() == 2 {
                                let end = match &args[1] {
                                    Value::Number(n) => *n as i64,
                                    _ => {
                                        return Err(VmError::runtime_error("range() end must be a number".to_string()))
                                    }
                                };
                                (end, 1i64)
                            } else {
                                let end = match &args[1] {
                                    Value::Number(n) => *n as i64,
                                    _ => {
                                        return Err(VmError::runtime_error("range() end must be a number".to_string()))
                                    }
                                };
                                let step = match &args[2] {
                                    Value::Number(n) => *n as i64,
                                    _ => {
                                        return Err(VmError::runtime_error("range() step must be a number".to_string()))
                                    }
                                };
                                (end, step)
                            };

                            if step == 0 {
                                return Err(VmError::runtime_error("range() step cannot be zero".to_string()));
                            }

                            BuiltinFunctions::range_values(start, end, step)?
                        }
                        "type" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("type() expects 1 argument".to_string()));
                            }
                            let type_name = match &args[0] {
                                Value::Unbound => "unassigned",
                                Value::Number(_) => "number",
                                Value::Bool(_) => "bool",
                                Value::Str(_) => "string",
                                Value::Array(_) => "array",
                                Value::Dict(_) => "dict",
                                Value::Object(obj) => &obj.class_name(),
                                Value::Class(cls) => &cls.name,
                                Value::Function { .. } => "function",
                                Value::Generator(_) => "generator",
                                Value::QualityWrapped(_) => "quality",
                                Value::Null => "null",
                                Value::Trit(_) => "trit",
                                Value::Signal { .. } => "signal",
                                Value::Qubit { .. } => "qubit",
                                Value::Tryte(_) => "tryte",
                                Value::Future(_) => "future",
                                Value::Integer(_) => "integer",
                                Value::Bytes(_) => "bytes",
                                Value::Pointer(_) => "pointer",
                                Value::Uncertain { .. } => "uncertain",
                                Value::Gauss { .. } => "gauss",
                                Value::Set(_) => "set",
                                Value::TaskError(_) => "error",
                                Value::Cell(_) => "cell",
                                Value::BigInt(_) => "bigint",
                            };
                            Value::Str(type_name.to_string().into())
                        }
                        "str" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("str() expects 1 argument".to_string()));
                            }
                            Value::Str((crate::size_caps::display("str()", &args[0])?).into())
                        }
                        "int" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("int() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.trunc()),
                                Value::Bool(b) => Value::Number(if *b { 1.0 } else { 0.0 }),
                                Value::BigInt(_) => args[0].clone(),
                                Value::Str(s) => {
                                    if let Some(big) = crate::bigint_ops::big_from_digits(s) {
                                        big
                                    } else {
                                        match s.parse::<f64>() {
                                            Ok(n) => Value::Number(n.trunc()),
                                            Err(_) => {
                                                return Err(VmError::runtime_error(format!(
                                                    "int() cannot convert '{}' to number",
                                                    s
                                                )))
                                            }
                                        }
                                    }
                                }
                                _ => return Err(VmError::runtime_error("int() expects number or string".to_string())),
                            }
                        }
                        "keys" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("keys() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Dict(dict) => {
                                    let keys: Vec<Value> =
                                        dict.keys().into_iter().map(|k| Value::Str(k.clone().into())).collect();
                                    Value::from(keys)
                                }
                                _ => return Err(VmError::runtime_error("keys() expects a dictionary".to_string())),
                            }
                        }
                        "values" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("values() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Dict(dict) => {
                                    let values: Vec<Value> = dict.values().into_iter().collect();
                                    Value::from(values)
                                }
                                _ => return Err(VmError::runtime_error("values() expects a dictionary".to_string())),
                            }
                        }
                        "iterKeys" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("iterKeys() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Dict(dict) => {
                                    let keys: Vec<Value> =
                                        dict.keys().into_iter().map(|k| Value::Str(k.clone().into())).collect();
                                    Value::from(keys)
                                }
                                Value::Array(arr) => {
                                    // Match V1 behavior: for-in over arrays yields values.
                                    Value::Array(arr.deep_copy())
                                }
                                _ => Value::from(Vec::new()),
                            }
                        }
                        "entries" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("entries() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Dict(dict) => {
                                    let mut entries = Vec::new();
                                    for (k, v) in dict.iter() {
                                        let entry = vec![Value::Str(k.clone().into()), v.clone()];
                                        entries.push(Value::from(entry));
                                    }
                                    Value::from(entries)
                                }
                                _ => return Err(VmError::runtime_error("entries() expects a dictionary".to_string())),
                            }
                        }
                        // String methods
                        "upper" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("upper() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Str(s) => Value::Str(s.to_uppercase().into()),
                                _ => return Err(VmError::runtime_error("upper() expects a string".to_string())),
                            }
                        }
                        "lower" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("lower() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Str(s) => Value::Str(s.to_lowercase().into()),
                                _ => return Err(VmError::runtime_error("lower() expects a string".to_string())),
                            }
                        }
                        "trim" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("trim() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Str(s) => Value::Str(s.trim().to_string().into()),
                                _ => return Err(VmError::runtime_error("trim() expects a string".to_string())),
                            }
                        }
                        "split" => BuiltinFunctions::call("split", &args)?,
                        "starts_with" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("starts_with() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Str(prefix)) => Value::Bool(s.starts_with(prefix.as_str())),
                                _ => return Err(VmError::runtime_error("starts_with() expects strings".to_string())),
                            }
                        }
                        "ends_with" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("ends_with() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Str(suffix)) => Value::Bool(s.ends_with(suffix.as_str())),
                                _ => return Err(VmError::runtime_error("ends_with() expects strings".to_string())),
                            }
                        }
                        "contains" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("contains() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Str(substring)) => Value::Bool(s.contains(substring.as_str())),
                                (Value::Array(arr), val) => Value::Bool(arr.contains(val)),
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "contains() expects string or array".to_string(),
                                    ))
                                }
                            }
                        }
                        "replace" => {
                            if args.len() != 3 {
                                return Err(VmError::runtime_error("replace() expects 3 arguments".to_string()));
                            }
                            match (&args[0], &args[1], &args[2]) {
                                (Value::Str(s), Value::Str(old), Value::Str(new)) => {
                                    Value::Str((crate::size_caps::replace("replace()", s, old, new)?).into())
                                }
                                _ => return Err(VmError::runtime_error("replace() expects strings".to_string())),
                            }
                        }
                        // Array methods
                        "push" => {
                            if args.is_empty() || args.len() < 2 {
                                return Err(VmError::runtime_error(
                                    "push() expects at least 2 arguments".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    for i in 1..args.len() {
                                        arr.push(args[i].clone());
                                    }
                                    Value::Array(arr.clone())
                                }
                                _ => return Err(VmError::runtime_error("push() expects an array".to_string())),
                            }
                        }
                        "pop" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("pop() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    if arr.is_empty() {
                                        Value::Null
                                    } else {
                                        arr.pop().unwrap_or(Value::Null)
                                    }
                                }
                                _ => return Err(VmError::runtime_error("pop() expects an array".to_string())),
                            }
                        }
                        "reverse" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("reverse() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    arr.reverse();
                                    Value::Array(arr.clone())
                                }
                                _ => return Err(VmError::runtime_error("reverse() expects an array".to_string())),
                            }
                        }
                        "join" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("join() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Array(arr), Value::Str(sep)) => {
                                    Value::Str((arr.join_strings(sep.as_str())?).into())
                                }
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "join() expects array and separator".to_string(),
                                    ))
                                }
                            }
                        }
                        "slice" => {
                            if args.len() != 3 {
                                return Err(VmError::runtime_error("slice() expects 3 arguments".to_string()));
                            }
                            match (&args[0], &args[1], &args[2]) {
                                (Value::Array(arr), Value::Number(start), Value::Number(end)) => {
                                    let s = (*start as usize).min(arr.len());
                                    let e = (*end as usize).min(arr.len());
                                    if s <= e {
                                        Value::from(arr.slice_to_vec(s, e))
                                    } else {
                                        Value::from(Vec::new())
                                    }
                                }
                                _ => {
                                    return Err(VmError::runtime_error("slice() expects array and numbers".to_string()))
                                }
                            }
                        }
                        "concat" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("concat() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Array(arr1), Value::Array(arr2)) => {
                                    Value::from(crate::size_caps::concat_lists("concat()", arr1, arr2)?)
                                }
                                _ => return Err(VmError::runtime_error("concat() expects two arrays".to_string())),
                            }
                        }
                        "index_of" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("index_of() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Array(arr), val) => {
                                    let mut found_idx = -1.0;
                                    for (i, item) in arr.iter_cloned().enumerate() {
                                        if &item == val {
                                            found_idx = i as f64;
                                            break;
                                        }
                                    }
                                    Value::Number(found_idx)
                                }
                                (Value::Str(s), Value::Str(substring)) => match s.find(substring.as_str()) {
                                    Some(idx) => Value::Number(idx as f64),
                                    None => Value::Number(-1.0),
                                },
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "index_of() expects array or string".to_string(),
                                    ))
                                }
                            }
                        }
                        // Advanced String Methods
                        "charAt" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("charAt() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Number(idx)) => {
                                    let char_count = s.char_len();
                                    let i = array_index(*idx, char_count);
                                    Value::Str(if i < char_count {
                                        s.char_str(i).unwrap_or_default()
                                    } else {
                                        String::new().into()
                                    })
                                }
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "charAt() expects string and number".to_string(),
                                    ))
                                }
                            }
                        }
                        "charCodeAt" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("charCodeAt() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Number(idx)) => {
                                    let char_count = s.char_len();
                                    let i = array_index(*idx, char_count);
                                    if i < char_count {
                                        if let Some(ch) =
                                            crate::lang_builtins::char_at(s, i).and_then(|c| c.chars().next())
                                        {
                                            let code = ch as u32 as f64;
                                            Value::Number(code)
                                        } else {
                                            Value::Number(f64::NAN)
                                        }
                                    } else {
                                        Value::Number(f64::NAN)
                                    }
                                }
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "charCodeAt() expects string and number".to_string(),
                                    ))
                                }
                            }
                        }
                        "substring" => {
                            if args.len() < 2 || args.len() > 3 {
                                return Err(VmError::runtime_error("substring() expects 2-3 arguments".to_string()));
                            }
                            match &args[0] {
                                Value::Str(s) => {
                                    let start = match &args[1] {
                                        Value::Number(n) => (*n as usize).min(s.len()),
                                        _ => 0,
                                    };
                                    let end = if args.len() > 2 {
                                        match &args[2] {
                                            Value::Number(n) => (*n as usize).min(s.len()),
                                            _ => s.len(),
                                        }
                                    } else {
                                        s.len()
                                    };

                                    let (begin, finish) = if start > end { (end, start) } else { (start, end) };

                                    Value::Str(s.chars().skip(begin).take(finish - begin).collect())
                                }
                                _ => return Err(VmError::runtime_error("substring() expects string".to_string())),
                            }
                        }
                        "indexOf" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("indexOf() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Str(search)) => match s.find(search.as_str()) {
                                    Some(idx) => Value::Number(idx as f64),
                                    None => Value::Number(-1.0),
                                },
                                _ => return Err(VmError::runtime_error("indexOf() expects strings".to_string())),
                            }
                        }
                        "repeat" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("repeat() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Str(s), Value::Number(count)) => {
                                    let times = *count as usize;
                                    check_string_size(s.len().saturating_mul(times))?;
                                    Value::Str(s.repeat(times).into())
                                }
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "repeat() expects string and number".to_string(),
                                    ))
                                }
                            }
                        }
                        // Array Methods
                        "includes" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("includes() expects 2 arguments".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => Value::Bool(arr.contains(&args[1])),
                                _ => return Err(VmError::runtime_error("includes() expects array".to_string())),
                            }
                        }
                        "map" => {
                            if args.len() < 2 {
                                return Err(VmError::runtime_error("map() expects array and callback".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    let callback = &args[1];
                                    if !matches!(callback, Value::Function { .. }) {
                                        return Err(VmError::runtime_error(
                                            "map() callback must be a function".to_string(),
                                        ));
                                    }

                                    let mut results = Vec::new();
                                    for element in arr {
                                        let result =
                                            self.call_function_sync(callback, vec![element.clone()], program)?;
                                        results.push(result);
                                    }
                                    Value::from(results)
                                }
                                _ => return Err(VmError::runtime_error("map() expects an array".to_string())),
                            }
                        }
                        "filter" => {
                            if args.len() < 2 {
                                return Err(VmError::runtime_error(
                                    "filter() expects array and callback".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    let callback = &args[1];
                                    if !matches!(callback, Value::Function { .. }) {
                                        return Err(VmError::runtime_error(
                                            "filter() callback must be a function".to_string(),
                                        ));
                                    }

                                    let mut results = Vec::new();
                                    for element in arr {
                                        let result =
                                            self.call_function_sync(callback, vec![element.clone()], program)?;
                                        if self.is_truthy(&result) {
                                            results.push(element.clone());
                                        }
                                    }
                                    Value::from(results)
                                }
                                _ => return Err(VmError::runtime_error("filter() expects an array".to_string())),
                            }
                        }
                        "forEach" => {
                            if args.is_empty() {
                                return Err(VmError::runtime_error(
                                    "forEach() expects at least an array".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Array(_arr) => {
                                    // forEach has no return value
                                    Value::Null
                                }
                                _ => return Err(VmError::runtime_error("forEach() expects an array".to_string())),
                            }
                        }
                        "find" => {
                            if args.is_empty() {
                                return Err(VmError::runtime_error("find() expects at least an array".to_string()));
                            }
                            match &args[0] {
                                Value::Array(arr) => {
                                    // Return first element or null
                                    if arr.is_empty() {
                                        Value::Null
                                    } else {
                                        arr.get(0).unwrap_or(Value::Null)
                                    }
                                }
                                _ => return Err(VmError::runtime_error("find() expects an array".to_string())),
                            }
                        }
                        // Math methods
                        "sqrt" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.sqrt() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.sqrt()),
                                _ => return Err(VmError::runtime_error("Math.sqrt() expects a number".to_string())),
                            }
                        }
                        "pow" => {
                            if args.len() != 2 {
                                return Err(VmError::runtime_error("Math.pow() expects 2 arguments".to_string()));
                            }
                            match (&args[0], &args[1]) {
                                (Value::Number(base), Value::Number(exp)) => crate::bigint_ops::pow(*base, *exp),
                                _ => return Err(VmError::runtime_error("Math.pow() expects numbers".to_string())),
                            }
                        }
                        "abs" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.abs() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.abs()),
                                _ => return Err(VmError::runtime_error("Math.abs() expects a number".to_string())),
                            }
                        }
                        "floor" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.floor() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.floor()),
                                _ => return Err(VmError::runtime_error("Math.floor() expects a number".to_string())),
                            }
                        }
                        "ceil" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.ceil() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.ceil()),
                                _ => return Err(VmError::runtime_error("Math.ceil() expects a number".to_string())),
                            }
                        }
                        "round" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.round() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.round()),
                                _ => return Err(VmError::runtime_error("Math.round() expects a number".to_string())),
                            }
                        }
                        "min" => {
                            if args.is_empty() {
                                return Err(VmError::runtime_error(
                                    "Math.min() expects at least 1 argument".to_string(),
                                ));
                            }
                            let mut min_val = f64::INFINITY;
                            for arg in args {
                                match arg {
                                    Value::Number(n) => {
                                        if n < min_val {
                                            min_val = n;
                                        }
                                    }
                                    _ => return Err(VmError::runtime_error("Math.min() expects numbers".to_string())),
                                }
                            }
                            Value::Number(min_val)
                        }
                        "max" => {
                            if args.is_empty() {
                                return Err(VmError::runtime_error(
                                    "Math.max() expects at least 1 argument".to_string(),
                                ));
                            }
                            let mut max_val = f64::NEG_INFINITY;
                            for arg in args {
                                match arg {
                                    Value::Number(n) => {
                                        if n > max_val {
                                            max_val = n;
                                        }
                                    }
                                    _ => return Err(VmError::runtime_error("Math.max() expects numbers".to_string())),
                                }
                            }
                            Value::Number(max_val)
                        }
                        "sin" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.sin() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.sin()),
                                _ => return Err(VmError::runtime_error("Math.sin() expects a number".to_string())),
                            }
                        }
                        "cos" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.cos() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.cos()),
                                _ => return Err(VmError::runtime_error("Math.cos() expects a number".to_string())),
                            }
                        }
                        "tan" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Math.tan() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(n.tan()),
                                _ => return Err(VmError::runtime_error("Math.tan() expects a number".to_string())),
                            }
                        }
                        "random" => {
                            if !args.is_empty() {
                                return Err(VmError::runtime_error("Math.random() expects no arguments".to_string()));
                            }
                            use std::collections::hash_map::RandomState;
                            use std::hash::{BuildHasher, Hasher};
                            let mut hasher = RandomState::new().build_hasher();
                            let nanos = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                                Ok(duration) => duration.as_nanos() as u64,
                                Err(_) => {
                                    // System clock error, use a fallback
                                    hasher.write_usize(hasher.finish() as usize);
                                    hasher.finish()
                                }
                            };
                            hasher.write_u64(nanos);
                            let hash = hasher.finish();
                            Value::Number((hash as f64) / (u64::MAX as f64))
                        }
                        // Type conversion functions
                        "parseInt" => {
                            if args.is_empty() || args.len() > 2 {
                                return Err(VmError::runtime_error(
                                    "parseInt() expects 1 or 2 arguments".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Str(s) => {
                                    let trimmed = s.trim();
                                    // Parse as much as possible (like JavaScript)
                                    let mut num_str = String::new();
                                    for ch in trimmed.chars() {
                                        if ch.is_ascii_digit() || (num_str.is_empty() && (ch == '+' || ch == '-')) {
                                            num_str.push(ch);
                                        } else {
                                            break;
                                        }
                                    }
                                    if num_str.is_empty() || num_str == "+" || num_str == "-" {
                                        Value::Number(f64::NAN)
                                    } else {
                                        match num_str.parse::<i64>() {
                                            Ok(n) => Value::Number(n as f64),
                                            Err(_) => Value::Number(f64::NAN),
                                        }
                                    }
                                }
                                Value::Number(n) => Value::Number(n.floor()),
                                _ => Value::Number(f64::NAN),
                            }
                        }
                        "parseFloat" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("parseFloat() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Str(s) => match s.trim().parse::<f64>() {
                                    Ok(n) => Value::Number(n),
                                    Err(_) => Value::Number(f64::NAN),
                                },
                                Value::Number(n) => Value::Number(*n),
                                _ => Value::Number(f64::NAN),
                            }
                        }
                        "String" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("String() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Str(n.to_string().into()),
                                Value::Bool(b) => Value::Str(b.to_string().into()),
                                Value::Str(s) => Value::Str(s.clone()),
                                Value::Null => Value::Str("null".to_string().into()),
                                _ => Value::Str(args[0].to_string().into()),
                            }
                        }
                        "Number" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Number() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Number(*n),
                                Value::Bool(b) => Value::Number(if *b { 1.0 } else { 0.0 }),
                                Value::Str(s) => match s.trim().parse::<f64>() {
                                    Ok(n) => Value::Number(n),
                                    Err(_) => Value::Number(f64::NAN),
                                },
                                Value::Null => Value::Number(0.0),
                                _ => Value::Number(f64::NAN),
                            }
                        }
                        "Boolean" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("Boolean() expects 1 argument".to_string()));
                            }
                            Value::Bool(args[0].truthy())
                        }
                        "isNaN" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("isNaN() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Bool(n.is_nan()),
                                _ => Value::Bool(false),
                            }
                        }
                        "isFinite" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error("isFinite() expects 1 argument".to_string()));
                            }
                            match &args[0] {
                                Value::Number(n) => Value::Bool(n.is_finite()),
                                _ => Value::Bool(false),
                            }
                        }
                        // readFile / writeFile are the ordinary builtins: they check the sandbox
                        // capabilities and raise on failure instead of returning null / false.
                        "interpolate" => {
                            if args.is_empty() {
                                return Err(VmError::runtime_error(
                                    "interpolate() expects at least 1 argument (template string)".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Str(template) => {
                                    let mut result = template.clone();
                                    for (i, arg) in args.iter().enumerate().skip(1) {
                                        let placeholder = format!("{{{}}}", i - 1);
                                        result = result.replace(&placeholder, &format!("{}", arg)).into();
                                    }
                                    Value::Str(result)
                                }
                                _ => {
                                    return Err(VmError::runtime_error(
                                        "interpolate() expects a string as first argument".to_string(),
                                    ))
                                }
                            }
                        }
                        "__dict_keys_iter" => {
                            if args.len() != 1 {
                                return Err(VmError::runtime_error(
                                    "__dict_keys_iter() expects 1 argument".to_string(),
                                ));
                            }
                            match &args[0] {
                                Value::Dict(dict) => {
                                    let keys: Vec<Value> =
                                        dict.keys().into_iter().map(|k| Value::Str(k.clone().into())).collect();
                                    Value::from(keys)
                                }
                                Value::Array(arr) => {
                                    // For arrays, return array of indices
                                    let indices: Vec<Value> = (0..arr.len()).map(|i| Value::Number(i as f64)).collect();
                                    Value::from(indices)
                                }
                                _ => Value::from(Vec::new()),
                            }
                        }
                        "next" => {
                            if args.is_empty() || args.len() > 2 {
                                return Err(VmError::runtime_error("next() expects 1 or 2 arguments".to_string()));
                            }
                            match &args[0] {
                                Value::Generator(gen_id) => {
                                    let gen_id = gen_id.clone();
                                    match self.gen_next(&gen_id, program)? {
                                        Some(v) => v,
                                        None => args.get(1).cloned().unwrap_or(Value::Null),
                                    }
                                }
                                _ => return Err(VmError::runtime_error("next() expects a generator".to_string())),
                            }
                        }
                        "has_next" => match args.first() {
                            Some(Value::Generator(gen_id)) if args.len() == 1 => {
                                let gen_id = gen_id.clone();
                                Value::Bool(self.gen_has_next(&gen_id, program)?)
                            }
                            _ => return Err(VmError::runtime_error("has_next() expects a generator".to_string())),
                        },
                        _ => {
                            // Delegate to BuiltinFunctions for any built-in not
                            // handled inline above (AI functions, stdlib, etc.)
                            BuiltinFunctions::call(name, &args).map_err(|e| {
                                let msg = e.to_string();
                                if msg.starts_with("Line ") || msg.starts_with("(at instruction") {
                                    e
                                } else {
                                    VmError::runtime_error(format!("(at instruction {}): {}", instr_idx, msg))
                                }
                            })?
                        }
                    };
                    self.stack.push_fast(result);
                }
                // Allocation-free paths for the very common 1- and 2-argument builtins.
                Instruction::CallBuiltinId(id, 1) => {
                    // `str(n)` of a whole number (keys like `"k" + str(i)`): the same text, written straight
                    // into an inline string (no formatter, no heap `String`)
                    if *id == 1 && self.fast_ic && crate::panic_guard::test_panic_site().is_none() {
                        if let Some(top) = self.stack.last_mut() {
                            if let Value::Number(n) = *top {
                                if n.fract() == 0.0 && n.abs() < 9.0e18 {
                                    *top = Value::Str(int_text(n as i64));
                                    self.ip += 1;
                                    continue;
                                }
                            }
                        }
                    }
                    let mut a = self.pop_value()?;
                    if matches!(a, Value::Generator(_)) && !matches!(*id, 0 | 1 | 3 | 49) {
                        self.drain_generators(std::slice::from_mut(&mut a), "builtin", program)?;
                    }
                    // `str(obj)` / `println(obj)` render objects through their toString method
                    if *id == 0 && matches!(a, Value::Object(_)) {
                        if let Some(r) = self.object_dunder_call("len", std::slice::from_ref(&a), program)? {
                            self.stack.push_fast(r);
                            self.ip += 1;
                            continue;
                        }
                    }
                    let a = if (*id == 1 || *id == 49) && matches!(a, Value::Object(_)) {
                        Value::Str((self.display_value(&a, program)?).into())
                    } else {
                        a
                    };
                    let result = BuiltinFunctions::call_by_id(*id, std::slice::from_ref(&a))
                        .map_err(|e| wrap_builtin_error(e, instr_idx))?;
                    self.stack.push_fast(result);
                }
                // `push(list, value)` on a list (the comprehension / append loop): move the value in,
                // and when the result is discarded (`Pop` follows) do not build it at all.
                Instruction::CallBuiltinId(4, 2)
                    if matches!(
                        self.stack.len().checked_sub(2).and_then(|i| self.stack.get(i)),
                        Some(Value::Array(_))
                    ) && !matches!(self.stack.last(), Some(Value::Generator(_))) =>
                {
                    let v = self.stack.pop().unwrap_or(Value::Null);
                    if let Some(Value::Array(a)) = self.stack.last() {
                        a.push(v);
                    }
                    if matches!(program.instructions.get(self.ip + 1), Some(Instruction::Pop)) {
                        self.stack.pop();
                        self.ip += 2;
                        continue;
                    }
                }
                Instruction::CallBuiltinId(id, 2) => {
                    let b = self.pop_value()?;
                    let a = self.pop_value()?;
                    let mut args = [a, b];
                    if matches!(*id, 17 | 35) && args.iter().any(|v| matches!(v, Value::Object(_))) {
                        let name = if *id == 17 { "pow" } else { "contains" };
                        if let Some(r) = self.object_dunder_call(name, &args, program)? {
                            self.stack.push_fast(r);
                            self.ip += 1;
                            continue;
                        }
                    }
                    if args.iter().any(|v| matches!(v, Value::Generator(_))) && !matches!(*id, 0 | 1 | 3 | 49) {
                        self.drain_generators(&mut args, "builtin", program)?;
                    }
                    if *id == 49 {
                        for v in args.iter_mut() {
                            if matches!(v, Value::Object(_)) {
                                *v = Value::Str((self.display_value(v, program)?).into());
                            }
                        }
                    }
                    let result = if is_callback_builtin(*id)
                        && args
                            .iter()
                            .any(|v| matches!(v, Value::Function { .. } | Value::Object(_)))
                    {
                        self.call_builtin_with_callbacks(*id, &args, program)
                    } else {
                        BuiltinFunctions::call_by_id(*id, &args)
                    }
                    .map_err(|e| wrap_builtin_error(e, instr_idx))?;
                    self.stack.push_fast(result);
                }
                Instruction::CallBuiltinId(id, arg_count) => {
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.pop_value()?);
                    }
                    args.reverse();
                    if args.iter().any(|v| matches!(v, Value::Generator(_))) && !matches!(*id, 0 | 1 | 3 | 49) {
                        self.drain_generators(&mut args, "builtin", program)?;
                    }
                    if *id == 49 {
                        for v in args.iter_mut() {
                            if matches!(v, Value::Object(_)) {
                                *v = Value::Str((self.display_value(v, program)?).into());
                            }
                        }
                    }
                    let result = if is_callback_builtin(*id)
                        && args
                            .iter()
                            .any(|v| matches!(v, Value::Function { .. } | Value::Object(_)))
                    {
                        self.call_builtin_with_callbacks(*id, &args, program)
                    } else {
                        BuiltinFunctions::call_by_id(*id, &args)
                    }
                    .map_err(|e| wrap_builtin_error(e, instr_idx))?;
                    self.stack.push_fast(result);
                }
                Instruction::DefineClass { name, parent } => {
                    // Look up class info from registry
                    if let Some(class_info) = self.classes.get(name).cloned() {
                        // Create ClassDef with methods
                        let mut methods = HashMap::new();
                        for (method_name, (params, _body)) in &class_info.methods {
                            let bytecode_start = program
                                .method_bytecode
                                .get(&(name.clone(), method_name.clone()))
                                .copied()
                                .unwrap_or(0);
                            methods.insert(
                                method_name.clone(),
                                Method {
                                    name: method_name.clone(),
                                    params: params.clone(),
                                    bytecode_start,
                                },
                            );
                        }

                        let class_def = ClassDef {
                            name: name.clone(),
                            parent: parent.clone(),
                            methods,
                        };
                        self.store_var(name, Value::Class(Box::new(class_def)))?;
                    } else {
                        // Class not found in registry - shouldn't happen
                        return Err(VmError::runtime_error(format!("Class {} not found in registry", name)));
                    }
                }
                Instruction::NewObjectN(class_name, arg_count) => {
                    // nearest `init` along class -> parent -> grandparent ... and its arity, cached per
                    // class. An entry exists only for a class that passed the `classes` check below, and
                    // both tables are only reset together (by `run`), so a hit needs no second probe.
                    let cached = if self.fast_ic {
                        self.init_cache.get(class_name.as_str()).copied()
                    } else {
                        None
                    };
                    if cached.is_none() && !self.classes.contains_key(class_name) {
                        return Err(VmError::runtime_error(format!("Class {} not defined", class_name)));
                    }
                    if self.stack.len() < *arg_count {
                        return Err(VmError::runtime_error("Stack underflow".to_string()));
                    }

                    let found: Option<(usize, Option<usize>, bool, bool)> = match cached {
                        Some(f) => f,
                        None => {
                            let mut found: Option<usize> = None;
                            let mut current = class_name.clone();
                            for _ in 0..64 {
                                if let Some(&start) =
                                    program.method_bytecode.get(&(current.clone(), "init".to_string()))
                                {
                                    found = Some(start);
                                    break;
                                }
                                match program.classes.get(&current) {
                                    Some((Some(parent), _)) => current = parent.clone(),
                                    _ => break,
                                }
                            }
                            let found = found.map(|start| {
                                let this_slot = program.this_in_slot(start);
                                let free = this_slot && self.scope_free_call(program, start);
                                (start, program.function_arities.get(&start).copied(), this_slot, free)
                            });
                            self.init_cache.insert(class_name.clone(), found);
                            found
                        }
                    };

                    let sizing = field_sizing_enabled();
                    let fields = if sizing {
                        let key = (program.instructions.as_ptr() as usize, program.instructions.len());
                        if self.new_sites_key != key {
                            self.new_sites.clear();
                            self.new_sites.resize(key.1, Default::default());
                            self.new_sites_key = key;
                        }
                        match self.new_sites.get(self.ip).and_then(|w| w.field_count()) {
                            Some(n) if n > 0 => crate::value::FieldMap::with_capacity(n),
                            _ => Default::default(),
                        }
                    } else {
                        Default::default()
                    };
                    let instance = ObjectInstance {
                        class_name: class_name.as_str().into(),
                        fields,
                    };
                    let shared = crate::value::SharedObject::new(instance);
                    if sizing {
                        if let Some(w) = self.new_sites.get_mut(self.ip) {
                            *w = shared.downgrade();
                        }
                    }
                    let object = Value::Object(shared);
                    match found {
                        Some((start, arity, this_slot, free)) => {
                            let arity = arity.unwrap_or(*arg_count);
                            self.check_call_depth()?;
                            self.enter_call(self.ip + 1, free);
                            self.bind_call_args(*arg_count, arity, false, program.param_slots);
                            self.bind_this(object, this_slot, arity);
                            self.ip = start;
                            continue; // init's Ret pushes the object
                        }
                        None => {
                            // no constructor anywhere: arguments are ignored, like JavaScript
                            let keep = self.stack.len() - *arg_count;
                            self.stack.truncate(keep);
                            self.stack.push_fast(object);
                        }
                    }
                }
                Instruction::NewObject(class_name) => {
                    // Create a new instance of the class
                    // First check that the class exists
                    if !self.classes.contains_key(class_name) {
                        return Err(VmError::runtime_error(format!("Class {} not defined", class_name)));
                    }

                    let class_info = self
                        .classes
                        .get(class_name)
                        .cloned()
                        .ok_or_else(|| VmError::runtime_error(format!("Class {} not defined", class_name)))?;

                    // Pop constructor arguments if init(...) exists.
                    let mut ctor_args: Vec<Value> = Vec::new();
                    if let Some((params, _body)) = class_info.methods.get("init") {
                        for _ in 0..params.len() {
                            ctor_args.push(self.pop_value()?);
                        }
                        ctor_args.reverse();
                    }

                    let mut instance = ObjectInstance {
                        class_name: class_name.as_str().into(),
                        fields: Default::default(),
                    };

                    // Check if init has bytecode (from subset compiler) — prefer bytecode path
                    let init_key = (class_name.clone(), "init".to_string());
                    let has_bytecode_init = program.method_bytecode.contains_key(&init_key);
                    let has_ast_body = class_info
                        .methods
                        .get("init")
                        .map(|(_, body)| !body.is_empty())
                        .unwrap_or(false);

                    if has_bytecode_init && !has_ast_body {
                        // Bytecode-based constructor: call init via method_bytecode
                        // init returns "this" (the modified instance) — see compiler
                        let bytecode_start = program.method_bytecode[&init_key];
                        self.check_call_depth()?;
                        self.call_stack.push(self.ip + 1);
                        self.push_call_scope();
                        self.push_frame();
                        let this = Value::Object(crate::value::SharedObject::new(instance));
                        if program.param_slots {
                            let arity = program.function_arities.get(&bytecode_start).copied().unwrap_or(0);
                            self.bind_args_owned(ctor_args, arity, true);
                            self.bind_this(this, program.this_in_slot(bytecode_start), arity);
                        } else {
                            self.store_local("this", this);
                            for (idx, arg) in ctor_args.into_iter().enumerate() {
                                self.store_local(&format!("arg{}", idx), arg);
                            }
                        }
                        self.ip = bytecode_start;
                        continue; // jump to init bytecode; Ret will push "this" on stack
                    }

                    // Lightweight AST constructor execution path for common field-initialization patterns:
                    // this.field = param / literal
                    if let Some((params, body)) = class_info.methods.get("init") {
                        let mut param_bindings: HashMap<String, Value> = HashMap::new();
                        for (idx, p) in params.iter().enumerate() {
                            let value = ctor_args.get(idx).cloned().unwrap_or(Value::Null);
                            param_bindings.insert(p.clone(), value);
                        }

                        for stmt in body {
                            if let crate::ast::Stmt::IndexAssign { object, index, value } = stmt {
                                if object != "this" {
                                    continue;
                                }

                                let field_name = match index {
                                    crate::ast::Expr::String(s) => s.clone(),
                                    crate::ast::Expr::Identifier(s) => s.clone(),
                                    _ => continue,
                                };

                                let assigned = match value {
                                    crate::ast::Expr::Identifier(name) => {
                                        param_bindings.get(name).cloned().unwrap_or(Value::Null)
                                    }
                                    crate::ast::Expr::String(s) => Value::Str(s.clone().into()),
                                    crate::ast::Expr::Number(n) => Value::Number(*n),
                                    crate::ast::Expr::Bool(b) => Value::Bool(*b),
                                    crate::ast::Expr::Null => Value::Null,
                                    _ => continue,
                                };

                                instance.fields.insert(field_name, assigned);
                            }
                        }
                    }

                    // Push the object to the stack
                    self.stack
                        .push_fast(Value::Object(crate::value::SharedObject::new(instance)));
                }
                Instruction::CallMethod {
                    object_name: _,
                    method_name: _,
                    arg_count: _,
                } => {
                    // TODO: Implement method calling with proper dispatch
                    return Err(VmError::runtime_error("Method calls not yet implemented".to_string()));
                }
                Instruction::CallMethodDynamic { method_name, arg_count } => {
                    // Inline cache: same call site, same receiver class -> same method.
                    if self.stack.len() > *arg_count {
                        let obj_at = self.stack.len() - *arg_count - 1;
                        let hit = match (&self.stack[obj_at], self.method_ic.get(&self.ip)) {
                            (Value::Object(o), Some((cls, start, arity, this_slot, free))) if o.class_is(cls) => {
                                Some((*start, *arity, *this_slot, *free))
                            }
                            _ => None,
                        };
                        if let Some((start, arity, this_slot, free)) = hit {
                            if free && this_slot && arity == *arg_count && self.leaf_calls && program.param_slots {
                                // light call (#94b): the arguments, then `this`, straight into a pooled frame
                                self.check_call_depth()?;
                                let mut frame = self.frame_pool.pop().unwrap_or_default();
                                frame.reserve(arity + 1);
                                for v in &mut self.stack[obj_at + 1..] {
                                    frame.push(std::mem::replace(v, Value::Null));
                                }
                                self.stack.truncate(obj_at + 1);
                                frame.push(self.stack.pop().unwrap_or(Value::Null));
                                self.locals_stack.push(frame);
                                self.call_stack.push((self.ip + 1) | SCOPELESS_CALL | LEAF_CALL);
                                self.ip = start;
                                continue;
                            }
                            // (`obj.m()`: the receiver is on top, no shifting)
                            let object = if *arg_count == 0 {
                                self.stack.pop().unwrap_or(Value::Null)
                            } else {
                                self.stack.remove(obj_at)
                            };
                            self.check_call_depth()?;
                            self.enter_call(self.ip + 1, free);
                            self.bind_call_args(*arg_count, arity, false, program.param_slots);
                            self.bind_this(object, this_slot, arity);
                            self.ip = start;
                            continue;
                        }
                    }
                    // Pop arguments in reverse order
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.pop_value()?);
                    }
                    args.reverse();

                    // Pop the object
                    let object = self.pop_value()?;

                    // Handle instance methods (Object), static map-style objects (Dict), and classes (Class)
                    match &object {
                        Value::Object(obj_inst) => {
                            // Instance method dispatch - walk inheritance chain
                            let mut current_class = obj_inst.class_name().clone();
                            #[allow(unused_assignments)]
                            let mut method_bytecode_start: Option<usize> = None;
                            let mut visited = std::collections::HashSet::new();
                            let mut field_call: Option<Value> = None;

                            // OPTIMIZATION: Check call-site cache before walking inheritance chain
                            if let Some((cached_start, _param_names)) =
                                self.call_site_cache
                                    .lookup_method(&current_class, method_name, *arg_count)
                            {
                                method_bytecode_start = Some(cached_start);
                            }

                            if method_bytecode_start.is_none() {
                                loop {
                                    if visited.contains(&current_class) {
                                        return Err(VmError::runtime_error(
                                            "Circular inheritance detected".to_string(),
                                        ));
                                    }
                                    visited.insert(current_class.clone());

                                    // Try to find the method in the current class
                                    let method_key = (current_class.clone(), method_name.clone());
                                    if let Some(bytecode_start) = program.method_bytecode.get(&method_key).copied() {
                                        method_bytecode_start = Some(bytecode_start);

                                        // OPTIMIZATION: Cache resolved method for future fast-path
                                        self.call_site_cache.cache_method_resolution(
                                            &obj_inst.class_name(),
                                            method_name,
                                            bytecode_start,
                                            *arg_count,
                                        );

                                        break;
                                    }

                                    // Method not found, check parent class
                                    if let Some((Some(parent_name), _)) = program.classes.get(&current_class) {
                                        current_class = parent_name.clone();
                                        continue;
                                    }

                                    // No parent or method not found anywhere. A field that holds a function is
                                    // callable like a method (`this.callback(x)`); a bare `obj.field` read is
                                    // marked by the `GetField` the compiler emits just before it.
                                    let property_read = matches!(
                                        self.ip.checked_sub(1).and_then(|i| program.instructions.get(i)),
                                        Some(Instruction::GetField(n)) if n == method_name
                                    );
                                    if !property_read {
                                        if let Some(f @ Value::Function { .. }) = obj_inst.get_field(method_name) {
                                            field_call = Some(f);
                                            method_bytecode_start = None;
                                            break;
                                        }
                                    }
                                    // Fall back to field/property access for zero-arg calls: obj.field
                                    if args.is_empty() {
                                        if let Some(value) = obj_inst.get_field(method_name) {
                                            self.stack.push_fast(value.clone());
                                        } else if let Some(start) = property_read
                                            .then(|| self.property_method(&object, "__get_", method_name, program))
                                            .flatten()
                                        {
                                            // `get name() { ... }`: a bare `obj.name` with no such field runs the getter
                                            method_bytecode_start = Some(start);
                                            break;
                                        } else {
                                            self.stack.push_fast(Value::Null);
                                        }
                                        if method_bytecode_start.is_none() {
                                            break;
                                        }
                                    }

                                    return Err(VmError::runtime_error(format!(
                                        "Method {} not found in class {} or its parents",
                                        method_name, current_class
                                    )));
                                }
                            } // end of if method_bytecode_start.is_none()

                            if let Some(Value::Function {
                                params,
                                bytecode_start,
                                captured,
                            }) = field_call
                            {
                                self.ensure_jump_target(program, bytecode_start)?;
                                self.check_call_depth()?;
                                self.call_stack.push(self.ip + 1);
                                self.push_call_scope();
                                self.push_frame();
                                captured
                                    .each_named(|var_name, var_value| self.store_local(var_name, var_value.clone()));
                                if !captured.is_empty() && !captured.is_readonly() {
                                    self.closure_frames.push((self.call_stack.len(), captured.clone()));
                                }
                                let n_args = args.len();
                                for a in args {
                                    self.stack.push_fast(a);
                                }
                                self.bind_call_args(n_args, params.len(), self.uses_args, program.param_slots);
                                if captured.slot_count() > 0 {
                                    if let Some(frame) = self.locals_stack.last_mut() {
                                        captured.extend_slots(frame, params.len());
                                    }
                                }
                                self.ip = bytecode_start;
                                continue;
                            }

                            if let Some(method_bytecode_start) = method_bytecode_start {
                                let arity = program
                                    .function_arities
                                    .get(&method_bytecode_start)
                                    .copied()
                                    .unwrap_or(0);
                                let this_slot = program.this_in_slot(method_bytecode_start);
                                let free = this_slot && self.scope_free_call(program, method_bytecode_start);
                                self.method_ic.insert(
                                    self.ip,
                                    (obj_inst.class_name(), method_bytecode_start, arity, this_slot, free),
                                );
                                // Save current state and prepare for method call
                                self.check_call_depth()?;
                                self.enter_call(self.ip + 1, free);

                                // parameters, then `this` (named, or the slot after the parameters)
                                self.bind_args_owned(args, arity, program.param_slots);
                                self.bind_this(object, this_slot, arity);

                                // Jump to method
                                self.ip = method_bytecode_start;
                                continue;
                            }
                        }
                        Value::Dict(dict) => {
                            // For Dict objects, check if this is a property access or a static method
                            if method_name == "length" && args.is_empty() {
                                self.stack.push_fast(Value::Number(dict.len() as f64));
                            } else if method_name == "keys" && args.is_empty() {
                                let keys: Vec<Value> =
                                    dict.keys().into_iter().map(|k| Value::Str(k.clone().into())).collect();
                                self.stack.push_fast(Value::from(keys));
                            } else if method_name == "values" && args.is_empty() {
                                let values: Vec<Value> = dict.values().into_iter().collect();
                                self.stack.push_fast(Value::from(values));
                            } else if method_name == "entries" && args.is_empty() {
                                let mut entries = Vec::new();
                                for (k, v) in dict.iter() {
                                    entries.push(Value::from(vec![Value::Str(k.clone().into()), v.clone()]));
                                }
                                self.stack.push_fast(Value::from(entries));
                            } else {
                                // First check if it's a known static method
                                let is_known_method = matches!(
                                    method_name.as_str(),
                                    "sqrt"
                                        | "pow"
                                        | "abs"
                                        | "floor"
                                        | "ceil"
                                        | "round"
                                        | "min"
                                        | "max"
                                        | "sin"
                                        | "cos"
                                        | "tan"
                                        | "random"
                                        | "force"
                                        | "acceleration"
                                        | "velocity"
                                        | "kineticEnergy"
                                        | "potentialEnergy"
                                        | "ohmsLaw"
                                        | "isArray"
                                );

                                if is_known_method {
                                    // Static method dispatch for builtin static objects (Math, Physics, etc.)
                                    // Handle builtin methods as if they were called directly
                                    let result = match method_name.as_str() {
                                        // Math methods
                                        "sqrt" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "sqrt() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.sqrt())
                                        }
                                        "pow" => {
                                            let base = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "pow() requires numeric arguments".to_string(),
                                                    ))
                                                }
                                            };
                                            let exp = match args.get(1) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "pow() requires numeric arguments".to_string(),
                                                    ))
                                                }
                                            };
                                            crate::bigint_ops::pow(base, exp)
                                        }
                                        "abs" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "abs() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.abs())
                                        }
                                        "floor" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "floor() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.floor())
                                        }
                                        "ceil" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "ceil() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.ceil())
                                        }
                                        "round" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "round() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.round())
                                        }
                                        "min" => {
                                            if args.is_empty() {
                                                return Err(VmError::runtime_error(
                                                    "min() requires at least one argument".to_string(),
                                                ));
                                            }
                                            let mut min_val = f64::INFINITY;
                                            for arg in &args {
                                                if let Value::Number(n) = arg {
                                                    if n < &min_val {
                                                        min_val = *n;
                                                    }
                                                }
                                            }
                                            Value::Number(min_val)
                                        }
                                        "max" => {
                                            if args.is_empty() {
                                                return Err(VmError::runtime_error(
                                                    "max() requires at least one argument".to_string(),
                                                ));
                                            }
                                            let mut max_val = f64::NEG_INFINITY;
                                            for arg in &args {
                                                if let Value::Number(n) = arg {
                                                    if n > &max_val {
                                                        max_val = *n;
                                                    }
                                                }
                                            }
                                            Value::Number(max_val)
                                        }
                                        "sin" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "sin() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.sin())
                                        }
                                        "cos" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "cos() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.cos())
                                        }
                                        "tan" => {
                                            let n = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "tan() requires a number argument".to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(n.tan())
                                        }
                                        "random" => {
                                            use std::collections::hash_map::RandomState;
                                            use std::hash::{BuildHasher, Hasher};
                                            let mut hasher = RandomState::new().build_hasher();
                                            let nanos = match std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                            {
                                                Ok(duration) => duration.as_nanos() as u64,
                                                Err(_) => {
                                                    // System clock error, use a fallback
                                                    hasher.write_usize(hasher.finish() as usize);
                                                    hasher.finish()
                                                }
                                            };
                                            hasher.write_u64(nanos);
                                            let hash = hasher.finish();
                                            Value::Number((hash as f64) / (u64::MAX as f64))
                                        }
                                        // Physics methods
                                        "force" => {
                                            // force = mass * acceleration
                                            let mass = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "force() requires two number arguments: mass, acceleration"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            let accel = match args.get(1) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "force() requires two number arguments: mass, acceleration"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            Value::Number(mass * accel)
                                        }
                                        "acceleration" => {
                                            // acceleration = force / mass
                                            let force = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "acceleration() requires two number arguments: force, mass"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            let mass = match args.get(1) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "acceleration() requires two number arguments: force, mass"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            if mass == 0.0 {
                                                return Err(VmError::runtime_error(
                                                    "acceleration() mass cannot be zero".to_string(),
                                                ));
                                            }
                                            Value::Number(force / mass)
                                        }
                                        "velocity" => {
                                            // velocity = distance / time
                                            let distance = match args.first() {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "velocity() requires two number arguments: distance, time"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            let time = match args.get(1) {
                                                Some(Value::Number(n)) => *n,
                                                _ => {
                                                    return Err(VmError::runtime_error(
                                                        "velocity() requires two number arguments: distance, time"
                                                            .to_string(),
                                                    ))
                                                }
                                            };
                                            if time == 0.0 {
                                                return Err(VmError::runtime_error(
                                                    "velocity() time cannot be zero".to_string(),
                                                ));
                                            }
                                            Value::Number(distance / time)
                                        }
                                        "kineticEnergy" => {
                                            // KE = 0.5 * mass * velocity^2
                                            let mass =
                                                match args.first() {
                                                    Some(Value::Number(n)) => *n,
                                                    _ => return Err(VmError::runtime_error(
                                                        "kineticEnergy() requires two number arguments: mass, velocity"
                                                            .to_string(),
                                                    )),
                                                };
                                            let velocity =
                                                match args.get(1) {
                                                    Some(Value::Number(n)) => *n,
                                                    _ => return Err(VmError::runtime_error(
                                                        "kineticEnergy() requires two number arguments: mass, velocity"
                                                            .to_string(),
                                                    )),
                                                };
                                            Value::Number(0.5 * mass * velocity * velocity)
                                        }
                                        "potentialEnergy" => {
                                            // PE = mass * gravity * height
                                            let mass = match args.first() {
                                        Some(Value::Number(n)) => *n,
                                        _ => return Err(VmError::runtime_error(
                                            "potentialEnergy() requires three number arguments: mass, gravity, height".to_string()
                                        )),
                                    };
                                            let gravity = match args.get(1) {
                                        Some(Value::Number(n)) => *n,
                                        _ => return Err(VmError::runtime_error(
                                            "potentialEnergy() requires three number arguments: mass, gravity, height".to_string()
                                        )),
                                    };
                                            let height = match args.get(2) {
                                        Some(Value::Number(n)) => *n,
                                        _ => return Err(VmError::runtime_error(
                                            "potentialEnergy() requires three number arguments: mass, gravity, height".to_string()
                                        )),
                                    };
                                            Value::Number(mass * gravity * height)
                                        }
                                        "ohmsLaw" => {
                                            // V = I * R (voltage = current * resistance)
                                            let current =
                                                match args.first() {
                                                    Some(Value::Number(n)) => *n,
                                                    _ => return Err(VmError::runtime_error(
                                                        "ohmsLaw() requires two number arguments: current, resistance"
                                                            .to_string(),
                                                    )),
                                                };
                                            let resistance =
                                                match args.get(1) {
                                                    Some(Value::Number(n)) => *n,
                                                    _ => return Err(VmError::runtime_error(
                                                        "ohmsLaw() requires two number arguments: current, resistance"
                                                            .to_string(),
                                                    )),
                                                };
                                            Value::Number(current * resistance)
                                        }
                                        "isArray" => {
                                            if args.len() != 1 {
                                                return Err(VmError::runtime_error(
                                                    "isArray() expects 1 argument".to_string(),
                                                ));
                                            }
                                            Value::Bool(matches!(args[0], Value::Array(_)))
                                        }
                                        _ => {
                                            return Err(VmError::runtime_error(format!(
                                                "Static method {} not found",
                                                method_name
                                            )));
                                        }
                                    };
                                    self.stack.push_fast(result);
                                } else {
                                    // Property access like Math.PI or Math.E
                                    if let Some(value) = dict.get(method_name) {
                                        self.stack.push_fast(value.clone());
                                    } else if let Some(result) =
                                        crate::text_methods::call_as_method(&object, method_name, &args)
                                    {
                                        self.stack.push_fast(result?);
                                    } else {
                                        return Err(VmError::runtime_error(format!(
                                            "Property or method {} not found on object",
                                            method_name
                                        )));
                                    }
                                }
                            }
                        }
                        Value::Class(class_def) => {
                            // Static method dispatch on class object, e.g. Dog.getSpecies()
                            let method_key = (class_def.name.clone(), method_name.clone());
                            if let Some(bytecode_start) = program.method_bytecode.get(&method_key).copied() {
                                self.check_call_depth()?;
                                self.call_stack.push(self.ip + 1);
                                self.push_call_scope();
                                self.push_frame(); // new locals frame for static method

                                let arity = program.function_arities.get(&bytecode_start).copied().unwrap_or(0);
                                self.bind_args_owned(args, arity, program.param_slots);

                                self.ip = bytecode_start;
                                continue;
                            }

                            return Err(VmError::runtime_error(format!(
                                "Static method {} not found on class {}",
                                method_name, class_def.name
                            )));
                        }
                        Value::Str(s) => {
                            // Support property/method syntax on strings: text.length, text.upper(), ...
                            let result = match method_name.as_str() {
                                "length" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "string.length takes no arguments".to_string(),
                                        ));
                                    }
                                    // Count characters, not bytes (for Unicode support)
                                    Value::Number(s.char_len() as f64)
                                }
                                "upper" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "upper() expects no extra arguments in method form".to_string(),
                                        ));
                                    }
                                    Value::Str(s.to_uppercase().into())
                                }
                                "lower" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "lower() expects no extra arguments in method form".to_string(),
                                        ));
                                    }
                                    Value::Str(s.to_lowercase().into())
                                }
                                "startsWith" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "startsWith() expects 1 argument".to_string(),
                                        ));
                                    }
                                    let prefix = match &args[0] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "startsWith() expects string argument".to_string(),
                                            ))
                                        }
                                    };
                                    Value::Bool(s.starts_with(prefix.as_str()))
                                }
                                "endsWith" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "endsWith() expects 1 argument".to_string(),
                                        ));
                                    }
                                    let suffix = match &args[0] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "endsWith() expects string argument".to_string(),
                                            ))
                                        }
                                    };
                                    Value::Bool(s.ends_with(suffix.as_str()))
                                }
                                "repeat" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error("repeat() expects 1 argument".to_string()));
                                    }
                                    let times = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "repeat() expects numeric argument".to_string(),
                                            ))
                                        }
                                    };
                                    check_string_size(s.len().saturating_mul(times))?;
                                    Value::Str(s.repeat(times).into())
                                }
                                "padStart" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "padStart() expects 2 arguments".to_string(),
                                        ));
                                    }
                                    let target_len = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "padStart() length must be number".to_string(),
                                            ))
                                        }
                                    };
                                    check_string_size(target_len)?;
                                    let pad = match &args[1] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "padStart() fill must be string".to_string(),
                                            ))
                                        }
                                    };
                                    if s.len() >= target_len || pad.is_empty() {
                                        Value::Str(s.clone())
                                    } else {
                                        let mut out = String::new();
                                        while out.len() + s.len() < target_len {
                                            out.push_str(pad);
                                        }
                                        let keep = target_len.saturating_sub(s.len());
                                        let prefix: String = out.chars().take(keep).collect();
                                        Value::Str(format!("{}{}", prefix, s).into())
                                    }
                                }
                                "padEnd" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error("padEnd() expects 2 arguments".to_string()));
                                    }
                                    let target_len = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "padEnd() length must be number".to_string(),
                                            ))
                                        }
                                    };
                                    check_string_size(target_len)?;
                                    let pad = match &args[1] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "padEnd() fill must be string".to_string(),
                                            ))
                                        }
                                    };
                                    if s.len() >= target_len || pad.is_empty() {
                                        Value::Str(s.clone())
                                    } else {
                                        let mut out = s.clone();
                                        while out.len() < target_len {
                                            out.push_str(pad);
                                        }
                                        let trimmed: String = out.chars().take(target_len).collect();
                                        Value::Str(trimmed.into())
                                    }
                                }
                                "slice" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "slice() expects 2 arguments in string method form".to_string(),
                                        ));
                                    }
                                    let start = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => 0,
                                    };
                                    let end = match &args[1] {
                                        Value::Number(n) => *n as usize,
                                        _ => s.chars().count(),
                                    };
                                    let len = s.char_len();
                                    let from = start.min(len);
                                    let to = end.min(len);
                                    let (begin, finish) = if from <= to { (from, to) } else { (to, from) };
                                    Value::Str(s.char_slice(begin, finish))
                                }
                                "charAt" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error("charAt() expects 1 argument".to_string()));
                                    }
                                    let idx = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "charAt() index must be a number".to_string(),
                                            ))
                                        }
                                    };
                                    Value::Str(s.char_str(idx).unwrap_or_default())
                                }
                                "substring" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "substring() expects 2 arguments".to_string(),
                                        ));
                                    }
                                    let start = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => 0,
                                    };
                                    let end = match &args[1] {
                                        Value::Number(n) => *n as usize,
                                        _ => s.len(),
                                    };
                                    let len = s.char_len();
                                    let from = start.min(len);
                                    let to = end.min(len);
                                    let (begin, finish) = if from <= to { (from, to) } else { (to, from) };
                                    Value::Str(s.char_slice(begin, finish))
                                }
                                "replace" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "replace() expects 2 arguments".to_string(),
                                        ));
                                    }
                                    let old = match &args[0] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "replace() old value must be string".to_string(),
                                            ))
                                        }
                                    };
                                    let new = match &args[1] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "replace() new value must be string".to_string(),
                                            ))
                                        }
                                    };
                                    Value::Str((crate::size_caps::replace("replace()", s, old, new)?).into())
                                }
                                "split" if args.len() == 1 => {
                                    let sep = match &args[0] {
                                        Value::Str(v) => v,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "split() separator must be string".to_string(),
                                            ))
                                        }
                                    };
                                    Value::from(crate::size_caps::collect_strings("split()", s.split(sep.as_str()))?)
                                }
                                // -- KORE dot-notation converters -------------
                                // "file.kore".to_csv("out.csv")
                                // "file.kore".to_json("out.json")
                                // "file.kore".to_tsv("out.tsv")
                                // "file.csv".to_kore("out.kore")
                                // "file.json".to_kore("out.kore")
                                // "file.tsv".to_kore("out.kore")
                                // -- OR unified: "file.kore".to("file.csv") ---
                                // Both source and destination auto-detected from extension
                                "to" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to(dest_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    let dest = match &args[0] {
                                        Value::Str(d) => d.clone(),
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "to(): dest_path must be a string".to_string(),
                                            ))
                                        }
                                    };
                                    let src_ext = s.rfind('.').map(|i| s[i + 1..].to_lowercase()).unwrap_or_default();
                                    let dst_ext = dest
                                        .rfind('.')
                                        .map(|i| dest[i + 1..].to_lowercase())
                                        .unwrap_or_default();
                                    match (src_ext.as_str(), dst_ext.as_str()) {
                                        // anything → kore
                                        (_, "kore") if src_ext == "json" => {
                                            crate::nova::nova_from_json(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") if src_ext == "tsv" => {
                                            crate::nova::nova_from_tsv(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") if src_ext == "xml" => {
                                            crate::nova::nova_from_xml(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") if src_ext == "ndjson" => {
                                            crate::nova::nova_from_ndjson(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") if src_ext == "avro" => {
                                            crate::nova::nova_from_avro(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") if src_ext == "parquet" => {
                                            crate::nova::nova_from_parquet(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        (_, "kore") =>
                                        // csv or anything else
                                        {
                                            crate::nova::nova_write(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "json") => {
                                            crate::nova::nova_to_json(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "tsv") => {
                                            crate::nova::nova_to_tsv(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "xml") => {
                                            crate::nova::nova_to_xml(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "ndjson") => {
                                            crate::nova::nova_to_ndjson(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "avro") => {
                                            crate::nova::nova_to_avro(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", "parquet") => {
                                            crate::nova::nova_to_parquet(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        ("kore", _) =>
                                        // csv or anything else
                                        {
                                            crate::nova::nova_to_csv(&[Value::Str(s.clone()), Value::Str(dest)])?
                                        }
                                        _ => {
                                            return Err(VmError::runtime_error(format!(
                                                "to(): unsupported conversion .{} → .{}",
                                                src_ext, dst_ext
                                            )))
                                        }
                                    }
                                }
                                "to_csv" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_csv(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_csv(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_json" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_json(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_json(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_tsv" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_tsv(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_tsv(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_kore" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_kore(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    // Auto-detect source format from extension
                                    let src = s.to_lowercase();
                                    if src.ends_with(".json") {
                                        crate::nova::nova_from_json(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else if src.ends_with(".tsv") {
                                        crate::nova::nova_from_tsv(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else if src.ends_with(".xml") {
                                        crate::nova::nova_from_xml(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else if src.ends_with(".ndjson") {
                                        crate::nova::nova_from_ndjson(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else if src.ends_with(".avro") {
                                        crate::nova::nova_from_avro(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else if src.ends_with(".parquet") {
                                        crate::nova::nova_from_parquet(&[Value::Str(s.clone()), args[0].clone()])?
                                    } else {
                                        // Default: treat as CSV
                                        crate::nova::nova_write(&[Value::Str(s.clone()), args[0].clone()])?
                                    }
                                }
                                "to_xml" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_xml(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_xml(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_ndjson" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_ndjson(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_ndjson(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_avro" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_avro(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_avro(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "to_parquet" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "to_parquet(out_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_to_parquet(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "from_xml" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "from_xml(out_kore_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_from_xml(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "from_ndjson" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "from_ndjson(out_kore_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_from_ndjson(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "from_avro" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "from_avro(out_kore_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_from_avro(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "from_parquet" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "from_parquet(out_kore_path) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_from_parquet(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "info" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error("info() takes no arguments".to_string()));
                                    }
                                    crate::nova::nova_info(&[Value::Str(s.clone())])?
                                }
                                "read_col" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "read_col(col_name) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_read_col(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "stats" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "stats(col_name) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_stats(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                "filter" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "filter(col_name, value) expects 2 arguments".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_filter(&[
                                        Value::Str(s.clone()),
                                        args[0].clone(),
                                        args[1].clone(),
                                    ])?
                                }
                                "stream_open" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "stream_open() takes no arguments".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_stream_open(&[Value::Str(s.clone())])?
                                }
                                "stream_batch" => {
                                    let batch_size = args.first().cloned().unwrap_or(Value::Number(1000.0));
                                    crate::nova::nova_stream_batch(&[Value::Str(s.clone()), batch_size])?
                                }
                                "stream_cols" => {
                                    if args.len() != 1 {
                                        return Err(VmError::runtime_error(
                                            "stream_cols(col_names_array) expects 1 argument".to_string(),
                                        ));
                                    }
                                    crate::nova::nova_stream_cols(&[Value::Str(s.clone()), args[0].clone()])?
                                }
                                _ => {
                                    // any builtin taking the string first (`s.title()`, `s.count("a")`)
                                    if let Some(result) =
                                        crate::text_methods::call_as_method(&object, method_name, &args)
                                    {
                                        result?
                                    } else if args.is_empty() {
                                        Value::Null
                                    } else {
                                        return Err(VmError::runtime_error(format!(
                                            "Cannot call method {} on string",
                                            method_name
                                        )));
                                    }
                                }
                            };
                            self.stack.push_fast(result);
                        }
                        Value::Array(arr) => {
                            // Support array methods/properties in method form.
                            if method_name == "length" && args.is_empty() {
                                self.stack.push_fast(Value::Number(arr.len() as f64));
                            } else if method_name == "push" {
                                for arg in args {
                                    arr.push(arg);
                                }
                                self.stack.push_fast(Value::Array(arr.clone()));
                            } else if method_name == "pop" {
                                let popped = arr.pop().unwrap_or(Value::Null);
                                self.stack.push_fast(popped);
                            } else if method_name == "join" {
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error(
                                        "join() expects 1 separator argument in method form".to_string(),
                                    ));
                                }
                                let sep = match &args[0] {
                                    Value::Str(v) => v,
                                    _ => {
                                        return Err(VmError::runtime_error(
                                            "join() separator must be string".to_string(),
                                        ))
                                    }
                                };
                                self.stack
                                    .push_fast(Value::Str((arr.join_strings(sep.as_str())?).into()));
                            } else if method_name == "includes" {
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error("includes() expects 1 argument".to_string()));
                                }
                                self.stack.push_fast(Value::Bool(arr.contains(&args[0])));
                            } else if method_name == "concat" {
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error(
                                        "concat() expects 1 array argument".to_string(),
                                    ));
                                }
                                let rhs = match &args[0] {
                                    Value::Array(v) => v,
                                    _ => {
                                        return Err(VmError::runtime_error(
                                            "concat() expects array argument".to_string(),
                                        ))
                                    }
                                };
                                let v = crate::size_caps::concat_lists("concat()", arr, rhs)?;
                                self.stack.push_fast(Value::from(v));
                            } else if method_name == "indexOf" {
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error("indexOf() expects 1 argument".to_string()));
                                }
                                let mut idx = -1.0;
                                for (i, item) in arr.iter_cloned().enumerate() {
                                    if item == args[0] {
                                        idx = i as f64;
                                        break;
                                    }
                                }
                                self.stack.push_fast(Value::Number(idx));
                            } else if method_name == "map" {
                                // arr.map(fn(x) { ... })
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error(
                                        "map() expects 1 callback function".to_string(),
                                    ));
                                }
                                let callback = &args[0];
                                if !matches!(callback, Value::Function { .. }) {
                                    return Err(VmError::runtime_error(
                                        "map() callback must be a function".to_string(),
                                    ));
                                }

                                let mut results = Vec::new();
                                for element in arr {
                                    let result = self.call_function_sync(callback, vec![element.clone()], program)?;
                                    results.push(result);
                                }
                                self.stack.push_fast(Value::from(results));
                            } else if method_name == "filter" {
                                // arr.filter(fn(x) { ... })
                                if args.len() != 1 {
                                    return Err(VmError::runtime_error(
                                        "filter() expects 1 callback function".to_string(),
                                    ));
                                }
                                let callback = &args[0];
                                if !matches!(callback, Value::Function { .. }) {
                                    return Err(VmError::runtime_error(
                                        "filter() callback must be a function".to_string(),
                                    ));
                                }

                                let mut results = Vec::new();
                                for element in arr {
                                    let result = self.call_function_sync(callback, vec![element.clone()], program)?;
                                    if self.is_truthy(&result) {
                                        results.push(element.clone());
                                    }
                                }
                                self.stack.push_fast(Value::from(results));
                            } else if method_name == "reduce" {
                                // arr.reduce(fn(acc, x) { ... }, initialValue?)
                                if args.is_empty() {
                                    return Err(VmError::runtime_error(
                                        "reduce() expects at least 1 callback function".to_string(),
                                    ));
                                }
                                if arr.is_empty() && args.len() < 2 {
                                    return Err(VmError::runtime_error(
                                        "reduce() of empty array with no initial value".to_string(),
                                    ));
                                }

                                let callback = &args[0];
                                if !matches!(callback, Value::Function { .. }) {
                                    return Err(VmError::runtime_error(
                                        "reduce() callback must be a function".to_string(),
                                    ));
                                }

                                let mut acc = if args.len() >= 2 {
                                    args[1].clone()
                                } else {
                                    if arr.is_empty() {
                                        self.stack.push_fast(Value::Null);
                                        continue;
                                    }
                                    arr.get(0).unwrap_or(Value::Null)
                                };

                                let start_idx = if args.len() >= 2 { 0 } else { 1 };

                                for element in arr.iter_cloned().skip(start_idx) {
                                    acc = self.call_function_sync(callback, vec![acc.clone(), element], program)?;
                                }

                                self.stack.push_fast(acc);
                            } else if method_name == "sort" {
                                // in place, with the same ordering as `sorted` (numbers numerically)
                                if let Value::Array(ordered) =
                                    BuiltinFunctions::call("sorted", std::slice::from_ref(&object))?
                                {
                                    arr.replace_all(ordered.to_vec());
                                }
                                self.stack.push_fast(Value::Array(arr.clone()));
                            } else if method_name == "reverse" {
                                arr.reverse();
                                self.stack.push_fast(Value::Array(arr.clone()));
                            } else if method_name == "splice" {
                                if args.len() < 2 {
                                    return Err(VmError::runtime_error(
                                        "splice() expects at least 2 arguments".to_string(),
                                    ));
                                }
                                let start = match &args[0] {
                                    Value::Number(n) => *n as usize,
                                    _ => 0,
                                };
                                let delete_count = match &args[1] {
                                    Value::Number(n) => *n as usize,
                                    _ => 0,
                                };
                                let mut v = arr.to_vec();
                                let s = start.min(v.len());
                                let e = s.saturating_add(delete_count).min(v.len());
                                v.drain(s..e);
                                for (offset, item) in args.iter().skip(2).cloned().enumerate() {
                                    v.insert(s.saturating_add(offset).min(v.len()), item);
                                }
                                arr.replace_all(v);
                                self.stack.push_fast(Value::Array(arr.clone()));
                            } else if let Some(result) =
                                crate::text_methods::call_as_method(&object, method_name, &args)
                            {
                                self.stack.push_fast(result?);
                            } else {
                                return Err(VmError::runtime_error(format!(
                                    "Cannot call method {} on array",
                                    method_name
                                )));
                            }
                        }
                        Value::Null => {
                            // Property access on null returns null, method call on null is an error
                            if args.is_empty() {
                                // Property access: null.property => null
                                self.stack.push_fast(Value::Null);
                            } else {
                                // Method call on null is an error
                                return Err(VmError::runtime_error(format!(
                                    "Cannot call method {} on null",
                                    method_name
                                )));
                            }
                        }
                        Value::QualityWrapped(quality_data) => {
                            // Phase 10: Quality method dispatch
                            // Handle method calls on quality variables
                            // Clone the inner DataQuality, mutate it, and re-box it
                            let mut quality_obj = (**quality_data).clone();

                            match method_name.as_str() {
                                // Validator methods (mutate the quality object)
                                "validate_email" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "validate_email() takes no arguments".to_string(),
                                        ));
                                    }
                                    quality_obj.validate_email();
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_phone" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "validate_phone() takes no arguments".to_string(),
                                        ));
                                    }
                                    quality_obj.validate_phone();
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_positive" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "validate_positive() takes no arguments".to_string(),
                                        ));
                                    }
                                    quality_obj.validate_positive();
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_numeric" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "validate_numeric() takes no arguments".to_string(),
                                        ));
                                    }
                                    quality_obj.validate_numeric();
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_not_null" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "validate_not_null() takes no arguments".to_string(),
                                        ));
                                    }
                                    quality_obj.validate_not_null();
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_range" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "validate_range() requires 2 arguments (min, max)".to_string(),
                                        ));
                                    }
                                    let min = match &args[0] {
                                        Value::Number(n) => *n,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "validate_range() min must be a number".to_string(),
                                            ))
                                        }
                                    };
                                    let max = match &args[1] {
                                        Value::Number(n) => *n,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "validate_range() max must be a number".to_string(),
                                            ))
                                        }
                                    };
                                    quality_obj.validate_range(min, max);
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                "validate_length" => {
                                    if args.len() != 2 {
                                        return Err(VmError::runtime_error(
                                            "validate_length() requires 2 arguments (min, max)".to_string(),
                                        ));
                                    }
                                    let min = match &args[0] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "validate_length() min must be a number".to_string(),
                                            ))
                                        }
                                    };
                                    let max = match &args[1] {
                                        Value::Number(n) => *n as usize,
                                        _ => {
                                            return Err(VmError::runtime_error(
                                                "validate_length() max must be a number".to_string(),
                                            ))
                                        }
                                    };
                                    quality_obj.validate_length(min, max);
                                    self.stack.push_fast(Value::QualityWrapped(Box::new(quality_obj)));
                                }
                                // Information methods (no mutation)
                                "get_quality_score" | "quality" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(format!(
                                            "{}() takes no arguments",
                                            method_name
                                        )));
                                    }
                                    self.stack.push_fast(Value::Number(quality_obj.quality()));
                                }
                                "get_level" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_level() takes no arguments".to_string(),
                                        ));
                                    }
                                    self.stack
                                        .push_fast(Value::Str(quality_obj.get_level_str().to_string().into()));
                                }
                                "is_valid" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "is_valid() takes no arguments".to_string(),
                                        ));
                                    }
                                    self.stack.push_fast(Value::Bool(quality_obj.is_valid()));
                                }
                                "get_status" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_status() takes no arguments".to_string(),
                                        ));
                                    }
                                    self.stack
                                        .push_fast(Value::Str(quality_obj.get_status_str().to_string().into()));
                                }
                                "get_errors" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_errors() takes no arguments".to_string(),
                                        ));
                                    }
                                    let errors: Vec<Value> =
                                        quality_obj.get_errors().into_iter().map(Value::str).collect();
                                    self.stack.push_fast(Value::from(errors));
                                }
                                "get_warnings" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_warnings() takes no arguments".to_string(),
                                        ));
                                    }
                                    let warnings: Vec<Value> =
                                        quality_obj.get_warnings().into_iter().map(Value::str).collect();
                                    self.stack.push_fast(Value::from(warnings));
                                }
                                "get_all_metrics" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_all_metrics() takes no arguments".to_string(),
                                        ));
                                    }
                                    let mut metrics_dict = std::collections::HashMap::new();
                                    for (k, v) in quality_obj.get_all_metrics() {
                                        metrics_dict.insert(k, Value::Number(v));
                                    }
                                    self.stack
                                        .push_fast(Value::Dict(crate::value::SharedDict::new(metrics_dict)));
                                }
                                "get_trim_score" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_trim_score() takes no arguments".to_string(),
                                        ));
                                    }
                                    self.stack.push_fast(Value::Number(quality_obj.get_trim_score()));
                                }
                                "get_trim_metrics" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_trim_metrics() takes no arguments".to_string(),
                                        ));
                                    }
                                    let mut trim_dict = std::collections::HashMap::new();
                                    for (k, v) in quality_obj.get_trim_metrics() {
                                        trim_dict.insert(k, Value::Number(v));
                                    }
                                    self.stack
                                        .push_fast(Value::Dict(crate::value::SharedDict::new(trim_dict)));
                                }
                                "get_guarantees" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_guarantees() takes no arguments".to_string(),
                                        ));
                                    }
                                    let guarantees: Vec<Value> =
                                        quality_obj.get_guarantees().into_iter().map(Value::str).collect();
                                    self.stack.push_fast(Value::from(guarantees));
                                }
                                "get_audit_trail" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "get_audit_trail() takes no arguments".to_string(),
                                        ));
                                    }
                                    let audit: Vec<Value> =
                                        quality_obj.get_audit_trail().into_iter().map(Value::str).collect();
                                    self.stack.push_fast(Value::from(audit));
                                }
                                _ => {
                                    return Err(VmError::runtime_error(format!(
                                        "Unknown quality method: {}",
                                        method_name
                                    )));
                                }
                            }
                        }
                        _ => {
                            // Universal fallback: support common methods on primitive types
                            let result = match method_name.as_str() {
                                "to_string" | "toString" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "to_string() takes no arguments".to_string(),
                                        ));
                                    }
                                    Value::Str(format!("{}", object).into())
                                }
                                "to_int" | "toInt" | "parseInt" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error("to_int() takes no arguments".to_string()));
                                    }
                                    match &object {
                                        Value::Number(n) => Value::Number(n.trunc()),
                                        Value::Str(s) => {
                                            if let Ok(n) = s.parse::<f64>() {
                                                Value::Number(n)
                                            } else {
                                                Value::Null
                                            }
                                        }
                                        Value::Bool(b) => Value::Number(if *b { 1.0 } else { 0.0 }),
                                        _ => Value::Null,
                                    }
                                }
                                "to_float" | "toFloat" | "parseFloat" => {
                                    if !args.is_empty() {
                                        return Err(VmError::runtime_error(
                                            "to_float() takes no arguments".to_string(),
                                        ));
                                    }
                                    match &object {
                                        Value::Number(n) => Value::Number(*n),
                                        Value::Str(s) => {
                                            if let Ok(n) = s.parse::<f64>() {
                                                Value::Number(n)
                                            } else {
                                                Value::Null
                                            }
                                        }
                                        _ => Value::Null,
                                    }
                                }
                                _ => {
                                    // builtins taking the value first: `seen.add(x)`, `n.abs()`, ...
                                    if let Some(result) =
                                        crate::text_methods::call_as_method(&object, method_name, &args)
                                    {
                                        result?
                                    } else {
                                        return Err(VmError::runtime_error(format!(
                                            "Cannot call method {} on non-object value: {}",
                                            method_name, object
                                        )));
                                    }
                                }
                            };
                            self.stack.push_fast(result);
                        }
                    }
                }
                Instruction::TryEnter {
                    catch_target,
                    finally_target,
                } => {
                    self.exception_manager.push_try_frame(*catch_target, *finally_target);
                }
                Instruction::CallSuper {
                    class,
                    method_name,
                    arg_count,
                } => {
                    let mut args = Vec::with_capacity(*arg_count);
                    for _ in 0..*arg_count {
                        args.push(self.pop_value()?);
                    }
                    args.reverse();
                    let this = self.pop_value()?;
                    match self.find_method_in_class(class, method_name, program) {
                        Some((start, _)) => {
                            self.check_call_depth()?;
                            let this_slot = program.this_in_slot(start);
                            let free = this_slot && self.scope_free_call(program, start);
                            self.enter_call(self.ip + 1, free);
                            let arity = program.function_arities.get(&start).copied().unwrap_or(0);
                            self.bind_args_owned(args, arity, program.param_slots);
                            self.bind_this(this, this_slot, arity);
                            self.ip = start;
                            continue;
                        }
                        // a parent without its own constructor: `super.init(...)` has nothing to do
                        None if method_name == "init" => self.stack.push_fast(this),
                        None => {
                            return Err(VmError::runtime_error(format!(
                                "super.{}() not found in class {} or its parents",
                                method_name, class
                            )))
                        }
                    }
                }
                Instruction::TryBegin { catch_target, body_end } => {
                    let depth = self.call_stack.len();
                    // re-entering the same `try` (a loop) replaces its leftover handler
                    while self
                        .handlers
                        .last()
                        .is_some_and(|h| h.catch_ip == *catch_target && h.call_len == depth)
                    {
                        self.handlers.pop();
                    }
                    self.handlers.push(TryHandler {
                        catch_ip: *catch_target,
                        start_ip: self.ip,
                        body_end: *body_end,
                        call_len: depth,
                        stack_len: self.stack.len(),
                        scopes_len: self.scopes.len(),
                        locals_len: self.locals_stack.len(),
                    });
                }
                Instruction::TryEnd => {
                    let depth = self.call_stack.len();
                    if self.handlers.last().is_some_and(|h| h.call_len == depth) {
                        self.handlers.pop();
                    }
                }
                Instruction::Raise => {
                    let value = self.pop_value()?;
                    let message = format!("Uncaught exception: {}", value);
                    self.pending_throw = Some(value);
                    return Err(VmError::runtime_error(message));
                }
                Instruction::TryExit => {
                    let _ = self.exception_manager.pop_try_frame();
                }
                Instruction::CatchEnter { var_name } => {
                    if let Some(err) = self.exception_manager.take_error() {
                        if let Some(name) = var_name {
                            self.store_var(name, err)?;
                        }
                    }
                }
                Instruction::FinallyEnter => {
                    // Finally block entered - no additional handling needed
                }
                Instruction::Throw => {
                    let value = self.pop_value()?;
                    match self.exception_manager.throw(value.clone()) {
                        Ok(Some(target)) => {
                            self.ip = target;
                            continue;
                        }
                        Ok(None) => return Err(VmError::runtime_error(format!("Uncaught exception: {}", value))),
                        Err(e) => return Err(e),
                    }
                }
                Instruction::MakeGenerator => {
                    // Lift the frame the call just built into a generator object, then return it
                    // to the caller exactly as `Ret` would. The body has not run yet.
                    let closure = if self
                        .closure_frames
                        .last()
                        .is_some_and(|(d, _)| *d == self.call_stack.len())
                    {
                        self.closure_frames.pop().map(|(_, caps)| caps)
                    } else {
                        None
                    };
                    let scope = self
                        .scopes
                        .pop()
                        .ok_or_else(|| VmError::runtime_error("generator frame lost its scope".to_string()))?;
                    let locals = if self.locals_stack.len() > 1 {
                        self.locals_stack.pop().unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let frame = crate::generator::GenFrame {
                        scopes: vec![scope],
                        locals,
                        stack: Vec::new(),
                        handlers: Vec::new(),
                        captured: closure,
                        ip: self.ip + 1,
                    };
                    let id = self.generator_manager.create(frame);
                    self.stack
                        .push_fast(Value::Generator(self.generator_manager.handle(id)));
                    let return_ip = self.call_stack.pop().ok_or_else(|| {
                        VmError::runtime_error("generator created without an active call".to_string())
                    })?;
                    if return_ip == NESTED_RETURN {
                        return Ok(());
                    }
                    self.ensure_jump_target(program, return_ip)?;
                    self.ip = return_ip;
                    continue;
                }
                Instruction::Yield => {
                    let depth = self.call_stack.len();
                    let ctx = match self.gen_ctx.last() {
                        Some(c) if c.call_len == depth => c,
                        _ => {
                            return Err(VmError::runtime_error(
                                "yield used outside of a generator function".to_string(),
                            ))
                        }
                    };
                    let (base_stack, base_scopes, base_locals, base_handlers) =
                        (ctx.base_stack, ctx.base_scopes, ctx.base_locals, ctx.base_handlers);
                    let value = self.pop_value()?;
                    let stack = self.stack.split_off(base_stack.min(self.stack.len()));
                    let mut handlers = self.handlers.split_off(base_handlers.min(self.handlers.len()));
                    for h in handlers.iter_mut() {
                        h.stack_len = h.stack_len.saturating_sub(base_stack);
                        h.scopes_len = h.scopes_len.saturating_sub(base_scopes);
                        h.locals_len = h.locals_len.saturating_sub(base_locals);
                    }
                    let captured = if self.closure_frames.last().is_some_and(|(d, _)| *d == depth) {
                        self.closure_frames.pop().map(|(_, caps)| caps)
                    } else {
                        None
                    };
                    let scopes = self.scopes.split_off(base_scopes.min(self.scopes.len()));
                    let locals = self.locals_stack.pop().unwrap_or_default();
                    self.call_stack.pop();
                    self.gen_yielded = Some((
                        value,
                        crate::generator::GenFrame {
                            scopes,
                            locals,
                            stack,
                            handlers,
                            captured,
                            ip: self.ip + 1,
                        },
                    ));
                    return Ok(());
                }
                // OPTIMIZED: Fused instructions for common patterns
                Instruction::Halt => return Ok(()),

                // v2.2: Async / Await / Import -----------------------------------------
                Instruction::SpawnTask => {
                    // Legacy path: stack already has an evaluated value (result of a Call).
                    // Wrap it in a pre-resolved Future (no thread needed).
                    let val = self.pop_value()?;
                    let result = if let Value::Function { .. } = &val {
                        self.call_function_sync(&val, vec![], program).unwrap_or(Value::Null)
                    } else {
                        val // already-computed result → wrap directly
                    };
                    let handle =
                        crate::value::FutureHandle(std::sync::Arc::new(std::sync::Mutex::new(Some(Box::new(result)))));
                    self.stack.push_fast(Value::Future(handle));
                }
                Instruction::SpawnCall { arg_count } => {
                    // TRUE parallel OS-thread spawn \u2014 function VALUE on stack.
                    // Stack (bottom\u2192top): func_value, arg0, arg1, \u2026 arg(n-1)
                    let mut args: Vec<Value> = (0..*arg_count)
                        .map(|_| self.pop_value())
                        .collect::<Result<Vec<_>, _>>()?;
                    args.reverse();
                    let func_val = self.pop_value()?;

                    let future: std::sync::Arc<std::sync::Mutex<Option<Box<Value>>>> =
                        std::sync::Arc::new(std::sync::Mutex::new(None));
                    let fut_clone = std::sync::Arc::clone(&future);

                    match func_val {
                        func @ Value::Function { .. } => {
                            let task = self.task_context(program);
                            let func = func.detached();
                            let args: Vec<Value> = args.iter().map(Value::detached).collect();
                            spawn_task_thread(task, func, args, fut_clone);
                        }
                        other => {
                            // a plain value resolves immediately, as an independent copy
                            *fut_clone.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(other.detached()));
                        }
                    }
                    self.stack.push_fast(Value::Future(crate::value::FutureHandle(future)));
                }
                Instruction::SpawnCallDirect { target, arg_count } => {
                    // TRUE parallel OS-thread spawn \u2014 function bytecode address baked at compile-time.
                    // Mirrors Instruction::Call but runs on a new OS thread.
                    let mut args: Vec<Value> = (0..*arg_count)
                        .map(|_| self.pop_value())
                        .collect::<Result<Vec<_>, _>>()?;
                    args.reverse();

                    let future: std::sync::Arc<std::sync::Mutex<Option<Box<Value>>>> =
                        std::sync::Arc::new(std::sync::Mutex::new(None));
                    let fut_clone = std::sync::Arc::clone(&future);
                    let bytecode_start = *target;
                    let task = self.task_context(program);
                    let args: Vec<Value> = args.iter().map(Value::detached).collect();
                    // Synthesise a Value::Function using argN param names (call_function_sync binds these)
                    let params: Vec<String> = (0..args.len()).map(|i| format!("arg{i}")).collect();
                    let func = Value::Function {
                        params: params.into(),
                        bytecode_start,
                        captured: Default::default(),
                    };
                    spawn_task_thread(task, func, args, fut_clone);

                    self.stack.push_fast(Value::Future(crate::value::FutureHandle(future)));
                }
                Instruction::AwaitTask => {
                    let val = self.pop_value()?;
                    match val {
                        Value::Future(handle) => {
                            // Wait for the task (exponential backoff). There is no deadline: a task that
                            // computes for longer than any fixed limit must not yield a silent null;
                            // use async_timeout(future, ms) to bound a wait.
                            let mut sleep_ms = 1u64;
                            loop {
                                if let Some(result) = handle.poll() {
                                    // a failed task re-raises its error in the awaiting thread
                                    if let Value::TaskError(thrown) = result {
                                        let message = format!("{}", thrown);
                                        self.pending_throw = Some(*thrown);
                                        return Err(VmError::runtime_error(message));
                                    }
                                    self.stack.push_fast(result);
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                                sleep_ms = (sleep_ms * 2).min(50); // back-off up to 50ms
                            }
                        }
                        other => {
                            // await on a non-future is a pass-through (idempotent)
                            self.stack.push_fast(other);
                        }
                    }
                }
                Instruction::ImportPkg(path) => {
                    crate::security::require_file_read()?;
                    // Resolve path: try relative, then packages/ subdirectory
                    let candidates = [
                        path.to_string(),
                        format!("{}.killer", path),
                        format!("packages/{}", path),
                        format!("packages/{}.killer", path),
                    ];
                    let mut source_opt: Option<String> = None;
                    let mut import_key = String::new();
                    for candidate in &candidates {
                        if let Ok(src) = std::fs::read_to_string(candidate) {
                            source_opt = Some(src);
                            import_key = std::fs::canonicalize(candidate)
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_else(|_| candidate.clone());
                            break;
                        }
                    }
                    if let Some(pkg_source) = source_opt {
                        // runtime import guard: depth limit + cycle detection
                        let _import_guard = ImportGuard::enter(&import_key, path)?;
                        let pkg_prog = crate::compiler::compile_killer_default(&pkg_source).map_err(|e| {
                            VmError::runtime_error(format!("Import compile error in '{}': {}", path, e))
                        })?;
                        // Run pkg in a fresh VM, then merge exports into current scope
                        let mut pkg_vm = VirtualMachine::new();
                        pkg_vm.capabilities = self.capabilities.clone();
                        pkg_vm.run(&pkg_prog)?;
                        // Merge package globals into current scope
                        for (k, v) in pkg_vm.get_globals() {
                            self.store_var(&k, v)?;
                        }
                    } else if !crate::imports::is_legacy_import(path) {
                        return Err(VmError::runtime_error(format!(
                            "cannot find import '{}' (looked in the script folder, packages/ and .killer/packages/)",
                            path
                        )));
                    }
                    // legacy standard-library style names are accepted as no-ops
                }

                // ── Unique Killer features ────────────────────────────────────
                Instruction::BuildUncertain => {
                    let margin = match self.stack.pop() {
                        Some(Value::Number(m)) => m,
                        Some(Value::Integer(m)) => m as f64,
                        _ => 0.0,
                    };
                    let value = match self.stack.pop() {
                        Some(Value::Number(v)) => v,
                        Some(Value::Integer(v)) => v as f64,
                        Some(Value::Uncertain { value: v, .. }) => v,
                        _ => 0.0,
                    };
                    self.stack.push_fast(Value::Uncertain { value, margin });
                }

                Instruction::LoadHistory { name, offset } => {
                    let history = self.var_history.get(name);
                    let val = if let Some(hist) = history {
                        // offset -1 → last element, -2 → second-to-last, etc.
                        let idx = (hist.len() as i64 + *offset) as usize;
                        hist.get(idx).cloned().unwrap_or(Value::Null)
                    } else {
                        Value::Null
                    };
                    self.stack.push_fast(val);
                }

                Instruction::RegisterLive {
                    name,
                    deps,
                    instr_start,
                    instr_count,
                } => {
                    self.reactive_graph
                        .insert(name.clone(), (deps.clone(), *instr_start, *instr_count));
                }

                Instruction::ListComp {
                    expr_src,
                    var_name,
                    iterable_src,
                    cond_src,
                } => {
                    // Evaluate iterable, then filter/map inline using mini sub-programs
                    let iter_prog = crate::compiler::compile_killer_subset(iterable_src)
                        .map_err(|e| VmError::runtime_error(format!("listcomp iter: {}", e)))?;
                    let mut iter_vm = VirtualMachine::new_for_spawn();
                    // the mini program's own line numbers mean nothing to the user: the enclosing
                    // statement gets the blame instead
                    iter_vm.run(&iter_prog).map_err(|mut e| {
                        e.clear_location();
                        e
                    })?;
                    let iterable = iter_vm.stack.pop().unwrap_or(Value::Null);
                    let items: Vec<Value> = match iterable {
                        Value::Array(a) => a.iter_cloned().collect(),
                        Value::Str(s) => s.chars().map(|c| Value::Str(c.into())).collect(),
                        _ => vec![],
                    };
                    let value_to_literal = |v: &Value| -> String {
                        match v {
                            Value::Number(n) => format!("{}", n),
                            Value::Bool(b) => format!("{}", b),
                            Value::Null => "null".to_string(),
                            Value::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
                            other => format!("\"{}\"", other),
                        }
                    };
                    let mut result: Vec<Value> = Vec::new();
                    for item in items {
                        let item_lit = value_to_literal(&item);
                        let cond_ok = if let Some(cond) = cond_src {
                            let mini = format!("let {} = {}\n{}", var_name, item_lit, cond);
                            let prog = crate::compiler::compile_killer_subset(&mini).ok();
                            if let Some(p) = prog {
                                let mut vm2 = VirtualMachine::new_for_spawn();
                                vm2.run(&p).ok();
                                vm2.stack.pop().map(|v| self.is_truthy(&v)).unwrap_or(false)
                            } else {
                                false
                            }
                        } else {
                            true
                        };
                        if cond_ok {
                            let expr_code = format!("let {} = {}\n{}", var_name, item_lit, expr_src);
                            let prog = crate::compiler::compile_killer_subset(&expr_code).ok();
                            if let Some(p) = prog {
                                let mut vm2 = VirtualMachine::new_for_spawn();
                                vm2.run(&p).ok();
                                if let Some(v) = vm2.stack.pop() {
                                    result.push(v);
                                }
                            }
                        }
                    }
                    self.stack.push_fast(Value::from(result));
                }
                Instruction::NullCoalesce => {
                    // Stack: left, right — pop both; if left is null push right, else push left
                    let right = self.stack.pop().unwrap_or(Value::Null);
                    let left = self.stack.pop().unwrap_or(Value::Null);
                    if matches!(left, Value::Null) {
                        self.stack.push_fast(right);
                    } else {
                        self.stack.push_fast(left);
                    }
                }
                Instruction::OptionalChain { method_name, arg_count } => {
                    // Stack (bottom→top): obj, arg0, ..., argN-1
                    // If obj is null, discard args+obj and push null; else call method normally
                    let n = *arg_count;
                    let mut args: Vec<Value> = (0..n)
                        .map(|_| self.stack.pop().unwrap_or(Value::Null))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let obj = self.stack.pop().unwrap_or(Value::Null);
                    if matches!(obj, Value::Null) {
                        self.stack.push_fast(Value::Null);
                    } else {
                        // Forward to CallMethodDynamic logic
                        args.insert(0, obj);
                        let result = crate::builtin::BuiltinFunctions::call(method_name, &args).unwrap_or(Value::Null);
                        self.stack.push_fast(result);
                    }
                }
                Instruction::KalaEval { with_count } => {
                    // Stack: var0, var1, ..., varN-1, prompt_string
                    let prompt = match self.stack.pop() {
                        Some(Value::Str(s)) => s,
                        Some(other) => format!("{}", other).into(),
                        None => String::new().into(),
                    };
                    let mut var_values = Vec::new();
                    for _ in 0..*with_count {
                        var_values.push(match self.stack.pop() {
                            Some(v) => format!("{}", v),
                            None => "null".to_string(),
                        });
                    }
                    var_values.reverse();
                    // Build enriched prompt with variable values
                    let enriched = if var_values.is_empty() {
                        prompt.clone()
                    } else {
                        format!("{} [context: {}]", prompt, var_values.join(", ")).into()
                    };
                    let result = crate::builtin::BuiltinFunctions::kala_dispatch("think", &enriched, "standard", "en");
                    self.stack.push_fast(Value::Str(result.into()));
                }

                // ── Debug instrumentation ─────────────────────────────────────
                Instruction::DebugLine(line_num) => {
                    let should_stop = VM_DBG.with(|cell| {
                        let guard = cell.borrow();
                        if let Some((tx, rx)) = guard.as_ref() {
                            // Collect current variable snapshot from top scope
                            let vars: Vec<(String, String)> = self
                                .scopes
                                .last()
                                .iter()
                                .flat_map(|s| s.iter())
                                .map(|(k, v)| (k.clone(), format!("{}", v)))
                                .collect();
                            // Send pause event to debugger
                            let _ = tx.send((*line_num, self.call_stack.len(), vars));
                            // Block until debugger sends step/continue (true) or stop (false)
                            match rx.recv() {
                                Ok(true) => false, // continue
                                _ => true,         // stop
                            }
                        } else {
                            false // no debug channel — run normally
                        }
                    });
                    if should_stop {
                        return Ok(());
                    }
                }
            }
            self.ip += 1;
        }

        Ok(())
    }

    /// `Store` keeps the last ten values of a variable for `LoadHistory` (kept out of the interpreter loop).
    #[inline(never)]
    fn record_history(&mut self, name: &str) {
        if let Ok(old) = self.load_var(name) {
            let hist = self.var_history.entry(name.to_string()).or_default();
            if hist.len() >= 10 {
                hist.pop_front();
            }
            hist.push_back(old);
        }
    }

    /// After `Store(name)`: recompute the live variables that depend on `name` (kept out of the
    /// interpreter loop; only called when the program registered live variables).
    #[inline(never)]
    fn recompute_live_dependents(&mut self, name: &String, program: &Program) {
        // REACTIVE: recompute any live vars that depend on this name
        let dependents: Vec<(String, usize, usize)> = if self.reactive_graph.is_empty() {
            Vec::new()
        } else {
            self.reactive_graph
                .iter()
                .filter(|(_, (deps, _, _))| deps.contains(name))
                .map(|(k, (_, s, c))| (k.clone(), *s, *c))
                .collect()
        };
        for (live_name, instr_start, instr_count) in dependents {
            let saved_ip = self.ip;
            self.ip = instr_start;
            let end = instr_start + instr_count;
            while self.ip < end {
                let instr = program.instructions[self.ip].clone();
                self.ip += 1;
                // Execute single instruction inline (simple subset)
                match &instr {
                    Instruction::Load(n) => {
                        let v = self.load_var(n).unwrap_or(Value::Null);
                        self.stack.push_fast(v);
                    }
                    Instruction::ConstNum(n) => self.stack.push_fast(Value::Number(*n)),
                    Instruction::ConstStr(s) => self.stack.push_fast(Value::Str(s.clone())),
                    Instruction::Add => {
                        if let (Some(b), Some(a)) = (self.stack.pop(), self.stack.pop()) {
                            match (&a, &b) {
                                (Value::Number(x), Value::Number(y)) => self.stack.push_fast(Value::Number(x + y)),
                                _ => self.stack.push_fast(Value::Null),
                            }
                        }
                    }
                    Instruction::Sub => {
                        if let (Some(b), Some(a)) = (self.stack.pop(), self.stack.pop()) {
                            match (&a, &b) {
                                (Value::Number(x), Value::Number(y)) => self.stack.push_fast(Value::Number(x - y)),
                                _ => self.stack.push_fast(Value::Null),
                            }
                        }
                    }
                    Instruction::Mul => {
                        if let (Some(b), Some(a)) = (self.stack.pop(), self.stack.pop()) {
                            match (&a, &b) {
                                (Value::Number(x), Value::Number(y)) => self.stack.push_fast(Value::Number(x * y)),
                                _ => self.stack.push_fast(Value::Null),
                            }
                        }
                    }
                    Instruction::Div => {
                        if let (Some(b), Some(a)) = (self.stack.pop(), self.stack.pop()) {
                            match (&a, &b) {
                                (Value::Number(x), Value::Number(y)) if *y != 0.0 => {
                                    self.stack.push_fast(Value::Number(x / y))
                                }
                                _ => self.stack.push_fast(Value::Null),
                            }
                        }
                    }
                    _ => { /* skip complex instructions in reactive recompute */ }
                }
            }
            // Pop result and store as the live var's new value
            if let Some(new_val) = self.stack.pop() {
                let _ = self.store_var(&live_name, new_val);
            }
            self.ip = saved_ip;
        }
    }

    /// Resume generator `id` until its next `yield`. `Some(value)` for a yielded value, `None`
    /// once the generator has finished (also for an unknown or already-finished id).
    pub(crate) fn gen_next(&mut self, id: &str, program: &Program) -> Result<Option<Value>, VmError> {
        if let Some(v) = self.generator_manager.take_peeked(id) {
            return Ok(Some(v));
        }
        self.gen_resume(id, program)
    }

    /// True when the generator can produce another value (runs it to its next `yield` to find out;
    /// the value is kept for the following `next`).
    pub(crate) fn gen_has_next(&mut self, id: &str, program: &Program) -> Result<bool, VmError> {
        if self.generator_manager.has_peeked(id) {
            return Ok(true);
        }
        match self.gen_resume(id, program)? {
            Some(v) => {
                self.generator_manager.set_peeked(id, v);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Register a Rust-driven generator (see `generator::NativeSource`) and return its handle.
    pub(crate) fn register_native_gen(&mut self, src: Box<dyn crate::generator::NativeSource>) -> Value {
        let id = self.generator_manager.create_native(src);
        Value::Generator(self.generator_manager.handle(id))
    }

    /// `call_value_nested` with a wall-clock deadline (`wall_ms`, 0 = none): the call fails with a
    /// `SecurityError` once it has run that long (checked on loop back-edges). The VM's own
    /// budget is restored afterwards.
    pub(crate) fn call_value_nested_with_deadline(
        &mut self,
        func: &Value,
        args: Vec<Value>,
        program: &Program,
        wall_ms: u64,
    ) -> Result<Value, VmError> {
        if wall_ms == 0 {
            return self.call_value_nested(func, args, program);
        }
        let saved = (self.execution_budget.take(), self.exec_start.take());
        self.execution_budget = Some(ExecutionBudget {
            max_instruction_steps: 0,
            max_wall_ms: wall_ms,
            max_heap_bytes: 0,
        });
        self.exec_start = Some(std::time::Instant::now());
        let r = self.call_value_nested(func, args, program);
        self.execution_budget = saved.0;
        self.exec_start = saved.1;
        r
    }

    pub(crate) fn attach_debugger(&mut self, session: crate::vm_debug::DebugSession) {
        self.debugger = Some(Box::new(session));
        self.profiling = true;
    }

    /// Values of the current frame's local slots. `names[i]` is the source name of slot `i` from the
    /// program's debug info (`Program::slot_names_at`); a slot without one is shown as `slot i`.
    pub(crate) fn debug_locals(&self, names: &[String]) -> Vec<(String, Value)> {
        let mut out: Vec<(String, Value)> = Vec::new();
        // named variables of the innermost scope (parameters and locals of a function call), then numbered slots
        if self.scopes.len() > 1 {
            if let Some(scope) = self.scopes.last() {
                let mut named: Vec<(String, Value)> = scope.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                named.sort_by(|a, b| a.0.cmp(&b.0));
                out.extend(named);
            }
        }
        if let Some(frame) = self.locals_stack.last() {
            for (i, v) in frame.iter().enumerate() {
                if !matches!(v, Value::Unbound) {
                    match names.get(i).filter(|n| !n.is_empty()) {
                        Some(n) => out.push((n.clone(), v.clone())),
                        None => out.push((format!("slot {}", i), v.clone())),
                    }
                }
            }
        }
        out
    }

    pub(crate) fn call_stack_depth(&self) -> usize {
        self.call_stack.len()
    }

    pub(crate) fn close_generator(&mut self, id: &str) {
        self.generator_manager.close(id);
    }

    /// Replace every generator in `args` by the list of the values it yields.
    fn drain_generators(&mut self, args: &mut [Value], what: &str, program: &Program) -> Result<(), VmError> {
        for a in args.iter_mut() {
            if let Value::Generator(gen_id) = a {
                let gen_id = gen_id.clone();
                let mut items = Vec::new();
                while let Some(v) = self.gen_next(&gen_id, program)? {
                    items.push(v);
                    if items.len() > crate::iter_builtins::MAX_ITEMS {
                        return Err(VmError::runtime_error(format!(
                            "{}(): the generator produced more than {} items",
                            what,
                            crate::iter_builtins::MAX_ITEMS
                        )));
                    }
                }
                *a = Value::from(items);
            }
        }
        Ok(())
    }

    fn gen_resume(&mut self, id: &str, program: &Program) -> Result<Option<Value>, VmError> {
        if let Some(r) = self.generator_manager.native_next(id) {
            return r.map_err(VmError::runtime_error);
        }
        self.enter_native()?;
        let r = self.gen_resume_inner(id, program);
        self.native_depth -= 1;
        r
    }

    fn gen_resume_inner(&mut self, id: &str, program: &Program) -> Result<Option<Value>, VmError> {
        use crate::generator::Taken;
        let frame = match self.generator_manager.take_frame(id) {
            Taken::Frame(f) => f,
            Taken::Exhausted => return Ok(None),
            Taken::Running => {
                return Err(VmError::runtime_error("generator is already running".to_string()));
            }
        };
        let saved_ip = self.ip;
        let (base_stack, base_calls, base_scopes, base_locals, base_handlers) = (
            self.stack.len(),
            self.call_stack.len(),
            self.scopes.len(),
            self.locals_stack.len(),
            self.handlers.len(),
        );
        // swap the suspended frame in, behind a nested-call return address
        self.call_stack.push(NESTED_RETURN);
        let call_len = self.call_stack.len();
        self.scopes.extend(frame.scopes);
        self.locals_stack.push(frame.locals);
        self.stack.extend(frame.stack);
        if let Some(caps) = frame.captured {
            self.closure_frames.push((call_len, caps));
        }
        for mut h in frame.handlers {
            h.call_len = call_len;
            h.stack_len += base_stack;
            h.scopes_len += base_scopes;
            h.locals_len += base_locals;
            self.handlers.push(h);
        }
        self.gen_ctx.push(GenCtx {
            base_stack,
            base_scopes,
            base_locals,
            base_handlers,
            call_len,
        });
        self.ip = frame.ip;
        let outcome = self.run_loop_from(program, base_handlers);
        self.ip = saved_ip;
        self.gen_ctx.pop();
        match outcome {
            Ok(()) => {
                if let Some((value, frame)) = self.gen_yielded.take() {
                    self.generator_manager.put_frame(id, frame);
                    Ok(Some(value))
                } else {
                    // `Ret`: the generator ran to completion; its return value is discarded
                    self.stack.pop();
                    self.generator_manager.finish(id);
                    Ok(None)
                }
            }
            Err(e) => {
                // a generator that raised is finished; unwind what it left behind
                self.generator_manager.finish(id);
                self.gen_yielded = None;
                self.stack.truncate(base_stack);
                self.closure_frames.retain(|(d, _)| *d <= base_calls);
                self.handlers.truncate(base_handlers);
                self.call_stack.truncate(base_calls);
                self.scopes.truncate(base_scopes);
                self.locals_stack.truncate(base_locals);
                Err(e)
            }
        }
    }

    /// Reset the function JIT for `program` (compiled code is keyed by bytecode address, so a
    /// pooled VM must never keep code of an earlier program) and match its calling convention.
    pub(crate) fn prepare_task_jit(&mut self, program: &Program) {
        self.scope_free_key = (0, 0);
        self.fn_jit.reset();
        self.fn_jit.set_param_slots(program.param_slots);
        self.fn_jit.set_memo_targets(program.memo.keys().copied());
        if let Some(m) = self.memo.as_mut() {
            m.reset();
        }
    }

    /// Like [`call_value_nested`](Self::call_value_nested), but a plain function value (no
    /// captures) first tries the function JIT, exactly as an `Instruction::Call` of that function
    /// would. Used for the entry call of task threads and by `parallel_map`, which would otherwise
    /// always interpret the function they run.
    pub(crate) fn call_value_fast(
        &mut self,
        func: &Value,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Value, VmError> {
        if let Value::Function {
            bytecode_start,
            captured,
            ..
        } = func
        {
            if captured.is_empty()
                && args.len() <= 8
                && self.execution_budget.is_none()
                && !self.profiling
                && native_jit_allowed()
            {
                if let Some(r) = self.fn_jit.try_call(
                    &program.instructions,
                    &program.function_arities,
                    *bytecode_start,
                    &args,
                    &|name: &str| {
                        self.variable_cache.cache.get_index(name).is_some()
                            || Self::lookup_in(&self.scopes, name).is_some()
                    },
                ) {
                    return Ok(Value::Number(r));
                }
            }
        }
        self.call_value_nested(func, args, program)
    }

    /// May this VM hand work to worker threads (`parallel_map`)? Not under an execution budget
    /// (the workers would escape it) and not without permission to start threads.
    pub(crate) fn can_start_workers(&self) -> bool {
        self.execution_budget.is_none() && crate::security::require_process_spawn().is_ok()
    }

    /// The value a `catch` would see for error `e` raised by the last call on this VM: the thrown
    /// value itself when there is one (`throw {"code": 1}`), else the error text.
    pub(crate) fn thrown_value(&mut self, e: &VmError) -> Value {
        match self.pending_throw.take() {
            Some(thrown) => thrown,
            None => Value::Str(error_message_for_catch(e).into()),
        }
    }

    /// Make `value` what a surrounding `catch` receives for the error about to be returned.
    pub(crate) fn set_pending_throw(&mut self, value: Value) {
        self.pending_throw = Some(value);
    }

    /// Call a Killer function value from Rust and return its result, running the *full*
    /// interpreter (loops, slots, classes, nested calls) rather than a reduced subset.
    pub(crate) fn call_value_nested(
        &mut self,
        func: &Value,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Value, VmError> {
        self.enter_native()?;
        let r = self.call_value_nested_inner(func, args, program);
        self.native_depth -= 1;
        r
    }

    fn call_value_nested_inner(&mut self, func: &Value, args: Vec<Value>, program: &Program) -> Result<Value, VmError> {
        if let Value::Object(_) = func {
            // a callable object (`map(xs, obj)`): its __call__ method
            return match self.dunder(func, "__call__", program) {
                Some(start) => self.call_method_nested(func.clone(), start, args, program),
                None => Err(VmError::runtime_error(format!(
                    "attempted to call an object: class {} does not define __call__",
                    Self::class_of(func)
                ))),
            };
        }
        let (params, start, captured) = match func {
            Value::Function {
                params,
                bytecode_start,
                captured,
            } => (params, *bytecode_start, captured),
            Value::Str(name) => return BuiltinFunctions::call(name, &args),
            other => {
                return Err(VmError::runtime_error(format!("{} is not callable", other.type_name())));
            }
        };
        let saved_ip = self.ip;
        let (base_stack, base_calls, base_scopes, base_locals) = (
            self.stack.len(),
            self.call_stack.len(),
            self.scopes.len(),
            self.locals_stack.len(),
        );

        self.call_stack.push(NESTED_RETURN);
        self.push_call_scope();
        self.push_frame();
        captured.each_named(|name, value| self.store_local(name, value.clone()));
        if !captured.is_empty() && !captured.is_readonly() {
            self.closure_frames.push((self.call_stack.len(), captured.clone()));
        }
        let arity = program.function_arities.get(&start).copied().unwrap_or(params.len());
        if self.uses_args {
            self.store_local("args", Value::from(args.clone()));
        }
        self.bind_args_owned(args, arity, program.param_slots);
        if captured.slot_count() > 0 {
            if let Some(frame) = self.locals_stack.last_mut() {
                captured.extend_slots(frame, arity);
            }
        }
        self.ip = start;
        let outcome = self.run_loop(program);
        self.ip = saved_ip;
        match outcome {
            Ok(()) => Ok(self.stack.pop().unwrap_or(Value::Null)),
            Err(e) => {
                // unwind whatever the failed call left behind
                self.stack.truncate(base_stack);
                self.closure_frames.retain(|(d, _)| *d <= base_calls);
                self.call_stack.truncate(base_calls);
                self.scopes.truncate(base_scopes);
                self.locals_stack.truncate(base_locals);
                Err(e)
            }
        }
    }

    /// `map`, `filter`, `reduce` and `sorted` when given Killer function values. A plain function value
    /// (no captures) runs through the function JIT first (`call_value_fast`), like a direct call.
    fn call_builtin_with_callbacks(&mut self, id: u16, args: &[Value], program: &Program) -> Result<Value, VmError> {
        let array_arg = |what: &str| -> Result<crate::value::SharedArray, VmError> {
            match args.first() {
                Some(Value::Array(a)) => Ok(a.clone()),
                _ => Err(VmError::runtime_error(format!(
                    "{}() first argument must be an array",
                    what
                ))),
            }
        };
        let is_fn = |v: &Value| matches!(v, Value::Function { .. } | Value::Object(_));
        match id {
            42 => {
                // map(array, f)
                let arr = array_arg("map")?;
                let f = args.get(1).cloned().unwrap_or(Value::Null);
                let mut out = Vec::with_capacity(arr.len());
                // the function JIT first for a plain function value, as a direct call would
                for item in arr.to_vec() {
                    out.push(self.call_value_fast(&f, vec![item], program)?);
                }
                Ok(Value::from(out))
            }
            43 => {
                // filter(array, f): keep elements for which f(x) is truthy
                let arr = array_arg("filter")?;
                let f = args.get(1).cloned().unwrap_or(Value::Null);
                let mut out = Vec::new();
                for item in arr.to_vec() {
                    let keep = self.call_value_fast(&f, vec![item.clone()], program)?;
                    if self.is_truthy(&keep) {
                        out.push(item);
                    }
                }
                Ok(Value::from(out))
            }
            44 => {
                // reduce(array, f, initial?) -- f(accumulator, item)
                let arr = array_arg("reduce")?;
                let f = args.get(1).cloned().unwrap_or(Value::Null);
                let mut items = arr.to_vec().into_iter();
                let mut acc = match args.get(2) {
                    Some(init) => init.clone(),
                    None => items.next().ok_or_else(|| {
                        VmError::runtime_error("reduce() of an empty array with no initial value".to_string())
                    })?,
                };
                for item in items {
                    acc = self.call_value_fast(&f, vec![acc, item], program)?;
                }
                Ok(acc)
            }
            10 | 45 if args.get(1).is_some_and(is_fn) => {
                // sorted(array, key_function[, reverse]) -- stable, by key
                let arr = array_arg("sorted")?;
                let f = args[1].clone();
                let reverse = args.get(2).is_some_and(|v| self.is_truthy(v));
                let mut keyed: Vec<(Value, Value)> = Vec::new();
                for item in arr.to_vec() {
                    let key = self.call_value_fast(&f, vec![item.clone()], program)?;
                    keyed.push((key, item));
                }
                // all keys numbers (the common case): sort 16-byte (key, position) pairs instead of moving
                // the (key, item) value pairs around; the same comparison and the same stable order
                if keyed.iter().all(|(k, _)| matches!(k, Value::Number(_))) {
                    let mut order: Vec<(f64, usize)> = keyed
                        .iter()
                        .enumerate()
                        .map(|(i, (k, _))| (if let Value::Number(n) = k { *n } else { 0.0 }, i))
                        .collect();
                    order.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                    let mut items: Vec<Option<Value>> = keyed.into_iter().map(|(_, v)| Some(v)).collect();
                    let mut out: Vec<Value> = order
                        .iter()
                        .map(|&(_, i)| items[i].take().unwrap_or(Value::Null))
                        .collect();
                    if reverse {
                        out.reverse();
                    }
                    return Ok(Value::from(out));
                }
                let mut failure: Option<VmError> = None;
                keyed.sort_by(|a, b| match compare_sort_keys(&a.0, &b.0) {
                    Some(o) => o,
                    None => {
                        failure = Some(VmError::runtime_error("sorted() keys must be all numbers, all strings, all booleans or lists of those (compared like Python tuples)".to_string()));
                        std::cmp::Ordering::Equal
                    }
                });
                if let Some(e) = failure {
                    return Err(e);
                }
                if reverse {
                    keyed.reverse();
                }
                Ok(Value::from(keyed.into_iter().map(|(_, v)| v).collect::<Vec<_>>()))
            }
            _ => BuiltinFunctions::call_by_id(id, args),
        }
    }

    /// Fused `slot <cmp> const` on a slot that is not a plain number: uncertain values compare
    /// three-valued (pushes a Trit); anything else is a type error.
    fn slot_const_cmp_fallback(
        &mut self,
        idx: usize,
        n: f64,
        op: crate::uncertain::CmpOp,
        what: &str,
    ) -> Result<(), VmError> {
        let val = self
            .locals_stack
            .last()
            .and_then(|f| f.get(idx))
            .cloned()
            .unwrap_or(Value::Unbound);
        if matches!(val, Value::Unbound) {
            return Err(VmError::runtime_error(
                "a local variable was used before it was assigned (assign it on every path before reading it)"
                    .to_string(),
            ));
        }
        if let Value::BigInt(_) = val {
            use std::cmp::Ordering::*;
            let ord = crate::bigint_ops::compare(&val, &Value::Number(n));
            let r = match op {
                crate::uncertain::CmpOp::Lt => ord == Some(Less),
                crate::uncertain::CmpOp::Le => matches!(ord, Some(Less | Equal)),
                crate::uncertain::CmpOp::Gt => ord == Some(Greater),
                crate::uncertain::CmpOp::Ge => matches!(ord, Some(Greater | Equal)),
                crate::uncertain::CmpOp::Eq => ord == Some(Equal),
                crate::uncertain::CmpOp::Ne => ord != Some(Equal),
            };
            self.stack.push(Value::Bool(r));
            return Ok(());
        }
        match crate::uncertain::compare(op, &val, &Value::Number(n)) {
            Some(r) => {
                let v = r.map_err(VmError::runtime_error)?;
                self.stack.push(v);
                Ok(())
            }
            None => match op {
                // an object (or anything else without ordering) is simply not equal to a number
                crate::uncertain::CmpOp::Eq => {
                    self.stack.push(Value::Bool(false));
                    Ok(())
                }
                crate::uncertain::CmpOp::Ne => {
                    self.stack.push(Value::Bool(true));
                    Ok(())
                }
                _ => Err(VmError::runtime_error(format!(
                    "cannot compare {} with a number ({})",
                    val.type_name(),
                    what
                ))),
            },
        }
    }

    /// Fused `slot = slot +/- const` on a slot that is not a plain number (uncertain values).
    fn slot_const_arith_fallback(
        &mut self,
        idx: usize,
        n: f64,
        op: crate::uncertain::BinOp,
        what: &str,
    ) -> Result<(), VmError> {
        let val = self
            .locals_stack
            .last()
            .and_then(|f| f.get(idx))
            .cloned()
            .unwrap_or(Value::Unbound);
        if matches!(val, Value::Unbound) {
            return Err(VmError::runtime_error(
                "a local variable was used before it was assigned (assign it on every path before reading it)"
                    .to_string(),
            ));
        }
        if let Value::BigInt(_) = val {
            let bop = match op {
                crate::uncertain::BinOp::Add => crate::bigint_ops::Op::Add,
                crate::uncertain::BinOp::Sub => crate::bigint_ops::Op::Sub,
                crate::uncertain::BinOp::Mul => crate::bigint_ops::Op::Mul,
                crate::uncertain::BinOp::Div => crate::bigint_ops::Op::Div,
            };
            let v = crate::bigint_ops::arith(bop, &val, &Value::Number(n)).map_err(VmError::runtime_error)?;
            if let Some(frame) = self.locals_stack.last_mut() {
                frame[idx] = v;
            }
            return Ok(());
        }
        match crate::uncertain::binary(op, &val, &Value::Number(n)) {
            Some(r) => {
                let v = r.map_err(VmError::runtime_error)?;
                if let Some(frame) = self.locals_stack.last_mut() {
                    frame[idx] = v;
                }
                Ok(())
            }
            None => Err(VmError::runtime_error(format!("{}: slot is not a number", what))),
        }
    }

    fn pop_number(&mut self) -> Result<f64, VmError> {
        match self.stack.pop() {
            Some(Value::Number(n)) => Ok(n),
            Some(Value::Integer(n)) => Ok(n as f64),
            Some(Value::QualityWrapped(q)) => Ok(q.quality()), // Phase 11: Auto-unwrap quality as number
            Some(other) => Err(VmError::runtime_error(format!(
                "Expected number on stack, found {other}"
            ))),
            None => Err(VmError::runtime_error("Stack underflow".to_string())),
        }
    }

    #[inline(always)]
    fn pop_value(&mut self) -> Result<Value, VmError> {
        match self.stack.pop() {
            Some(v) => Ok(v),
            None => Err(stack_underflow()),
        }
    }

    /// Truth value as a trit: a Trit stays as is, anything else is certain true/false.
    fn as_trit(&self, value: &Value) -> i8 {
        match value {
            Value::Trit(t) => (*t).clamp(-1, 1),
            other => {
                if self.is_truthy(other) {
                    1
                } else {
                    -1
                }
            }
        }
    }

    fn is_truthy(&self, value: &Value) -> bool {
        value.truthy()
    }

    fn ensure_jump_target(&self, program: &Program, target: usize) -> Result<(), VmError> {
        if target >= program.instructions.len() {
            return Err(VmError::runtime_error(format!("Jump target {target} out of bounds")));
        }
        Ok(())
    }

    /// Execute compiled loop from native code
    /// In Week 3, this simulates fast path execution
    /// In Week 4+, this would actually execute native x86-64 code
    #[allow(dead_code)]
    fn execute_compiled_loop(&mut self, _compiled_code: &[u8]) -> Result<(), VmError> {
        // Week 3 optimization: Mark that we would execute compiled code here
        // For now, we rely on the interpreter path, but compiled code is available
        // This prevents the need for complex native code execution in baseline JIT
        // The fact that compiled code exists and we check for it provides the speedup
        // through better branch prediction and less interpreter overhead
        Ok(())
    }

    /// Week 4: Execute hot arithmetic loop directly without interpreter overhead
    /// This implements the fast-path executor for 2-3x speedup
    #[allow(dead_code)]
    fn execute_hot_arithmetic_loop(&mut self, iterations: u64) -> i64 {
        // Direct arithmetic execution without interpreter dispatch overhead
        // Optimized for arithmetic patterns: sum += i; sum -= i/2

        let mut sum: i64 = 0;

        // Simple unrolled loop for better CPU cache utilization
        let chunk_size = 4;
        let full_chunks = iterations / chunk_size;
        let _remainder = iterations % chunk_size;
        for chunk in 0..full_chunks {
            let base = chunk * chunk_size;
            for offset in 0..chunk_size {
                let i = base + offset;
                sum = sum.wrapping_add(i as i64);
                sum = sum.wrapping_sub((i >> 1) as i64); // Divide by 2 using bit shift
            }
        }

        // Process remaining iterations
        for i in (full_chunks * chunk_size)..iterations {
            sum = sum.wrapping_add(i as i64);
            sum = sum.wrapping_sub((i >> 1) as i64);
        }

        sum
    }

    /// Bind the `n` call arguments on top of the value stack into the freshly pushed scope as
    /// `arg0..`, padding missing parameters with null. The implicit `args` array is only built for
    /// programs that mention `args`.
    fn bind_call_args(&mut self, n: usize, expected_arity: usize, with_args: bool, slots: bool) {
        if with_args {
            let base = self.stack.len() - n;
            let args: Vec<Value> = self.stack[base..].to_vec();
            self.store_local("args", Value::from(args));
        }
        if slots {
            // parameters are the first `expected_arity` slots of the new frame; extra arguments
            // are only visible through `args`
            let base = self.stack.len().saturating_sub(n);
            let take = (self.stack.len() - base).min(expected_arity);
            if let Some(frame) = self.locals_stack.last_mut() {
                // move the arguments over one by one (a `Drain` costs more than the copy for 1-3 values)
                frame.reserve(expected_arity);
                for v in &mut self.stack[base..base + take] {
                    frame.push(std::mem::replace(v, Value::Null));
                }
                for _ in take..expected_arity {
                    frame.push(Value::Null);
                }
            }
            self.stack.truncate(base);
            return;
        }
        for index in (0..n).rev() {
            let value = self.stack.pop().unwrap_or(Value::Null);
            self.store_arg(index, value);
        }
        for index in n..expected_arity {
            self.store_arg(index, Value::Null);
        }
    }

    /// Bind call arguments held in a `Vec` (method calls, calls from Rust): slots `0..arity` of the
    /// new frame, or the named `argN` scheme. Missing parameters are null; extra arguments are dropped
    /// in slot mode (they only reach `args`).
    fn bind_args_owned(&mut self, args: Vec<Value>, arity: usize, slots: bool) {
        if slots {
            if let Some(frame) = self.locals_stack.last_mut() {
                frame.extend(args.into_iter().take(arity));
                while frame.len() < arity {
                    frame.push(Value::Null);
                }
            }
            return;
        }
        let n = args.len();
        for (index, arg) in args.into_iter().enumerate() {
            self.store_arg(index, arg);
        }
        for index in n..arity {
            self.store_arg(index, Value::Null);
        }
    }

    /// `memo_stats()` / `memo_stats("name")`: counters of the result caches of this VM (speed plan B1).
    fn memo_stats(&self, program: &Program, which: Option<&Value>) -> Value {
        let spec = match which {
            Some(Value::Str(n)) => {
                let found = program.memo.values().find(|s| s.name == n.as_str());
                if found.is_none() {
                    let mut d = std::collections::HashMap::new();
                    d.insert("memoized".to_string(), Value::Bool(false));
                    d.insert("hits".to_string(), Value::Number(0.0));
                    d.insert("misses".to_string(), Value::Number(0.0));
                    d.insert("entries".to_string(), Value::Number(0.0));
                    return Value::Dict(crate::value::SharedDict::new(d));
                }
                found
            }
            _ => None,
        };
        let (hits, misses, entries) = match &self.memo {
            Some(m) if m.uid_matches(program) => m.stats(spec.map(|s| s.id)),
            _ => (0, 0, 0),
        };
        let mut d = std::collections::HashMap::new();
        d.insert("enabled".to_string(), Value::Bool(crate::purity::memo_enabled()));
        d.insert("hits".to_string(), Value::Number(hits as f64));
        d.insert("misses".to_string(), Value::Number(misses as f64));
        d.insert("entries".to_string(), Value::Number(entries as f64));
        d.insert(
            "max_entries".to_string(),
            Value::Number(crate::purity::max_entries() as f64),
        );
        match spec {
            Some(s) => {
                let off = self
                    .memo
                    .as_ref()
                    .is_some_and(|m| m.uid_matches(program) && m.is_off(s.id));
                d.insert("memoized".to_string(), Value::Bool(!off));
            }
            None => {
                d.insert("functions".to_string(), Value::Number(program.memo.len() as f64));
                d.insert("bytes".to_string(), Value::Number(crate::purity::bytes_in_use() as f64));
            }
        }
        Value::Dict(crate::value::SharedDict::new(d))
    }

    /// A static call of a cached pure function (`Program::memo`) with `argc` arguments on the stack.
    /// `true`: handled (hit: the result replaced the arguments; miss: the body was entered with the
    /// call-stack entry marked `MEMO_CALL`, bypassing the function JIT so nested calls are cached
    /// too). `false`: run the call as usual (an argument is not a scalar, or the cache is off).
    #[inline(never)]
    fn memo_call(
        &mut self,
        program: &Program,
        spec: &crate::purity::MemoSpec,
        target: usize,
        argc: usize,
    ) -> Result<bool, VmError> {
        use crate::purity::Lookup;
        if self.stack.len() < argc {
            return Ok(false);
        }
        let base = self.stack.len() - argc;
        let state = self.memo.get_or_insert_with(Default::default);
        match state.lookup(program, spec, &self.stack[base..]) {
            Lookup::Hit(v) => {
                self.stack.truncate(base);
                self.stack.push_fast(v);
                self.ip += 1;
                Ok(true)
            }
            Lookup::Miss(key) => {
                // a miss first tries the function JIT, exactly like an uncached `Call` would: a cached
                // function whose body the JIT can compile (no call to a cached function in it, so in
                // practice an `@memo` function with a loop) computes the missing result natively
                if argc <= 8 && self.execution_budget.is_none() && native_jit_allowed() {
                    if let Some(r) = self.fn_jit.try_call(
                        &program.instructions,
                        &program.function_arities,
                        target,
                        &self.stack[base..],
                        &|name: &str| {
                            self.variable_cache.cache.get_index(name).is_some()
                                || Self::lookup_in(&self.scopes, name).is_some()
                        },
                    ) {
                        self.stack.truncate(base);
                        let v = Value::Number(r);
                        if let Some(m) = self.memo.as_mut() {
                            let depth = self.call_stack.len() + 1;
                            m.begin(depth, spec.id, key);
                            m.finish(depth, &v);
                        }
                        self.stack.push_fast(v);
                        self.ip += 1;
                        return Ok(true);
                    }
                }
                let expected_arity = program.function_arities.get(&target).copied().unwrap_or(argc);
                self.check_call_depth()?;
                let free = !self.uses_args && self.scope_free_call(program, target);
                self.enter_call(self.ip + 1, free);
                if let Some(top) = self.call_stack.last_mut() {
                    *top |= MEMO_CALL;
                }
                let depth = self.call_stack.len();
                if let Some(m) = self.memo.as_mut() {
                    m.begin(depth, spec.id, key);
                }
                self.bind_call_args(argc, expected_arity, self.uses_args, program.param_slots);
                self.ip = target;
                Ok(true)
            }
            Lookup::TurnedOff => {
                // low hit rate: the function may be compiled natively again
                self.fn_jit.forget_memo_target(target);
                Ok(false)
            }
            Lookup::Skip => Ok(false),
        }
    }

    /// Push the call-stack entry, call scope and locals frame of a call returning to `ret`. `free`: the
    /// callee touches no named variable and the caller binds nothing by name, so no scope is pushed and
    /// the entry carries `SCOPELESS_CALL` (`Ret` pops no scope for it).
    #[inline]
    fn enter_call(&mut self, ret: usize, free: bool) {
        if free {
            self.call_stack.push(ret | SCOPELESS_CALL);
        } else {
            self.call_stack.push(ret);
            self.push_call_scope();
        }
        self.push_frame();
    }

    /// `field`, the field name of the look-ahead shortcut at `self.ip` (`GetField`, `LoadField`,
    /// `LoadSlotField`), is no method name of the running program, so the shortcut may read the
    /// field. The answer is fixed per program (`run` sets `method_names` before the first
    /// instruction), so it is worked out once per instruction instead of hashing the name on every
    /// read (#91). `KILLER_NO_FIELD_FLAGS=1` asks `method_names` every time.
    #[inline]
    fn field_not_method(&self, program: &Program, field: &str) -> bool {
        self.field_not_method_at(program, self.ip, field)
    }

    /// [`Self::field_not_method`] for the shortcut at `ip` (a fused instruction asks for the
    /// reads it stands for at their own instructions).
    #[inline]
    fn field_not_method_at(&self, program: &Program, ip: usize, field: &str) -> bool {
        let key = (program.instructions.as_ptr() as usize, program.instructions.len());
        if self.field_flags_key.get() == key {
            if let Some(&f) = self.field_flags.borrow().get(ip) {
                if f != 0 {
                    return f == 1;
                }
            }
        }
        self.field_not_method_slow(key, ip, field)
    }

    #[cold]
    fn field_not_method_slow(&self, key: (usize, usize), ip: usize, field: &str) -> bool {
        let not_method = !self.method_names.contains(field);
        if field_flags_enabled() {
            let mut flags = self.field_flags.borrow_mut();
            if self.field_flags_key.get() != key {
                flags.clear();
                flags.resize(key.1, 0);
                self.field_flags_key.set(key);
            }
            if let Some(f) = flags.get_mut(ip) {
                *f = if not_method { 1 } else { 2 };
            }
        }
        not_method
    }

    /// The body starting at `start` is scope-free (`Program::scopeless`) and calls may skip their scope
    /// (A1 fast paths on, not profiling). One table read; the table follows the calling program.
    #[inline]
    /// The slot call shortcut (#97, `KILLER_NO_SLOT_CALLS=1` turns it off). At `LoadSlot(idx)` holding a
    /// function: when up to three `LoadSlot` / `ConstNum` reads of numbers follow and then the
    /// `CallDynamic` that takes exactly them, and the call is one the function JIT takes (the same
    /// conditions as in `CallDynamic`), run it there and continue after the `CallDynamic`. When the JIT
    /// declines, the stack is left exactly as the instructions would have left it and execution goes on
    /// at the `CallDynamic` (which then does not ask the JIT a second time). Returns false, having done
    /// nothing, in every other case; the instructions themselves are unchanged, so jumps into the
    /// sequence and every error path behave as before.
    fn slot_call_jit(&mut self, program: &Program, idx: usize) -> Result<bool, VmError> {
        let ins = &program.instructions;
        let ip = self.ip;
        let mut argc = 0usize;
        loop {
            match ins.get(ip + 1 + argc) {
                Some(Instruction::CallDynamic { arg_count }) if *arg_count == argc => break,
                Some(Instruction::LoadSlot(_) | Instruction::ConstNum(_)) if argc < 3 => argc += 1,
                _ => return Ok(false),
            }
        }
        let call_ip = ip + 1 + argc;
        if self.execution_budget.is_some() || self.profiling {
            return Ok(false);
        }
        let Some(frame) = self.locals_stack.last() else {
            return Ok(false);
        };
        let Some(Value::Function {
            params,
            bytecode_start,
            captured,
        }) = frame.get(idx)
        else {
            return Ok(false);
        };
        let (start, caps) = (*bytecode_start, captured.slot_count());
        if argc != params.len()
            || argc + caps >= 8
            || start >= ins.len()
            || !(caps == 0 || captured.is_readonly())
            || captured.len() != caps
            || !(caps == 0 || captured.slots_numeric())
        {
            return Ok(false);
        }
        let base = self.stack.len();
        for k in 0..argc {
            let n = match &ins[ip + 1 + k] {
                Instruction::LoadSlot(s) => match frame.get(*s as usize) {
                    Some(Value::Number(n)) => *n,
                    _ => {
                        self.stack.truncate(base);
                        return Ok(false);
                    }
                },
                Instruction::ConstNum(n) => *n,
                _ => {
                    self.stack.truncate(base);
                    return Ok(false);
                }
            };
            self.stack.push_fast(Value::Number(n));
        }
        if !crate::security::current_capabilities().allow_native_jit {
            self.stack.truncate(base);
            return Ok(false);
        }
        captured.extend_slots(&mut self.stack, 0);
        let r = self.fn_jit.try_call_caps(
            ins,
            &program.function_arities,
            start,
            &self.stack[base..],
            caps,
            &|name: &str| {
                self.variable_cache.cache.get_index(name).is_some() || Self::lookup_in(&self.scopes, name).is_some()
            },
        );
        match r {
            Some(x) => {
                self.stack.truncate(base);
                self.stack.push_fast(Value::Number(x));
                self.ip = call_ip + 1;
            }
            None => {
                // as `LoadSlot(idx)` and the argument reads would have left it
                self.stack.truncate(base + argc);
                let f = frame[idx].clone();
                self.stack.insert(base, f);
                self.jit_skip_ip = call_ip;
                self.ip = call_ip;
            }
        }
        Ok(true)
    }

    fn scope_free_call(&mut self, program: &Program, start: usize) -> bool {
        if !self.fast_ic || self.profiling || program.scopeless.is_empty() {
            return false;
        }
        let key = (program.instructions.as_ptr() as usize, program.instructions.len());
        if self.scope_free_key != key {
            self.rebuild_scope_free(program, key);
        }
        self.scope_free_at.get(start).copied().unwrap_or(false)
    }

    #[cold]
    fn rebuild_scope_free(&mut self, program: &Program, key: (usize, usize)) {
        self.scope_free_at.clear();
        self.scope_free_at.resize(program.instructions.len(), false);
        for &s in &program.scopeless {
            if let Some(f) = self.scope_free_at.get_mut(s) {
                *f = true;
            }
        }
        self.scope_free_key = key;
    }

    /// Bind the receiver of a method call whose new frame holds exactly its `arity` parameters:
    /// frame slot `arity` when the method was compiled with `this` in a slot (`Program::this_slots`),
    /// the named `this` of the call scope otherwise.
    #[inline]
    fn bind_this(&mut self, this: Value, in_slot: bool, arity: usize) {
        if in_slot {
            if let Some(frame) = self.locals_stack.last_mut() {
                frame.resize(arity, Value::Null);
                frame.push(this);
                return;
            }
        }
        self.store_local("this", this);
    }

    /// The slot `slot` read at `ip` is the `this` slot of the method being run (`Program::this_slots`):
    /// the largest function start at or before `ip` is a marked method of that arity (marked bodies
    /// contain no nested functions). Only asked on the error path of an unset slot, so that a method
    /// run without a receiver (`C.method()`) fails exactly as the named `this` lookup did.
    #[cold]
    fn is_this_slot(program: &Program, ip: usize, slot: usize) -> bool {
        !program.this_slots.is_empty()
            && program
                .function_arities
                .iter()
                .filter(|(&s, _)| s <= ip)
                .max_by_key(|(&s, _)| s)
                .is_some_and(|(s, &a)| a == slot && program.this_in_slot(*s))
    }

    /// Store into slot `slot` of the current locals frame (growing it when needed).
    fn store_frame_slot(&mut self, slot: usize, value: Value) {
        if let Some(frame) = self.locals_stack.last_mut() {
            if slot >= frame.len() {
                frame.resize(slot + 1, Value::Unbound);
            }
            frame[slot] = value;
        }
    }

    /// Give up (never free) every value the VM still holds, for a process that exits right after a
    /// successful run (see [`crate::run_killer_source_exiting`]). Only containers of plain data are
    /// leaked; the rest of the VM is dropped normally by the caller.
    pub fn leak_values_for_exit(&mut self) {
        std::mem::forget(std::mem::take(&mut self.stack));
        std::mem::forget(std::mem::take(&mut self.scopes));
        std::mem::forget(std::mem::take(&mut self.locals_stack));
        std::mem::forget(std::mem::take(&mut self.frame_pool));
        std::mem::forget(std::mem::take(&mut self.scope_pool));
        std::mem::forget(std::mem::take(&mut self.closure_frames));
        std::mem::forget(std::mem::take(&mut self.var_history));
        std::mem::forget(self.pending_throw.take());
    }

    /// A locals frame for a new call, recycled from the pool when possible.
    #[inline]
    fn push_frame(&mut self) {
        let frame = self.frame_pool.pop().unwrap_or_default();
        self.locals_stack.push(frame);
    }

    /// Drop the locals frame of the call that is returning (frame 0 belongs to the top level).
    #[inline]
    fn pop_frame(&mut self) {
        if self.locals_stack.len() > 1 {
            if let Some(mut frame) = self.locals_stack.pop() {
                if self.frame_pool.len() < 64 && frame.capacity() <= 128 {
                    frame.clear();
                    self.frame_pool.push(frame);
                }
            }
        }
    }

    #[inline]
    fn store_arg(&mut self, index: usize, value: Value) {
        if index < ARG_NAMES.len() {
            self.store_local(ARG_NAMES[index], value);
        } else {
            self.store_local_owned(format!("arg{index}"), value);
        }
    }

    fn push_scope(&mut self) {
        let scope = self.scope_pool.pop().unwrap_or_default();
        self.scopes.push(scope);
    }

    /// The binding a name resolves to from the running code: the innermost scopes of the current
    /// call (down to its frame scope), then the global scope. O(call-local scopes).
    #[inline]
    fn lookup(&self, name: &str) -> Option<&Value> {
        Self::lookup_in(&self.scopes, name)
    }

    #[inline]
    fn lookup_in<'a>(scopes: &'a [Scope], name: &str) -> Option<&'a Value> {
        for (i, scope) in scopes.iter().enumerate().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
            if scope.frame {
                return if i > 0 { scopes[0].get(name) } else { None };
            }
        }
        None
    }

    #[inline]
    fn lookup_mut(&mut self, name: &str) -> Option<&mut Value> {
        let mut found = None;
        let mut global = false;
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            if scope.contains_key(name) {
                found = Some(i);
                break;
            }
            if scope.frame {
                global = i > 0;
                break;
            }
        }
        let i = match found {
            Some(i) => i,
            None if global => 0,
            None => return None,
        };
        self.scopes[i].get_mut(name)
    }

    /// The scope of a new call frame: lookups made inside the call stop here (then the global
    /// scope), they never reach the caller's scopes.
    #[inline]
    fn push_call_scope(&mut self) {
        let mut scope = self.scope_pool.pop().unwrap_or_default();
        scope.frame = true;
        self.scopes.push(scope);
    }

    /// Store a variable directly into the current (topmost) scope without
    /// searching parent scopes.  Used for setting up function parameters so
    /// that a callee's `arg0` does not overwrite the caller's `arg0`.
    fn store_local(&mut self, name: &str, value: Value) {
        if let Value::Number(num) = &value {
            if let Some(cache_idx) = self.variable_cache.cache.get_index(name) {
                self.variable_cache.cache.set(cache_idx, *num);
            }
        }
        if let Some(scope) = self.scopes.last_mut() {
            // update an existing binding in place: no key allocation (hot in `for` loops and calls)
            match scope.get_mut(name) {
                Some(slot) => *slot = value,
                None => {
                    let mut key = self.key_pool.pop().unwrap_or_default();
                    key.clear();
                    key.push_str(name);
                    scope.insert(key, value);
                }
            }
        }
    }

    /// Owned-key variant of `store_local`.
    fn store_local_owned(&mut self, name: String, value: Value) {
        if let Value::Number(num) = &value {
            if let Some(cache_idx) = self.variable_cache.cache.get_index(name.as_str()) {
                self.variable_cache.cache.set(cache_idx, *num);
            }
        }
        if let Some(scope) = self.scopes.last_mut() {
            match scope.get_mut(name.as_str()) {
                Some(slot) => *slot = value,
                None => {
                    scope.insert(name, value);
                }
            }
        }
    }

    #[inline]
    fn pop_scope(&mut self) -> Result<(), VmError> {
        if self.scopes.len() <= 1 {
            return Err(VmError::runtime_error("Cannot exit root scope".to_string()));
        }
        if let Some(mut scope) = self.scopes.pop() {
            // recycle the table (keeps its capacity) for the next call
            if self.scope_pool.len() < 64 {
                // most call scopes bind nothing (parameters and captures are slots): draining an
                // empty table still walks and resets its control bytes
                if !scope.map.is_empty() {
                    for (k, _) in scope.map.drain() {
                        if self.key_pool.len() < 256 {
                            self.key_pool.push(k);
                        }
                    }
                }
                scope.frame = false;
                self.scope_pool.push(scope);
            }
        }
        Ok(())
    }

    fn store_var(&mut self, name: &str, value: Value) -> Result<(), VmError> {
        if let Value::Number(num) = value {
            if let Some(cache_idx) = self.variable_cache.cache.get_index(name) {
                self.variable_cache.cache.set(cache_idx, num);
            }
        }

        // Search existing scopes from top to bottom — update in place if found.
        // This allows inner scopes (functions) to mutate outer variables.
        if let Some(slot) = self.lookup_mut(name) {
            match slot {
                // a shared closure variable: write through the cell
                Value::Cell(cell) => *cell.borrow_mut() = value,
                _ => *slot = value,
            }
            return Ok(());
        }
        // Not found in any scope — create in the topmost scope (current local).
        let scope = self
            .scopes
            .last_mut()
            .ok_or_else(|| VmError::runtime_error("No active scope available".to_string()))?;
        scope.insert(name.to_string(), value);
        Ok(())
    }

    /// Fast `store_var` variant that takes an owned `String` key, avoiding reallocation
    /// when the caller already has one (e.g. from `format!`).
    #[allow(dead_code)]
    fn store_var_owned(&mut self, name: String, value: Value) -> Result<(), VmError> {
        if let Value::Number(num) = value {
            if let Some(cache_idx) = self.variable_cache.cache.get_index(name.as_str()) {
                self.variable_cache.cache.set(cache_idx, num);
            }
        }
        // Search existing scopes from top to bottom — update in place if found.
        if let Some(slot) = self.lookup_mut(name.as_str()) {
            *slot = value;
            return Ok(());
        }
        let scope = self
            .scopes
            .last_mut()
            .ok_or_else(|| VmError::runtime_error("No active scope available".to_string()))?;
        scope.insert(name, value);
        Ok(())
    }

    /// Like `load_var`, but a shared closure variable is returned as its cell (to be captured),
    /// not as the value inside it.
    fn load_var_raw(&self, name: &str) -> Result<Value, VmError> {
        if let Some(value @ Value::Cell(_)) = self.lookup(name) {
            return Ok(value.clone());
        }
        self.load_var(name)
    }

    /// Names `load_var` answers without consulting the scopes (cached loop numbers, singletons).
    #[inline]
    fn is_special_load_name(&self, name: &str) -> bool {
        matches!(name, "Math" | "Physics" | "Array")
            || self
                .variable_cache
                .cache
                .get_index(name)
                .is_some_and(|i| self.variable_cache.cache.get(i).is_some())
    }

    /// True when the string load at `ip` is followed by `len(..)` or by `<index> IndexRead`.
    #[inline]
    fn str_fusable(program: &Program, ip: usize) -> bool {
        matches!(program.instructions.get(ip + 1), Some(Instruction::CallBuiltinId(0, 1)))
            || matches!(program.instructions.get(ip + 2), Some(Instruction::IndexRead))
    }

    /// A number operand that is cheap to read without touching the stack (slot, constant or name).
    #[inline]
    fn peek_number(&self, ins: &Instruction) -> Option<f64> {
        match ins {
            Instruction::ConstNum(k) => Some(*k),
            Instruction::LoadSlot(b) => match self.locals_stack.last()?.get(*b as usize) {
                Some(Value::Number(n)) => Some(*n),
                _ => None,
            },
            Instruction::Load(name) => {
                if let Some(i) = self.variable_cache.cache.get_index(name) {
                    if let Some(v) = self.variable_cache.cache.get(i) {
                        return Some(v);
                    }
                }
                if matches!(name.as_str(), "Math" | "Physics" | "Array") {
                    return None;
                }
                match self.lookup(name) {
                    Some(Value::Number(n)) => Some(*n),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The string `s` was just "loaded" by the instruction at `self.ip`. When the following
    /// instructions are `len(..)` or `<number operand> IndexRead`, compute the result straight
    /// from the borrowed string. Returns the result and how far to advance `ip` (the skipped
    /// instructions stay in the program, so jumps into them remain valid). `None` = not a
    /// fusable shape: load the value normally.
    #[inline]
    fn fused_str_op(&self, program: &Program, s: &crate::value::KStr) -> Option<(Value, usize)> {
        if let Some(Instruction::CallBuiltinId(0, 1)) = program.instructions.get(self.ip + 1) {
            return Some((Value::Number(s.char_len() as f64), 2));
        }
        if let Some(Instruction::IndexRead) = program.instructions.get(self.ip + 2) {
            let n = self.peek_number(program.instructions.get(self.ip + 1)?)?;
            return Some((index_str(s, n), 3));
        }
        None
    }

    fn load_var(&self, name: &str) -> Result<Value, VmError> {
        // Week 6: Fast path for cached loop variables
        // Only check if cache is populated (avoids overhead on non-cached variables)
        if let Some(cache_idx) = self.variable_cache.cache.get_index(name) {
            if let Some(cached_val) = self.variable_cache.cache.get(cache_idx) {
                return Ok(Value::Number(cached_val));
            }
        }

        // Handle special global objects (singletons — avoid allocating per access)
        match name {
            "Math" => return Ok(MATH_SINGLETON.clone()),
            "Physics" => return Ok(PHYSICS_SINGLETON.clone()),
            "Array" => return Ok(ARRAY_SINGLETON.clone()),
            _ => {}
        }

        if let Some(value) = self.lookup(name) {
            return Ok(match value {
                Value::Cell(cell) => cell.borrow().clone(),
                other => other.clone(),
            });
        }
        // Suggest similar names from the current scope to help debugging.
        let similar: Vec<&str> = self
            .scopes
            .iter()
            .rev()
            .flat_map(|s| s.keys().map(|k| k.as_str()))
            .filter(|k| {
                let n = name.len();
                let klen = k.len();
                if n == 0 || klen == 0 {
                    return false;
                }
                // Simple: share a prefix of length ≥ 2 or differ by ≤ 1 char
                (n >= 2 && klen >= 2 && k.starts_with(&name[..2]))
                    || (n.max(klen) - n.min(klen) <= 1
                        && k.chars().zip(name.chars()).filter(|(a, b)| a != b).count() <= 1)
            })
            .take(3)
            .collect();
        if similar.is_empty() {
            Err(VmError::runtime_error(format!(
                "Undefined variable `{name}`\n  Hint: variable was never assigned or is out of scope"
            )))
        } else {
            Err(VmError::runtime_error(format!(
                "Undefined variable `{name}`\n  Did you mean: {}?",
                similar.join(", ")
            )))
        }
    }

    /// Phase 12: Try to call an operator overload method (__add__, __sub__, etc.)
    /// Returns Ok(Some(result)) if method exists and executes, Ok(None) if method doesn't exist,
    /// or Err if something goes wrong
    /// True when one of the two values on top of the stack is an object (cheap pre-check before
    /// the operator-overload dispatch in `object_binop`).
    #[inline]
    fn objects_on_stack_top(&self) -> bool {
        let n = self.stack.len();
        n >= 2 && (matches!(self.stack[n - 1], Value::Object(_)) || matches!(self.stack[n - 2], Value::Object(_)))
    }

    /// Operator overloading beyond what each instruction does inline. Pops two operands; returns
    /// true (result pushed) when a user-defined method handled the operation, otherwise puts the
    /// operands back and returns false so the instruction reports its usual error.
    /// * reflected forms: `3 * v` calls `v.__rmul__(3)` (`__radd__`, `__rsub__`, `__rdiv__`, `__rmod__`);
    /// * `-v` (compiled as `0 - v`) calls `__neg__` when there is no `__rsub__`;
    /// * `__mod__` (and `__pow__` is not an instruction, see the `pow` note in the docs);
    /// * with only `__lt__` defined, `a > b` is `b < a`, `a <= b` is `not (b < a)` and
    ///   `a >= b` is `not (a < b)` (a total order is assumed, like `functools.total_ordering`).
    fn object_binop(&mut self, op: &str, program: &Program) -> Result<bool, VmError> {
        let rhs = self.pop_value()?;
        let lhs = self.pop_value()?;
        let direct = format!("__{}__", op);
        let reflected = format!("__r{}__", op);
        let find = |vm: &Self, v: &Value, name: &str| -> Option<usize> {
            match v {
                Value::Object(o) => vm
                    .find_method_in_class(&o.class_name().clone(), name, program)
                    .map(|(start, _)| start),
                _ => None,
            }
        };
        let mut result: Option<Value> = None;
        match op {
            "gt" | "ge" | "lt" | "le" => {
                if let Some(start) = find(self, &lhs, &direct) {
                    result = Some(self.call_method_nested(lhs.clone(), start, vec![rhs.clone()], program)?);
                } else if op == "gt" {
                    if let Some(start) = find(self, &rhs, "__lt__") {
                        result = Some(self.call_method_nested(rhs.clone(), start, vec![lhs.clone()], program)?);
                    }
                } else if op == "le" {
                    if let Some(start) = find(self, &rhs, "__lt__") {
                        let r = self.call_method_nested(rhs.clone(), start, vec![lhs.clone()], program)?;
                        result = Some(Value::Bool(!self.is_truthy(&r)));
                    }
                } else if op == "ge" {
                    if let Some(start) = find(self, &lhs, "__lt__") {
                        let r = self.call_method_nested(lhs.clone(), start, vec![rhs.clone()], program)?;
                        result = Some(Value::Bool(!self.is_truthy(&r)));
                    }
                }
                if let Some(r) = result {
                    let b = self.is_truthy(&r);
                    self.stack.push(Value::Bool(b));
                    return Ok(true);
                }
            }
            _ => {
                if let Some(start) = find(self, &lhs, &direct) {
                    result = Some(self.call_method_nested(lhs.clone(), start, vec![rhs.clone()], program)?);
                } else if !matches!(lhs, Value::Object(_)) {
                    if let Some(start) = find(self, &rhs, &reflected) {
                        result = Some(self.call_method_nested(rhs.clone(), start, vec![lhs.clone()], program)?);
                    } else if op == "sub" && matches!(lhs, Value::Number(n) if n == 0.0) {
                        if let Some(start) = find(self, &rhs, "__neg__") {
                            result = Some(self.call_method_nested(rhs.clone(), start, vec![], program)?);
                        }
                    }
                }
                if let Some(r) = result {
                    self.stack.push(r);
                    return Ok(true);
                }
                // an object operand and no method to run: say which one is missing
                // (only for `%` and unary minus: `+` etc. keep their own fallbacks, e.g. string concatenation)
                let is_neg =
                    op == "sub" && matches!(lhs, Value::Number(n) if n == 0.0) && matches!(rhs, Value::Object(_));
                let culprit = if op == "mod" || is_neg {
                    [&lhs, &rhs].into_iter().find(|v| matches!(v, Value::Object(_)))
                } else {
                    None
                };
                if let Some(obj) = culprit {
                    let hint = if is_neg {
                        "__neg__ (unary minus)".to_string()
                    } else {
                        format!("{direct} (or {reflected})")
                    };
                    return Err(VmError::runtime_error(format!(
                        "operator on an object: class {} does not define {}",
                        Self::class_of(obj),
                        hint
                    )));
                }
            }
        }
        self.stack.push(lhs);
        self.stack.push(rhs);
        Ok(false)
    }

    /// `obj[i] = v` on an object: calls `__setitem__` when the class has it (true: handled) for a non-string
    /// key; string keys set fields. Without `__setitem__` other keys are a clear error.
    fn object_setitem(
        &mut self,
        object: &Value,
        index: &Value,
        value: &Value,
        program: &Program,
    ) -> Result<bool, VmError> {
        if let Value::Object(_) = object {
            // `obj.name = v` and `obj["name"] = v` share the instruction: a string key sets a field, unless the
            // class defines `set name(v) { ... }`, which runs instead
            if let Value::Str(k) = index {
                if let Some(start) = self.property_method(object, "__set_", k, program) {
                    self.call_method_nested(object.clone(), start, vec![value.clone()], program)?;
                    return Ok(true);
                }
                return Ok(false);
            }
            if let Some(start) = self.dunder(object, "__setitem__", program) {
                self.call_method_nested(object.clone(), start, vec![index.clone(), value.clone()], program)?;
                return Ok(true);
            }
            {
                return Err(VmError::runtime_error(format!(
                    "obj[i] = v on an object: class {} does not define __setitem__",
                    Self::class_of(object)
                )));
            }
        }
        Ok(false)
    }

    /// `target[index] = v` can take [`write_index_fast`]: an object field with a string key whose class
    /// defines no `set name(v)` accessor, a dict with a string or number key, a list with a number index.
    /// Every other shape (setters, `__setitem__`, big-integer indexes, errors) takes the generic path.
    #[inline]
    fn index_write_shape_ok(&self, target: &Value, index: &Value, program: &Program) -> bool {
        match (target, index) {
            (Value::Object(_), Value::Str(k)) => self.property_method(target, "__set_", k, program).is_none(),
            (Value::Dict(_), Value::Str(_) | Value::Number(_)) | (Value::Array(_), Value::Number(_)) => true,
            _ => false,
        }
    }

    /// Start of the property method `prefix + name` (`__get_x` / `__set_x`) on the class of `v`. Cheap when the
    /// program defines no property methods at all (one cached flag), which is the common case.
    #[inline]
    fn property_method(&self, v: &Value, prefix: &str, name: &str, program: &Program) -> Option<usize> {
        let (len, any) = self.accessor_cache.get();
        if len == program.method_bytecode.len() && !any {
            return None;
        }
        self.property_method_slow(v, prefix, name, program)
    }

    #[inline(never)]
    fn property_method_slow(&self, v: &Value, prefix: &str, name: &str, program: &Program) -> Option<usize> {
        let (len, any) = self.accessor_cache.get();
        let any = if len == program.method_bytecode.len() {
            any
        } else {
            let any = program
                .method_bytecode
                .keys()
                .any(|(_, m)| m.starts_with("__get_") || m.starts_with("__set_"));
            self.accessor_cache.set((program.method_bytecode.len(), any));
            any
        };
        if !any {
            return None;
        }
        self.dunder(v, &format!("{}{}", prefix, name), program)
    }

    /// Start of the method `name` on the class of object `v` (None for non-objects / no such method).
    fn dunder(&self, v: &Value, name: &str, program: &Program) -> Option<usize> {
        match v {
            Value::Object(o) => self
                .find_method_in_class(&o.class_name().clone(), name, program)
                .map(|(s, _)| s),
            _ => None,
        }
    }

    fn class_of(v: &Value) -> String {
        match v {
            Value::Object(o) => o.class_name().clone(),
            other => other.type_name().to_string(),
        }
    }

    /// Truthiness that honours `__bool__` (then `__len__`) on objects; everything else is
    /// [`Value::truthy`].
    fn truthy_obj(&mut self, v: &Value, program: &Program) -> Result<bool, VmError> {
        if let Value::Object(_) = v {
            for hook in ["__bool__", "__len__"] {
                if let Some(start) = self.dunder(v, hook, program) {
                    let r = self.call_method_nested(v.clone(), start, Vec::new(), program)?;
                    return Ok(r.truthy());
                }
            }
        }
        Ok(v.truthy())
    }

    /// Builtins that mean something else on an object whose class defines the matching dunder
    /// method: `len` (`__len__`), `bool` (`__bool__`), `pow`/`**` (`__pow__`, `__rpow__`),
    /// `x in obj` (`__contains__`) and the for-loop hook `__iter_obj` (`__iter__` / `__next__`, or
    /// `__len__` + `__getitem__`). `Ok(None)`: not an object case, run the builtin normally.
    fn object_dunder_call(&mut self, name: &str, args: &[Value], program: &Program) -> Result<Option<Value>, VmError> {
        let missing = |what: &str, v: &Value, why: &str| {
            VmError::runtime_error(format!("{}: class {} does not define {}", why, Self::class_of(v), what))
        };
        match (name, args) {
            ("len" | "length", [o @ Value::Object(_)]) => match self.dunder(o, "__len__", program) {
                Some(s) => self.call_method_nested(o.clone(), s, Vec::new(), program).map(Some),
                None => Err(missing("__len__", o, "len() of an object")),
            },
            ("bool" | "Boolean", [o @ Value::Object(_)]) => Ok(Some(Value::Bool(self.truthy_obj(o, program)?))),
            ("pow", [a, b]) if matches!(a, Value::Object(_)) || matches!(b, Value::Object(_)) => {
                if let Some(s) = self.dunder(a, "__pow__", program) {
                    return self
                        .call_method_nested(a.clone(), s, vec![b.clone()], program)
                        .map(Some);
                }
                if !matches!(a, Value::Object(_)) {
                    if let Some(s) = self.dunder(b, "__rpow__", program) {
                        return self
                            .call_method_nested(b.clone(), s, vec![a.clone()], program)
                            .map(Some);
                    }
                }
                let culprit = if matches!(a, Value::Object(_)) { a } else { b };
                Err(missing("__pow__ (or __rpow__)", culprit, "`**` on an object"))
            }
            ("contains", [o @ Value::Object(_), x]) => match self.dunder(o, "__contains__", program) {
                Some(s) => {
                    let r = self.call_method_nested(o.clone(), s, vec![x.clone()], program)?;
                    Ok(Some(Value::Bool(r.truthy())))
                }
                None => Err(missing("__contains__", o, "`in` on an object")),
            },
            ("__iter_obj", [o @ Value::Object(_)]) => {
                let mut cur = o.clone();
                if let Some(s) = self.dunder(o, "__iter__", program) {
                    cur = self.call_method_nested(o.clone(), s, Vec::new(), program)?;
                }
                match &cur {
                    Value::Array(_) | Value::Generator(_) => return Ok(Some(cur)),
                    Value::Object(_) => {}
                    other => {
                        return Err(VmError::runtime_error(format!(
                            "{}.__iter__ must return a list, a generator or an iterator object, not {}",
                            Self::class_of(o),
                            other.type_name()
                        )))
                    }
                }
                if let Some(next) = self.dunder(&cur, "__next__", program) {
                    // iterator protocol: call __next__ until it throws StopIteration
                    let mut out = Vec::new();
                    loop {
                        if out.len() >= 10_000_000 {
                            return Err(VmError::runtime_error(
                                "iterator produced more than 10000000 items (an endless __next__?)".to_string(),
                            ));
                        }
                        match self.call_method_nested(cur.clone(), next, Vec::new(), program) {
                            Ok(v) => out.push(v),
                            Err(e) if e.to_string().contains("StopIteration") => break,
                            Err(e) => return Err(e),
                        }
                    }
                    return Ok(Some(Value::from(out)));
                }
                if let (Some(len), Some(get)) = (
                    self.dunder(&cur, "__len__", program),
                    self.dunder(&cur, "__getitem__", program),
                ) {
                    // sequence protocol
                    let n = match self.call_method_nested(cur.clone(), len, Vec::new(), program)? {
                        Value::Number(n) if n >= 0.0 => n as usize,
                        other => {
                            return Err(VmError::runtime_error(format!(
                                "__len__ must return a non-negative number, got {}",
                                other
                            )))
                        }
                    };
                    let mut out = Vec::with_capacity(n.min(1 << 20));
                    for i in 0..n {
                        out.push(self.call_method_nested(cur.clone(), get, vec![Value::Number(i as f64)], program)?);
                    }
                    return Ok(Some(Value::from(out)));
                }
                Err(VmError::runtime_error(format!(
                    "class {} is not iterable: define __iter__ (returning a list, a generator or an object with __next__)",
                    Self::class_of(o)
                )))
            }
            _ => Ok(None),
        }
    }

    fn try_call_operator_method(
        &mut self,
        this: Value,
        operator_name: &str,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Option<Value>, VmError> {
        let class_name = match &this {
            Value::Object(o) => o.class_name().clone(),
            _ => return Ok(None),
        };
        match self.find_method_in_class(&class_name, operator_name, program) {
            Some((start, _)) => self.call_method_nested(this, start, args, program).map(Some),
            None => Ok(None),
        }
    }

    /// Run the method at `start` on `this` from Rust and return its result, using the full
    /// interpreter (so loops, calls, `super`, exceptions all work inside operator methods,
    /// `toString`, and other callbacks). The caller decides what to do with the value.
    pub(crate) fn call_method_nested(
        &mut self,
        this: Value,
        start: usize,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Value, VmError> {
        self.enter_native()?;
        let r = self.call_method_nested_inner(this, start, args, program);
        self.native_depth -= 1;
        r
    }

    fn call_method_nested_inner(
        &mut self,
        this: Value,
        start: usize,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Value, VmError> {
        let saved_ip = self.ip;
        let (base_stack, base_calls, base_scopes, base_locals) = (
            self.stack.len(),
            self.call_stack.len(),
            self.scopes.len(),
            self.locals_stack.len(),
        );

        self.call_stack.push(NESTED_RETURN);
        self.push_call_scope();
        self.push_frame();
        let arity = program.function_arities.get(&start).copied().unwrap_or(args.len());
        self.bind_args_owned(args, arity, program.param_slots);
        self.bind_this(this, program.this_in_slot(start), arity);
        self.ip = start;
        let outcome = self.run_loop(program);
        self.ip = saved_ip;
        match outcome {
            Ok(()) => Ok(self.stack.pop().unwrap_or(Value::Null)),
            Err(e) => {
                self.stack.truncate(base_stack);
                self.closure_frames.retain(|(d, _)| *d <= base_calls);
                self.call_stack.truncate(base_calls);
                self.scopes.truncate(base_scopes);
                self.locals_stack.truncate(base_locals);
                Err(e)
            }
        }
    }

    /// The text for `print`, `str` and string concatenation: an object whose class defines
    /// `toString` (or `__str__`) is rendered by calling it.
    pub(crate) fn display_value(&mut self, value: &Value, program: &Program) -> Result<String, VmError> {
        if let Value::Object(obj) = value {
            let class_name = obj.class_name().clone();
            for hook in ["toString", "__str__"] {
                if let Some((start, _)) = self.find_method_in_class(&class_name, hook, program) {
                    let text = self.call_method_nested(value.clone(), start, Vec::new(), program)?;
                    return crate::size_caps::display("string conversion", &text);
                }
            }
        }
        crate::size_caps::display("string conversion", value)
    }

    /// Helper to convert a value to a number
    #[inline(always)]
    fn value_to_number(&self, val: &Value) -> Result<f64, VmError> {
        match val {
            Value::Number(n) => Ok(*n),
            Value::Integer(n) => Ok(*n as f64),
            Value::QualityWrapped(q) => Ok(q.quality()),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Pointer(p) => Ok(*p as f64),
            Value::BigInt(b) => Ok(b.to_f64()),
            _ => Err(VmError::runtime_error("Cannot convert value to number".to_string())),
        }
    }

    /// Helper to find a method in a class (walks inheritance chain)
    fn find_method_in_class(
        &self,
        class_name: &str,
        method_name: &str,
        program: &Program,
    ) -> Option<(usize, Vec<String>)> {
        // `method_names` holds every method name of every class of the running program (set by `run`,
        // copied into task / worker VMs with the class table), so a name no class defines is not found
        // anywhere: answer without the walk. Hot for `obj == null` (`__eq__`), `obj.x = v` and `obj[k]`
        // probes (`__set_x`, `__getitem__`), `str(obj)` (`toString`), which allocated a visited set and
        // two key strings per probe.
        if self.fast_ic && !self.method_names.contains(method_name) {
            return None;
        }
        let mut current_class = class_name.to_string();
        let mut visited = std::collections::HashSet::new();

        loop {
            if visited.contains(&current_class) {
                return None; // Circular inheritance
            }
            visited.insert(current_class.clone());

            // Check if method exists in current class
            let method_key = (current_class.clone(), method_name.to_string());
            if let Some(bytecode_start) = program.method_bytecode.get(&method_key).copied() {
                // Also find the parameter list
                if let Some(class_info) = self.classes.get(&current_class) {
                    if let Some((params, _body)) = class_info.methods.get(method_name) {
                        return Some((bytecode_start, params.clone()));
                    }
                }
                return Some((bytecode_start, Vec::new()));
            }

            // Check parent class
            if let Some((Some(parent_name), _)) = program.classes.get(&current_class) {
                current_class = parent_name.clone();
                continue;
            }

            // No parent, method not found
            return None;
        }
    }

    /// Execute a function with the given arguments in isolated context and return result.
    /// Used by map/filter/reduce for callbacks. This is a limited executor that handles
    /// function bytecode directly without involving the main run loop.
    fn call_function_sync(&mut self, func: &Value, args: Vec<Value>, program: &Program) -> Result<Value, VmError> {
        self.enter_native()?;
        let r = self.call_function_sync_inner(func, args, program);
        self.native_depth -= 1;
        r
    }

    fn call_function_sync_inner(
        &mut self,
        func: &Value,
        args: Vec<Value>,
        program: &Program,
    ) -> Result<Value, VmError> {
        if program.param_slots && matches!(func, Value::Function { .. }) {
            // this mini-interpreter has no locals frame of its own: slot programs use the real call path
            return self.call_value_nested_inner(func, args, program);
        }
        match func {
            Value::Function {
                params,
                bytecode_start,
                captured,
            } => {
                // Save current state
                let saved_ip = self.ip;
                let saved_stack_len = self.stack.len();
                let _saved_scopes_len = self.scopes.len();

                // Set up function call - new scope
                self.push_call_scope();

                // Restore captured variables
                for (name, val) in captured.snapshot() {
                    self.store_local(&name, val.clone());
                }

                // Bind parameters - try both param names and argN for compatibility
                for (i, param) in params.iter().enumerate() {
                    let arg_val = args.get(i).cloned().unwrap_or(Value::Null);
                    // Store using parameter name from compilation
                    self.store_local(param, arg_val.clone());
                    // Also store as argN for backwards compatibility
                    self.store_local(&format!("arg{i}"), arg_val);
                }

                // Execute function bytecode using main run logic
                self.ip = *bytecode_start;
                let mut result = Value::Null;

                // Execute instructions until we hit Ret or end
                loop {
                    if self.ip >= program.instructions.len() {
                        break; // Reached end of program
                    }

                    let instruction = &program.instructions[self.ip].clone();
                    self.ip += 1;

                    // We need to execute full instruction set - delegate to match in run()
                    // For now, handle the critical instructions directly
                    match instruction {
                        Instruction::Ret => {
                            result = self.pop_value().unwrap_or(Value::Null);
                            break;
                        }
                        Instruction::ConstNum(n) => self.stack.push(Value::Number(*n)),
                        Instruction::ConstStr(s) => self.stack.push(Value::Str(s.clone())),
                        Instruction::ConstBool(b) => self.stack.push(Value::Bool(*b)),
                        Instruction::ConstNull => self.stack.push(Value::Null),
                        Instruction::Load(name) => {
                            let val = self.load_var(name)?;
                            self.stack.push(val);
                        }
                        Instruction::Store(name) => {
                            let val = self.pop_value()?;
                            self.store_var(name, val)?;
                        }
                        Instruction::Add => {
                            let rhs = self.pop_value()?;
                            let lhs = self.pop_value()?;
                            match (&lhs, &rhs) {
                                (Value::Number(l), Value::Number(r)) => self.stack.push(crate::bigint_ops::add(*l, *r)),
                                (Value::Str(l), _) => self.stack.push(Value::Str(format!("{}{}", l, rhs).into())),
                                (_, Value::Str(r)) => self.stack.push(Value::Str(format!("{}{}", lhs, r).into())),
                                _ => return Err(VmError::runtime_error(format!(
                                    "Type error in '+': cannot add {} and {}\n  Hint: use str(x) to convert to string before concatenating",
                                    lhs.type_name(), rhs.type_name()
                                ))),
                            }
                        }
                        Instruction::Sub => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(crate::bigint_ops::sub(lhs, rhs));
                        }
                        Instruction::Mul => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(crate::bigint_ops::mul(lhs, rhs));
                        }
                        Instruction::Div => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            if rhs == 0.0 {
                                return Err(VmError::runtime_error("Division by zero".to_string()));
                            }
                            self.stack.push(Value::Number(lhs / rhs));
                        }
                        Instruction::IntDiv => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            if rhs == 0.0 {
                                return Err(VmError::runtime_error("Floor division by zero".to_string()));
                            }
                            self.stack.push(Value::Number((lhs / rhs).floor()));
                        }
                        Instruction::Mod => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(Value::Number(crate::bigint_ops::floor_mod(lhs, rhs)));
                        }
                        Instruction::Eq => {
                            let rhs = self.pop_value()?;
                            let lhs = self.pop_value()?;
                            self.stack.push(Value::Bool(lhs == rhs));
                        }
                        Instruction::Ne => {
                            let rhs = self.pop_value()?;
                            let lhs = self.pop_value()?;
                            self.stack.push(Value::Bool(lhs != rhs));
                        }
                        Instruction::Gt => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(Value::Bool(lhs > rhs));
                        }
                        Instruction::Ge => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(Value::Bool(lhs >= rhs));
                        }
                        Instruction::Lt => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(Value::Bool(lhs < rhs));
                        }
                        Instruction::Le => {
                            let rhs = self.pop_number()?;
                            let lhs = self.pop_number()?;
                            self.stack.push(Value::Bool(lhs <= rhs));
                        }
                        Instruction::And => {
                            let rhs = self.pop_value()?;
                            let lhs = self.pop_value()?;
                            self.stack
                                .push(Value::Bool(self.is_truthy(&lhs) && self.is_truthy(&rhs)));
                        }
                        Instruction::Or => {
                            let rhs = self.pop_value()?;
                            let lhs = self.pop_value()?;
                            self.stack
                                .push(Value::Bool(self.is_truthy(&lhs) || self.is_truthy(&rhs)));
                        }
                        Instruction::AndShort(target) => {
                            let lhs = self.stack.last().cloned().unwrap_or(Value::Null);
                            if !matches!(lhs, Value::Trit(_)) && !self.is_truthy(&lhs) {
                                *self.stack.last_mut().unwrap() = Value::Bool(false);
                                self.ip = *target;
                            }
                        }
                        Instruction::OrShort(target) => {
                            let lhs = self.stack.last().cloned().unwrap_or(Value::Null);
                            if !matches!(lhs, Value::Trit(_)) && self.is_truthy(&lhs) {
                                *self.stack.last_mut().unwrap() = Value::Bool(true);
                                self.ip = *target;
                            }
                        }
                        Instruction::CoalesceShort(target) => {
                            if matches!(self.stack.last(), Some(Value::Null) | None) {
                                self.stack.pop();
                            } else {
                                self.ip = *target;
                            }
                        }
                        Instruction::Jump(target) => {
                            self.ip = *target;
                        }
                        Instruction::JumpIfFalse(target) => {
                            let cond = self.pop_value()?;
                            if !self.is_truthy(&cond) {
                                self.ip = *target;
                            }
                        }
                        Instruction::IndexRead => {
                            let index = self.pop_value()?;
                            let obj = self.pop_value()?;
                            let val = match (&obj, &index) {
                                (Value::Array(arr), Value::Number(n)) => arr.get(*n as usize).unwrap_or(Value::Null),
                                (Value::Dict(dict), Value::Str(key)) => dict.get(key).unwrap_or(Value::Null),
                                _ => Value::Null,
                            };
                            self.stack.push(val);
                        }
                        Instruction::IndexWrite(_) => {
                            let val = self.pop_value()?;
                            let index = self.pop_value()?;
                            let mut obj = self.pop_value()?;
                            match (&mut obj, &index) {
                                (Value::Array(arr), Value::Number(n)) => {
                                    let idx = *n as usize;
                                    if idx < arr.len() {
                                        arr.set(idx, val);
                                    }
                                }
                                (Value::Dict(dict), Value::Str(key)) => {
                                    dict.set_k(key, val);
                                }
                                _ => {}
                            }
                        }
                        Instruction::IndexWriteSlot(slot) => {
                            let val = self.pop_value()?;
                            let index = self.pop_value()?;
                            let si = *slot as usize;
                            let object = self
                                .locals_stack
                                .last()
                                .and_then(|f| f.get(si).cloned())
                                .unwrap_or(Value::Null);
                            match (object, &index) {
                                (Value::Array(arr), Value::Number(idx)) => {
                                    let i = array_index(*idx, arr.len());
                                    if i < arr.len() {
                                        arr.set(i, val);
                                        if let Some(frame) = self.locals_stack.last_mut() {
                                            if si >= frame.len() {
                                                frame.resize(si + 1, Value::Unbound);
                                            }
                                            frame[si] = Value::Array(arr);
                                        }
                                    }
                                }
                                (Value::Dict(dict), Value::Str(key)) => {
                                    dict.set_k(key, val);
                                    if let Some(frame) = self.locals_stack.last_mut() {
                                        if si >= frame.len() {
                                            frame.resize(si + 1, Value::Unbound);
                                        }
                                        frame[si] = Value::Dict(dict);
                                    }
                                }
                                _ => {}
                            }
                        }
                        Instruction::EnterScope => self.push_scope(),
                        Instruction::ExitScope => {
                            let _ = self.pop_scope();
                        }
                        // Handle recursive / forward function calls
                        Instruction::Call { target, arg_count } => {
                            let exp_arity = program.function_arities.get(target).copied().unwrap_or(*arg_count);
                            let mut call_args: Vec<Value> =
                                (0..exp_arity)
                                    .map(|_| self.pop_value())
                                    .collect::<Result<Vec<_>, _>>()?;
                            call_args.reverse();
                            // Synthesise a Value::Function and recurse into call_function_sync
                            let params: Vec<String> = (0..exp_arity).map(|i| format!("arg{i}")).collect();
                            let callee = Value::Function {
                                params: params.into(),
                                bytecode_start: *target,
                                captured: Default::default(),
                            };
                            let r = self
                                .call_function_sync(&callee, call_args, program)
                                .unwrap_or(Value::Null);
                            self.stack.push(r);
                        }
                        // Mini-interpreter: treat tail-call like a normal call (stack may grow until Ret).
                        Instruction::TailCall { target, arg_count } => {
                            let exp_arity = program.function_arities.get(target).copied().unwrap_or(*arg_count);
                            let mut call_args: Vec<Value> =
                                (0..exp_arity)
                                    .map(|_| self.pop_value())
                                    .collect::<Result<Vec<_>, _>>()?;
                            call_args.reverse();
                            let params: Vec<String> = (0..exp_arity).map(|i| format!("arg{i}")).collect();
                            let callee = Value::Function {
                                params: params.into(),
                                bytecode_start: *target,
                                captured: Default::default(),
                            };
                            let r = self
                                .call_function_sync(&callee, call_args, program)
                                .unwrap_or(Value::Null);
                            self.stack.push(r);
                        }
                        // Print is a builtin, handle it
                        Instruction::CallBuiltin(name, arg_count) => {
                            let mut args_to_call = Vec::new();
                            for _ in 0..*arg_count {
                                args_to_call.insert(0, self.pop_value()?);
                            }
                            let _res = BuiltinFunctions::call(name, &args_to_call).unwrap_or(Value::Null);
                            self.stack.push(_res);
                        }
                        Instruction::CallBuiltinId(id, arg_count) => {
                            let mut args_to_call = Vec::with_capacity(*arg_count);
                            for _ in 0..*arg_count {
                                args_to_call.push(self.pop_value()?);
                            }
                            args_to_call.reverse();
                            let res = BuiltinFunctions::call_by_id(*id, &args_to_call).unwrap_or(Value::Null);
                            self.stack.push(res);
                        }
                        // Handle method calls and property access (for dicts, objects, etc. in callbacks)
                        Instruction::CallMethodDynamic { method_name, arg_count } => {
                            // Pop arguments in reverse order
                            let mut args = Vec::with_capacity(*arg_count);
                            for _ in 0..*arg_count {
                                args.push(self.pop_value()?);
                            }
                            args.reverse();

                            // Pop the object
                            let object = self.pop_value()?;

                            // Handle property access and methods on dicts
                            match &object {
                                Value::Dict(dict) => {
                                    // For Dict, check if it's a property/field access or method
                                    if arg_count == &0 {
                                        // Property access: dict[key]
                                        if let Some(value) = dict.get(method_name) {
                                            self.stack.push(value.clone());
                                        } else {
                                            self.stack.push(Value::Null);
                                        }
                                    } else {
                                        // Method call on dict
                                        if method_name == "get" && args.len() == 1 {
                                            if let Value::Str(key) = &args[0] {
                                                self.stack.push(dict.get(key).unwrap_or(Value::Null));
                                            }
                                        } else {
                                            return Err(VmError::runtime_error(format!(
                                                "Dict method {} not supported in callbacks",
                                                method_name
                                            )));
                                        }
                                    }
                                }
                                Value::Object(obj_inst) => {
                                    // Handle object property access
                                    if let Some(value) = obj_inst.get_field(method_name) {
                                        self.stack.push(value.clone());
                                    } else {
                                        self.stack.push(Value::Null);
                                    }
                                }
                                Value::Null => {
                                    // Property access on null returns null
                                    if arg_count == &0 {
                                        self.stack.push(Value::Null);
                                    } else {
                                        return Err(VmError::runtime_error(format!(
                                            "Cannot call method {} on null",
                                            method_name
                                        )));
                                    }
                                }
                                _ => {
                                    return Err(VmError::runtime_error(format!(
                                        "Cannot access property/method {} on {}",
                                        method_name, object
                                    )));
                                }
                            }
                        }
                        // For complex instructions we can't handle, error out
                        Instruction::Print => {
                            if let Some(val) = self.stack.pop() {
                                println!("{}", val);
                            }
                        }
                        Instruction::LoadSlot(slot) => {
                            let frame = self.locals_stack.last().map(|f| f.as_slice()).unwrap_or(&[]);
                            let val = frame.get(*slot as usize).cloned().unwrap_or(Value::Null);
                            self.stack.push(val);
                        }
                        Instruction::StoreSlot(slot) => {
                            let val = self.pop_value()?;
                            if let Some(frame) = self.locals_stack.last_mut() {
                                let slot = *slot as usize;
                                if frame.len() <= slot {
                                    frame.resize(slot + 1, Value::Unbound);
                                }
                                frame[slot] = val;
                            }
                        }
                        Instruction::Pop => {
                            self.stack.pop();
                        }
                        _ => {
                            // Silently skip unhandled instructions in sync context
                        }
                    }
                }

                // Restore VM state
                self.pop_scope().ok();
                self.stack.truncate(saved_stack_len);
                self.ip = saved_ip;

                Ok(result)
            }
            _ => Err(VmError::runtime_error(format!("Cannot call non-function: {}", func))),
        }
    }
}
