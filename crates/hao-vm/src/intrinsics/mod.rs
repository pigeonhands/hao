//! BCL calls the interpreter models directly, instead of executing their bodies
//! — the irreducible foreign-function boundary (a BCL method has no IL in the
//! loaded module). Everything else is interpreted as ordinary IL, or handled by
//! the generic [`unmodeled_call`] fallback.
//!
//! One submodule per .NET namespace, each self-contained: its own `Op` sub-enum,
//! a `recognize` that maps a [`WellKnownMethod`] to an `Op`, and an `apply` that
//! performs the stack effect. To teach the interpreter a new BCL method, add a
//! variant + arm in the matching namespace module; recognition is keyed on hao's
//! well-known catalog, so no method-name strings live here and an in-module
//! method can never be mistaken for a BCL call.

mod collections;
#[cfg(feature = "hashing")]
mod crypto;
mod env;
mod io;
mod reflection;
mod runtime_helpers;
mod system;
mod text;

#[cfg(feature = "compression")]
pub(crate) use io::{is_decompress_stream_ctor, newobj_decompress_stream, Codec};
pub(crate) use io::{is_memorystream_ctor, newobj_stream};
pub(crate) use system::{is_string_ctor, newobj_string};
pub(crate) use text::{is_stringbuilder_ctor, newobj_stringbuilder};

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::interp::{EnvProvider, FileIo, ResourceProvider};
use crate::value::Value;

/// A BCL call the interpreter evaluates itself, grouped by declaring namespace.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intrinsic {
    RuntimeHelpers(runtime_helpers::Op),
    Text(text::Op),
    Io(io::Op),
    System(system::Op),
    Collections(collections::Op),
    Reflection(reflection::Op),
    Env(env::Op),
    #[cfg(feature = "hashing")]
    Crypto(crypto::Op),
}

/// The intrinsic a call targets, by the [`WellKnownMethod`] it resolves to, or
/// `None` for an in-module method or an unmodeled BCL call. The top-level
/// variant selects the namespace module, which maps its own inner method enum.
pub(crate) fn recognize(insn: &Instruction) -> Option<Intrinsic> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    use hao::prelude::well_known::WellKnownMethod as W;
    let wk = token.well_known_method()?;
    Some(match wk {
        W::RuntimeHelpers(m) => Intrinsic::RuntimeHelpers(runtime_helpers::recognize(m)?),
        W::Encoding(m) => Intrinsic::Text(text::recognize(m)?),
        W::Stream(m) => Intrinsic::Io(io::recognize(m)?),
        W::MemoryStream(m) => Intrinsic::Io(io::recognize_memorystream(m)?),
        W::Math(m) => Intrinsic::System(system::math(m)?),
        W::Buffer(m) => Intrinsic::System(system::buffer(m)?),
        W::String(m) => Intrinsic::System(system::string(m)?),
        W::Object(m) => Intrinsic::System(system::object(m)?),
        W::Int32(m) => Intrinsic::System(system::int32(m)?),
        W::Enum(m) => Intrinsic::System(system::enum_method(m)?),
        W::Convert(m) => Intrinsic::System(system::convert(m)?),
        W::BitConverter(m) => Intrinsic::System(system::bitconverter(m)?),
        W::File(m) => Intrinsic::Io(io::recognize_file(m)?),
        W::Assembly(m) => Intrinsic::Io(io::recognize_assembly(m)?),
        W::StringBuilder(m) => Intrinsic::Text(text::recognize_sb(m)?),
        // C#'s interpolated-string lowering, both flavours (now in the catalog).
        W::AppendInterpolatedStringHandler(m) => Intrinsic::Text(text::recognize_interp_nested(m)?),
        W::DefaultInterpolatedStringHandler(m) => Intrinsic::Text(text::recognize_interp_flat(m)?),
        W::IEnumerableT(m) => Intrinsic::Collections(collections::recognize_enumerable(m)?),
        W::IEnumeratorT(m) => Intrinsic::Collections(collections::recognize_enumerator(m)?),
        W::MethodBase(m) => Intrinsic::Reflection(reflection::recognize_methodbase(m)?),
        W::FieldInfo(m) => Intrinsic::Reflection(reflection::recognize_fieldinfo(m)?),
        W::Environment(m) => Intrinsic::Env(env::recognize(m)?),
        #[cfg(feature = "hashing")]
        W::Sha256(m) => Intrinsic::Crypto(crypto::sha256(m)?),
        #[cfg(feature = "hashing")]
        W::Sha1(m) => Intrinsic::Crypto(crypto::sha1(m)?),
        #[cfg(feature = "hashing")]
        W::Md5(m) => Intrinsic::Crypto(crypto::md5(m)?),
        #[cfg(feature = "hashing")]
        W::HashAlgorithm(m) => Intrinsic::Crypto(crypto::hash_algorithm(m)?),
        _ => return None,
    })
}

/// Performs a recognized intrinsic's stack effect. `code`/`pc` locate the call
/// (InitializeArray reads the field in the preceding `ldtoken`). Returns `None`
/// to abandon the whole evaluation (an argument it needed wasn't known).
#[allow(clippy::too_many_arguments)] // inherent plumbing: the call site + its hosts
pub(crate) fn apply(
    intrinsic: Intrinsic,
    emu: &mut Emulator,
    insn: &Instruction,
    code: &[Instruction],
    pc: usize,
    io: Option<&dyn FileIo>,
    resources: Option<&dyn ResourceProvider>,
    env: Option<&dyn EnvProvider>,
) -> Option<()> {
    match intrinsic {
        Intrinsic::RuntimeHelpers(op) => runtime_helpers::apply(op, emu, code, pc),
        Intrinsic::Text(op) => text::apply(op, emu, insn),
        Intrinsic::Io(op) => io::apply(op, emu, io, resources),
        Intrinsic::System(op) => system::apply(op, emu, insn),
        Intrinsic::Collections(op) => collections::apply(op, emu),
        Intrinsic::Reflection(op) => reflection::apply(op, emu, code, pc),
        Intrinsic::Env(op) => env::apply(op, emu, env),
        #[cfg(feature = "hashing")]
        Intrinsic::Crypto(op) => crypto::apply(op, emu),
    }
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
    report.unmodeled_calls.push(token.display_name());
    let sig = token.method_sig()?;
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
    if is_newobj || !sig.ret.is_void() {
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
    )
}

/// The declared parameter count (excluding `this`) of a call's target. Shared by
/// the namespace modules that decode overloads by arity.
pub(super) fn member_param_count(insn: &Instruction) -> usize {
    insn.callee()
        .and_then(|token| token.param_count())
        .unwrap_or(0)
}

/// Whether the call target's first declared parameter is exactly `ty`. Tells
/// same-arity, same-name overloads apart where the operand value can't — e.g.
/// `StringBuilder.Append(char)` vs `Append(int)` are both one `I32` on the
/// stack, but append a code unit vs a decimal rendering
/// (`first_param_is(insn, &TypeSig::CHAR)`).
pub(super) fn first_param_is(insn: &Instruction, ty: &TypeSig) -> bool {
    match &insn.operand {
        Operand::Token(token) => token
            .method_sig()
            .is_some_and(|s| s.params.first() == Some(ty)),
        _ => false,
    }
}
