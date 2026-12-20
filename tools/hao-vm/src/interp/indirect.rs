//! `ldobj`, `stobj` and `cpobj`: a value of a type the token names, read or
//! written through a managed pointer of any kind, a static field's address
//! included. A struct read or written this way is copied, as any assignment
//! of one is.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Instruction, OpCode, Operand};

use crate::emul::Emulator;
use crate::statics::StaticStore;
use crate::value::Value;

/// The value `pointer` refers to, a static field's address included.
pub(super) fn load(pointer: &Value, emu: &Emulator, statics: &StaticStore) -> Option<Value> {
    match pointer {
        Value::StaticRef(field) => Some(statics.get(field)),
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
        Value::StaticRef(field) => statics.set(field, value),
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
