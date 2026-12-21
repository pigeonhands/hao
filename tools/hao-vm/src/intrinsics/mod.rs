//! BCL calls the interpreter models directly instead of executing their
//! bodies: a BCL method has no IL in the loaded module. The run's
//! [`Intrinsics`] handler answers for each catalog member; the default is
//! [`DefaultIntrinsics`]. A call no handler takes falls back to
//! [`unmodeled_call`].

mod default;
pub(crate) use default::tasks::wraps_task;
mod handler;

pub(crate) use default::{arg_iterator, exceptions};
pub use default::{DefaultIntrinsics, Dictionary, HashSet, List, Queue, Stack};
pub use handler::{Intrinsic, IntrinsicCall, Intrinsics, Invoked, Thrown};

use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::MemberRefSig;

use crate::emul::Emulator;
use crate::interp::UnmodeledCall;
use crate::value::Value;

/// Whether `token` is a static field of another assembly, which an `ldsfld`
/// reads without a static store: a catalog field, or any field reference.
pub(crate) fn is_external_field(token: &MemberToken) -> bool {
    token.well_known_field().is_some()
        || matches!(token, MemberToken::MemberRef(r) if matches!(r.get().signature, MemberRefSig::Field(_)))
}

/// The generic fallback for a `call`/`callvirt`/`newobj` the interpreter doesn't
/// model and whose body it can't execute (a BCL method — no IL in the module).
/// It consumes the arguments per the call's signature and yields the result as
/// [`Value::Unknown`], so an unmodeled call degrades gracefully instead of
/// rejecting the whole method — the "emulate arbitrary IL" path for calls.
///
/// It returns `None` (abandoning the evaluation) only when an argument is a
/// mutable reference we track (array, object, stream, managed pointer): such a
/// call could mutate that state, and proceeding on the stale value would be
/// unsound. Scalars, strings, null and already-unknown values are safe to drop.
///
/// For `newobj` (`is_newobj`), there is no receiver and the freshly-made object
/// is pushed as `Unknown`; otherwise an instance call's receiver is popped too
/// and a non-void result is pushed as `Unknown`.
pub(crate) fn unmodeled_call(
    insn: &Instruction,
    emu: &mut Emulator,
    is_newobj: bool,
    report: &mut crate::interp::VmReport,
) -> Option<()> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    // Record the callee so a failed run can report what to implement next.
    report
        .unmodeled_calls
        .push(match token.well_known_method() {
            Some(method) => UnmodeledCall::WellKnown(method),
            None => UnmodeledCall::Other(token.display_name()),
        });
    let returns_value = token.with_method_sig(|sig| !sig.ret.is_void())?;
    let pops = insn.arg_count().unwrap_or(0);
    let mut touches_tracked_ref = false;
    for _ in 0..pops {
        if is_mutable_ref(&emu.pop()) {
            touches_tracked_ref = true;
        }
    }
    if touches_tracked_ref {
        return None;
    }
    if is_newobj || returns_value {
        emu.push(Value::Unknown);
    }
    Some(())
}

/// Whether `value` is a reference to state the interpreter tracks and an
/// unmodeled call could mutate behind our back.
fn is_mutable_ref(value: &Value) -> bool {
    matches!(
        value,
        Value::Array(_)
            | Value::Object(_)
            | Value::Native(_)
            | Value::ElemRef(..)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
            | Value::ArgRef(_)
            | Value::BoxRef(_)
            | Value::BytePtr(..)
            | Value::TypedRef(_)
            | Value::StaticRef(_)
    )
}
