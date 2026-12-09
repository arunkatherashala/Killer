//! #94c: one instruction for `this.f = this.f <op> <rhs>` (`Instruction::SlotFieldUpdate`).
//!
//! The optimizer puts the shortcut in place of the `ConstStr(f)` that starts the statement and
//! leaves the rest of the statement where it was (like the other look-ahead shortcuts, see
//! `Instruction::LoadField`), so jumps and every slow path stay as they were. In the VM the
//! shortcut does the whole statement when the receiver is an object, both reads are plain fields,
//! the field has no setter and both sides are numbers; anything else runs the plain `ConstStr(f)`
//! and the untouched instructions after it. `KILLER_NO_FUSED_FIELDS=1` (or `KILLER_NO_FUSION=1`)
//! compiles without it.

use super::{ValueStack, VirtualMachine, LEAF_CALL, NESTED_RETURN, SCOPELESS_CALL};
use crate::bytecode::{FieldRhs, FieldUpdate, Instruction, Program, SlotOp};
use crate::value::Value;

/// `KILLER_NO_FUSED_FIELDS=1` turns the shortcuts off (read when a program is compiled).
fn fused_fields_enabled() -> bool {
    std::env::var_os("KILLER_NO_FUSED_FIELDS").is_none() && std::env::var_os("KILLER_NO_FUSION").is_none()
}

/// `KILLER_NO_FUSED_RET=1` leaves out only `NullRet`.
fn fused_ret_enabled() -> bool {
    std::env::var_os("KILLER_NO_FUSED_RET").is_none()
}

/// `LoadSlotField { slot, field }` + `GetField(field)` + `CallMethodDynamic { field, 0 }` at `i`
/// (the look-ahead shortcut for `x.field` with `x` in a slot): the slot and the field.
fn slot_field_read(code: &[Instruction], i: usize) -> Option<(u16, &str)> {
    match (code.get(i)?, code.get(i + 1)?, code.get(i + 2)?) {
        (
            Instruction::LoadSlotField { slot, field },
            Instruction::GetField(g),
            Instruction::CallMethodDynamic {
                method_name,
                arg_count: 0,
            },
        ) if g == field && method_name == field => Some((*slot, field.as_str())),
        _ => None,
    }
}

/// The [`FieldUpdate`] that starts at `i`, if the statement there has its shape.
fn field_update_at(code: &[Instruction], i: usize) -> Option<FieldUpdate> {
    let Instruction::ConstStr(key) = code.get(i)? else {
        return None;
    };
    let (slot, read) = slot_field_read(code, i + 1)?;
    if read != key.as_str() {
        return None;
    }
    let j = i + 4;
    let (rhs, width) = match code.get(j)? {
        Instruction::ConstNum(k) => (FieldRhs::Const(*k), 1),
        Instruction::LoadSlot(t) => (FieldRhs::Slot(*t), 1),
        _ => {
            let (t, g) = slot_field_read(code, j)?;
            (
                FieldRhs::Field {
                    slot: t,
                    field: g.to_string(),
                },
                3,
            )
        }
    };
    let op = match code.get(j + width)? {
        Instruction::Add => SlotOp::Add,
        Instruction::Sub => SlotOp::Sub,
        Instruction::Mul => SlotOp::Mul,
        _ => return None,
    };
    match code.get(j + width + 1)? {
        Instruction::IndexWriteSlot(s) if *s == slot => Some(FieldUpdate {
            slot,
            field: key.clone(),
            rhs,
            op,
            len: 4 + width + 2,
        }),
        _ => None,
    }
}

/// Optimizer pass (after the look-ahead shortcuts): put a `SlotFieldUpdate` in place of the first
/// instruction of every `this.f = this.f <op> <rhs>` and a `NullRet` in place of the `ConstNull`
/// of every `ConstNull; Ret`. No instruction is added or removed.
pub(crate) fn add_field_updates(mut code: Vec<Instruction>) -> Vec<Instruction> {
    if !fused_fields_enabled() {
        return code;
    }
    let ret = fused_ret_enabled();
    for i in 0..code.len() {
        if let Some(u) = field_update_at(&code, i) {
            code[i] = Instruction::SlotFieldUpdate(Box::new(u));
        } else if ret && matches!(code[i], Instruction::ConstNull) && matches!(code.get(i + 1), Some(Instruction::Ret))
        {
            code[i] = Instruction::NullRet;
        } else if ret && matches!(code.get(i + 3), Some(Instruction::Ret)) {
            if let Some((slot, field)) = slot_field_read(&code, i) {
                let field = field.to_string();
                code[i] = Instruction::SlotFieldRet { slot, field };
            }
        }
    }
    code
}

impl VirtualMachine {
    /// `NullRet` at `self.ip` returning from a light method call: pop the call like the light
    /// `Ret` and skip the caller's `Pop` of the `null`. False: nothing was changed (not a light
    /// call, or a return address the `Ret` reports as out of bounds); the caller pushes `null`.
    #[inline]
    pub(super) fn fused_null_ret(&mut self, program: &Program) -> bool {
        match self.light_return_ip(program) {
            Some(r) => {
                self.light_return(program, r, Value::Null);
                true
            }
            None => false,
        }
    }

    /// The return address when the running call is a light method call (#94b) whose `Ret` would
    /// take its fast path (an address inside the program).
    #[inline]
    pub(super) fn light_return_ip(&self, program: &Program) -> Option<usize> {
        let &r = self.call_stack.last()?;
        if r & LEAF_CALL == 0 || r == NESTED_RETURN {
            return None;
        }
        let return_ip = r & !(SCOPELESS_CALL | LEAF_CALL);
        (return_ip < program.instructions.len()).then_some(return_ip)
    }

    /// What the light `Ret` does with `v` on the stack, followed by the caller's `Pop` of `v` when
    /// that is the instruction at `return_ip` (from [`Self::light_return_ip`]).
    #[inline]
    pub(super) fn light_return(&mut self, program: &Program, return_ip: usize, v: Value) {
        self.call_stack.pop();
        self.pop_frame();
        if matches!(program.instructions.get(return_ip), Some(Instruction::Pop)) {
            self.ip = return_ip + 1;
        } else {
            self.stack.push_fast(v);
            self.ip = return_ip;
        }
    }

    /// Run the statement of `u` (at `self.ip`) at once. True: done and `self.ip` is past it.
    /// False: nothing was changed; the caller runs the plain `ConstStr`.
    #[inline]
    pub(super) fn fused_field_update(&mut self, program: &Program, u: &FieldUpdate) -> bool {
        // the `IndexWriteSlot` fast path this replaces needs the A1 fast paths
        if !self.fast_ic {
            return false;
        }
        let base = self.ip;
        let Some(frame) = self.locals_stack.last() else {
            return false;
        };
        let Some(tv @ Value::Object(target)) = frame.get(u.slot as usize) else {
            return false;
        };
        // the same checks the `LoadSlotField` shortcuts make at their own instructions
        if !self.field_not_method_at(program, base + 1, &u.field) {
            return false;
        }
        let b = match &u.rhs {
            FieldRhs::Const(k) => *k,
            FieldRhs::Slot(t) => match frame.get(*t as usize) {
                Some(Value::Number(b)) => *b,
                _ => return false,
            },
            FieldRhs::Field { slot, field } => {
                let Some(Value::Object(o)) = frame.get(*slot as usize) else {
                    return false;
                };
                if !self.field_not_method_at(program, base + 4, field) {
                    return false;
                }
                match o.borrow().fields.get(field.as_str()) {
                    Some(Value::Number(b)) => *b,
                    _ => return false,
                }
            }
        };
        // the `IndexWriteSlot` fast path: no `set f(v)` accessor
        if self.property_method(tv, "__set_", &u.field, program).is_some() {
            return false;
        }
        let mut obj = target.borrow_mut();
        let Some(slot) = obj.fields.get_mut(u.field.as_str()) else {
            return false;
        };
        let Value::Number(a) = *slot else {
            return false;
        };
        // the values `Add` / `Sub` / `Mul` give for two numbers (`number_binop`)
        *slot = match u.op {
            SlotOp::Add => crate::bigint_ops::add(a, b),
            SlotOp::Sub => crate::bigint_ops::sub(a, b),
            SlotOp::Mul => crate::bigint_ops::mul(a, b),
            SlotOp::Mod => return false,
        };
        drop(obj);
        self.ip = base + u.len;
        true
    }
}
