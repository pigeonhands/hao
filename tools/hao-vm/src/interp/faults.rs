//! The runtime's own checks on a dereference: a `null` reference throws
//! `NullReferenceException`, and an array index out of range throws
//! `IndexOutOfRangeException`, as the CLR does before the operation runs.
//! Only a known `null` or a known index decides; anything else is left to
//! the operation.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;

use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::value::Value;

/// How an opcode dereferences its operands: how far below the top of the
/// stack the reference is, and for an array access, the index.
enum Access {
    /// The object at this depth (`0` = the top).
    Object(usize),
    /// The array at this depth, indexed by the value just above it.
    Element(usize),
}

/// Whether an instruction of `opcode` dereferences an operand the runtime
/// checks before it runs.
pub(crate) fn dereferences(opcode: OpCode) -> bool {
    opcode == OpCode::Callvirt || fixed_access(opcode).is_some()
}

/// The access of an opcode that makes the same one on every operand.
fn fixed_access(opcode: OpCode) -> Option<Access> {
    use OpCode as O;
    Some(match opcode {
        O::Ldfld | O::Ldflda | O::Ldlen | O::Ldvirtftn => Access::Object(0),
        O::Stfld => Access::Object(1),
        O::Ldelem
        | O::Ldelem_I
        | O::Ldelem_I1
        | O::Ldelem_I2
        | O::Ldelem_I4
        | O::Ldelem_I8
        | O::Ldelem_U1
        | O::Ldelem_U2
        | O::Ldelem_U4
        | O::Ldelem_R4
        | O::Ldelem_R8
        | O::Ldelem_Ref
        | O::Ldelema => Access::Element(1),
        O::Stelem
        | O::Stelem_I
        | O::Stelem_I1
        | O::Stelem_I2
        | O::Stelem_I4
        | O::Stelem_I8
        | O::Stelem_R4
        | O::Stelem_R8
        | O::Stelem_Ref => Access::Element(2),
        _ => return None,
    })
}

fn access(insn: &Instruction) -> Option<Access> {
    match (insn.opcode, &insn.operand) {
        // `callvirt` checks its receiver, which is below the arguments.
        (OpCode::Callvirt, Operand::Token(token)) => Some(Access::Object(
            token.with_method_sig(|sig| sig.params.len())?,
        )),
        (opcode, _) => fixed_access(opcode),
    }
}

/// The exception `insn` throws on the stack as it is, before it runs.
pub(super) fn dereference_fault(insn: &Instruction, emu: &Emulator) -> Option<Value> {
    let at = |depth: usize| {
        emu.stack
            .len()
            .checked_sub(depth + 1)
            .map(|i| &emu.stack[i])
    };
    let fault = match access(insn)? {
        Access::Object(depth) => {
            matches!(at(depth)?, Value::Null).then_some(SystemType::NullReferenceException)?
        }
        Access::Element(depth) => match (at(depth)?, at(depth - 1)?) {
            (Value::Null, _) => SystemType::NullReferenceException,
            (Value::Array(array), index) => {
                let index = match index {
                    Value::I32(i) => i64::from(*i),
                    Value::I64(i) => *i,
                    _ => return None,
                };
                let len = array.borrow().len() as i64;
                if (0..len).contains(&index) {
                    return None;
                }
                SystemType::IndexOutOfRangeException
            }
            _ => return None,
        },
    };
    Some(exceptions::runtime(fault))
}
