//! `ldobj`, `stobj` and `cpobj`: a value of a type the token names, read or
//! written through a managed pointer of any kind, a static field's address
//! included. A struct read or written this way is copied, as any assignment
//! of one is.
//!
//! TypedReference (`__makeref`, `__refvalue`, `__reftype`): `mkrefany`,
//! `refanyval` and `refanytype`.
//!
//! Also raw memory: `localloc`, `cpblk`, `initblk`, and `ldind`/`stind`/
//! `ldobj`/`stobj` through an unmanaged pointer into bytes (see [`crate::raw`]).

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::signature::TypeSig;

use std::rc::Rc;

use hao::prelude::well_known::SystemType;

use super::{boxing, Limit, Step, VmLimits, VmReport};
use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::raw::{self, Width};
use crate::statics::StaticStore;
use crate::value::{TypedReference, Value};

/// The value `pointer` refers to, a static field's address included.
pub(super) fn load(pointer: &Value, emu: &Emulator, statics: &StaticStore) -> Option<Value> {
    match pointer {
        Value::StaticRef(field) => Some(statics.get_field(field)),
        pointer => emu.load_through(pointer),
    }
}

/// Stores `value` where `pointer` refers to, a static field's address
/// included. `None` when the pointer can't be followed.
pub(super) fn store(
    pointer: &Value,
    value: Value,
    emu: &mut Emulator,
    statics: &mut StaticStore,
) -> Option<()> {
    match pointer {
        Value::StaticRef(field) => statics.set_field(field, value),
        pointer => emu.store_through(pointer, value)?,
    }
    Some(())
}

/// The type an `ldobj`/`stobj`/`cpobj` names.
fn operand_type(insn: &Instruction) -> Option<TypeDefOrRef> {
    match &insn.operand {
        Operand::Token(token) => token.as_type(),
        _ => None,
    }
}

/// A value of `ty` as read from storage: a struct array element not yet
/// written is the zero placeholder `newarr` leaves, read as a fresh struct.
fn as_read(value: Value, ty: &TypeDefOrRef) -> Value {
    let zero_struct = matches!(ty, TypeDefOrRef::TypeDef(def)
        if def.get().is_value_type() && !def.get().is_enum());
    match value {
        Value::I32(0) if zero_struct => crate::value::type_default(ty),
        value => value.value_copy(),
    }
}

/// `ldobj T`, `stobj T` or `cpobj T`. `None` when a pointer can't be followed
/// (a write would be dropped, a read be wrong).
pub(super) fn typed(
    insn: &Instruction,
    emu: &mut Emulator,
    statics: &mut StaticStore,
) -> Option<()> {
    let ty = operand_type(insn)?;
    if let Some(done) = typed_bytes(insn, &ty, emu) {
        return done;
    }
    match insn.opcode {
        OpCode::Ldobj => {
            let pointer = emu.pop();
            let value = load(&pointer, emu, statics)?;
            emu.push(as_read(value, &ty));
        }
        OpCode::Stobj => {
            let value = emu.pop().value_copy();
            let pointer = emu.pop();
            store(&pointer, value, emu, statics)?;
        }
        OpCode::Cpobj => {
            let source = emu.pop();
            let destination = emu.pop();
            let value = as_read(load(&source, emu, statics)?, &ty);
            store(&destination, value, emu, statics)?;
        }
        _ => return None,
    }
    Some(())
}

/// An `ldobj`/`stobj` of a primitive through a pointer into bytes:
/// `Some(outcome)` when it is one.
fn typed_bytes(insn: &Instruction, ty: &TypeDefOrRef, emu: &mut Emulator) -> Option<Option<()>> {
    let at = match insn.opcode {
        OpCode::Ldobj => 1,
        OpCode::Stobj => 2,
        _ => return None,
    };
    let pointer = emu.stack.len().checked_sub(at).map(|i| &emu.stack[i])?;
    raw::byte_pointer(pointer)?;
    let Some(width) = Width::of_type(ty) else {
        return Some(None);
    };
    Some(match insn.opcode {
        OpCode::Ldobj => {
            let pointer = emu.pop();
            raw::read(&pointer, width).map(|value| emu.push(value))
        }
        _ => {
            let value = emu.pop();
            let pointer = emu.pop();
            raw::write(&pointer, width, &value)
        }
    })
}

/// An `ldind.*`/`stind.*` through a pointer into bytes: `Some(outcome)`
/// when it is one. A read or write out of the block, or of a byte not
/// known, stops the run.
pub(super) fn byte_access(insn: &Instruction, emu: &mut Emulator) -> Option<Option<()>> {
    if let Some(width) = Width::of_load(insn.opcode) {
        raw::byte_pointer(emu.stack.last()?)?;
        let pointer = emu.pop();
        return Some(raw::read(&pointer, width).map(|value| emu.push(value)));
    }
    let width = Width::of_store(insn.opcode)?;
    raw::byte_pointer(emu.stack.iter().rev().nth(1)?)?;
    let value = emu.pop();
    let pointer = emu.pop();
    Some(raw::write(&pointer, width, &value))
}

/// A byte count off the stack: a non-negative integer.
fn pop_len(emu: &mut Emulator) -> Option<usize> {
    match emu.pop() {
        Value::I32(n) => usize::try_from(n as u32).ok(),
        Value::I64(n) => usize::try_from(n).ok(),
        _ => None,
    }
}

/// `localloc`, `cpblk` or `initblk`. A block larger than the array-length
/// limit stops the run with [`Limit::ArrayLen`].
pub(super) fn raw_memory(
    insn: &Instruction,
    emu: &mut Emulator,
    limits: &VmLimits,
    report: &mut VmReport,
) -> Option<()> {
    match insn.opcode {
        OpCode::Localloc => {
            let len = pop_len(emu)?;
            if len > limits.array_len.max(0) as usize {
                report.limit_hit = Some(Limit::ArrayLen);
                return None;
            }
            emu.allocate(len.checked_mul(crate::emul::ELEMENT_BYTES)?)?;
            emu.push(raw::allocate(len));
        }
        OpCode::Cpblk => {
            let len = pop_len(emu)?;
            let source = emu.pop();
            let destination = emu.pop();
            raw::copy(&destination, &source, len)?;
        }
        OpCode::Initblk => {
            let len = pop_len(emu)?;
            let byte = emu.pop().as_i32()? as u8;
            let destination = emu.pop();
            raw::fill(&destination, byte, len)?;
        }
        _ => return None,
    }
    Some(())
}

/// Whether two signatures name the same type: a class or value type by its
/// definition (two references to one type are the same type).
fn same_type(a: &TypeSig, b: &TypeSig) -> bool {
    match (a, b) {
        (TypeSig::Class(x), TypeSig::Class(y)) | (TypeSig::ValueType(x), TypeSig::ValueType(y)) => {
            boxing::same_type(x, y)
        }
        _ => a == b,
    }
}

/// `mkrefany T` (a pointer and its type, as a TypedReference), `refanyval T`
/// (the pointer back, when the reference is to a `T`) or `refanytype` (the
/// type's handle, which isn't modeled: `Unknown`, as `ldtoken` gives).
pub(super) fn typed_reference(insn: &Instruction, emu: &mut Emulator) -> Option<Step> {
    let reference = |value: Value| match value {
        Value::TypedRef(reference) => Some(reference),
        _ => None,
    };
    match insn.opcode {
        OpCode::Mkrefany => {
            let ty = TypeSig::of_type(&operand_type(insn)?);
            let pointer = emu.pop();
            emu.push(Value::TypedRef(Rc::new(TypedReference { pointer, ty })));
        }
        OpCode::Refanyval => {
            let ty = TypeSig::of_type(&operand_type(insn)?);
            let reference = reference(emu.pop())?;
            if !same_type(&reference.ty, &ty) {
                return Some(Step::Throw(exceptions::runtime(
                    SystemType::InvalidCastException,
                )));
            }
            emu.push(reference.pointer.clone());
        }
        OpCode::Refanytype => {
            reference(emu.pop())?;
            emu.push(Value::Unknown);
        }
        _ => return None,
    }
    Some(Step::Advance)
}
