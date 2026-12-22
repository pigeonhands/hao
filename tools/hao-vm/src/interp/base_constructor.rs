//! A constructor's call to the constructor of a BCL base type the
//! interpreter models: `class Bag : Dictionary<string, int>` runs
//! `call Dictionary<string, int>::.ctor()` on its new instance. The base is
//! built as `newobj` would build it and kept as the instance's BCL part
//! ([`ObjectState::native_base`](crate::ObjectState::native_base)), which the
//! base type's members then work on.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::{SystemType, WellKnown, WellKnownMethod};

use super::Step;
use crate::emul::Emulator;
use crate::value::{Object, Value};

/// The in-module instance `insn` constructs the BCL base of, and where it is
/// on the stack: `insn` is a `call` of the catalog constructor `method` (not
/// `System.Object`'s, which builds nothing) on an in-module object.
pub(super) fn receiver(
    insn: &Instruction,
    emu: &Emulator,
    method: WellKnownMethod,
) -> Option<(Object, usize)> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    if insn.opcode != OpCode::Call
        || !token.is_ctor()
        || method.declaring() == WellKnown::System(SystemType::Object)
    {
        return None;
    }
    let at = emu.stack.len().checked_sub(insn.arg_count()?)?;
    match emu.stack.get(at)? {
        Value::Object(object) => Some((object.clone(), at)),
        _ => None,
    }
}

/// Takes the receiver at stack index `at` off the stack, leaving the
/// constructor's arguments alone as a `newobj` has them, and gives the
/// `newobj` form of `insn` to ask the handler's `construct` with.
pub(super) fn as_newobj(insn: &Instruction, emu: &mut Emulator, at: usize) -> Instruction {
    emu.stack.remove(at);
    Instruction {
        opcode: OpCode::Newobj,
        ..insn.clone()
    }
}

/// Finishes the base construction of `object` (whose receiver slot was stack
/// index `at`) from the step the handler's answer ended in. A base built as a
/// modeled object is kept as the object's BCL part. `None` when the handler
/// doesn't construct the type: the receiver is back on the stack, and the
/// call goes on as any other.
pub(super) fn keep(
    object: Object,
    at: usize,
    constructed: Option<Option<Step>>,
    emu: &mut Emulator,
) -> Option<Option<Step>> {
    match constructed {
        Some(Some(Step::Advance)) => match emu.pop() {
            // An instance the run may not write keeps no base: the run stops.
            Value::Native(base) => match crate::provenance::write(&object) {
                Some(mut instance) => {
                    instance.native_base = Some(base);
                    Some(Some(Step::Advance))
                }
                None => Some(None),
            },
            // A base that isn't a modeled object can't be kept: the run stops.
            _ => Some(None),
        },
        Some(step) => Some(step),
        None => {
            emu.stack.insert(at, Value::Object(object));
            None
        }
    }
}
