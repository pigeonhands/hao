//! The up-front check of whether a method body is one the interpreter can run.

use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};

use super::{callee_method, field_operand};
#[cfg(doc)]
use super::{eval, Run, StaticStore};
use crate::external::ExternalModules;
use crate::{intrinsics, opcodes};

/// Whether `body` contains only instructions a run without a static store
/// executes: computation, arrays, objects and their fields, boxing, reads
/// through pointers, calls, control flow and exception handling. It's what
/// [`eval`] and a [`Run::body`] without a store run; a body that uses the
/// module's static fields or writes through a pointer needs
/// [`is_interpretable_with_statics`].
///
/// This looks at `body` alone. A call is admitted whatever it calls: a method
/// of the module is checked when the call runs, and so is what to do about a
/// BCL method that isn't modeled.
pub fn is_interpretable(body: &MethodBody) -> bool {
    interpretable(body, false, None)
}

/// Like [`is_interpretable`] but also admitting static-field reads/writes
/// (`ldsfld`/`stsfld`): what the runners with a [`StaticStore`] run
/// ([`Run::method`], or [`Run::body`] with [`Run::statics`]), so whether a
/// method can be run at all.
pub fn is_interpretable_with_statics(body: &MethodBody) -> bool {
    interpretable(body, true, None)
}

/// The check behind [`is_interpretable`] and
/// [`is_interpretable_with_statics`], for a run whose host resolves members
/// of other assemblies with `external`: a field it finds is one the run can
/// name, as a field of the module is.
pub(crate) fn interpretable(
    body: &MethodBody,
    allow_statics: bool,
    external: Option<&dyn ExternalModules>,
) -> bool {
    let field_operand = |insn: &Instruction| {
        field_operand(insn).or_else(|| match &insn.operand {
            Operand::Token(token) => external?.field(token),
            _ => None,
        })
    };
    body.instructions.iter().all(|i| {
        opcodes::is_value(i.opcode)
                || opcodes::is_checked_conversion(i.opcode)
                || opcodes::is_exception_flow(i.opcode)
                || opcodes::is_array(i.opcode)
                || opcodes::is_branch(i.opcode)
                || i.opcode == OpCode::Ret
                || i.opcode == OpCode::Ldtoken
                || matches!(
                    i.opcode,
                    OpCode::Volatile
                        | OpCode::Readonly
                        | OpCode::Unaligned
                        | OpCode::Tail
                        | OpCode::No
                        | OpCode::Break
                        | OpCode::Ckfinite
                )
                // `jmp` to an in-module method, which is checked when it runs.
                || (i.opcode == OpCode::Jmp
                    && matches!(&i.operand, Operand::Token(t) if callee_method(t).is_some()))
                || matches!(
                    i.opcode,
                    OpCode::Box
                        | OpCode::Unbox
                        | OpCode::Constrained
                        | OpCode::Localloc
                        | OpCode::Mkrefany
                        | OpCode::Refanyval
                        | OpCode::Refanytype
                        | OpCode::Arglist
                        | OpCode::Unbox_Any
                        | OpCode::Isinst
                        | OpCode::Castclass
                        | OpCode::Ldloca
                        | OpCode::Ldloca_S
                        | OpCode::Initobj
                        | OpCode::Sizeof
                        | OpCode::Ldftn
                        | OpCode::Ldvirtftn
                        | OpCode::Calli
                )
                // Instance-field access on a modeled object, of a field it
                // can name (a FieldDef, or a MemberRef on an in-module type).
                || (matches!(i.opcode, OpCode::Ldfld | OpCode::Stfld | OpCode::Ldflda)
                    && field_operand(i).is_some())
                || call_ok(i)
                // A static of another assembly only reads, so it needs no store.
                || (i.opcode == OpCode::Ldsfld
                    && field_operand(i).is_none()
                    && matches!(&i.operand, Operand::Token(t) if intrinsics::is_external_field(t)))
                || opcodes::is_pointer_read(i.opcode)
                || (allow_statics
                    && ((matches!(i.opcode, OpCode::Ldsfld | OpCode::Stsfld | OpCode::Ldsflda)
                        && field_operand(i).is_some())
                        || opcodes::is_pointer_write(i.opcode)
                        || matches!(i.opcode, OpCode::Cpblk | OpCode::Initblk)))
    })
}

/// Whether a call-like instruction is admissible: an in-module callee, or a
/// BCL call (see [`call_target_ok`]). Which BCL calls are modeled is decided by
/// the intrinsics when the call runs; the rest take the unmodeled-call path.
pub(super) fn call_ok(insn: &Instruction) -> bool {
    matches!(
        insn.opcode,
        OpCode::Call | OpCode::Callvirt | OpCode::Newobj
    ) && call_target_ok(insn)
}

/// For a non-intrinsic call/`newobj` token: an in-module callee is always
/// admitted — it is recurse-interpreted when it runs (in both the stateless and
/// stateful modes), and its own interpretability is checked there. It may
/// read statics; a run with no store stops when it writes one. Whether the
/// *caller* may touch statics directly (`ldsfld`/`stsfld`) is a separate
/// gate in [`interpretable`]. An unmodeled BCL callee —
/// one with a signature but no in-module body — is likewise admitted, since
/// [`intrinsics::unmodeled_call`] handles it without touching static state.
pub(super) fn call_target_ok(insn: &Instruction) -> bool {
    match &insn.operand {
        Operand::Token(token) => {
            if callee_method(token).is_some() {
                true
            } else {
                token.with_method_sig(|_| ()).is_some()
            }
        }
        _ => false,
    }
}
