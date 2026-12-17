//! The default intrinsics: the BCL methods the interpreter models itself,
//! since a BCL method has no IL in the loaded module to run. Everything else
//! is interpreted as ordinary IL, or handled by the unmodeled-call fallback.
//!
//! One submodule per .NET namespace, each matching the catalog methods it
//! models and answering [`Intrinsic::Unhandled`] for the rest. To teach the
//! interpreter a new BCL method, add an arm in the matching namespace module;
//! recognition is keyed on hao's well-known catalog, so no method-name strings
//! live here and an in-module method can never be mistaken for a BCL call.

mod collections;
#[cfg(feature = "hashing")]
mod crypto;
mod env;
pub(crate) mod exceptions;
mod fields;
pub(crate) use fields::external_static;
mod io;
mod reflection;
mod render;
mod runtime_helpers;
mod system;
mod text;
mod threading;

pub use collections::{Dictionary, HashSet, List, Queue, Stack};

use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    ExceptionConstructor, ExceptionMethod, MemoryStreamMethod, StringBuilderMethod, StringMethod,
    WellKnownMethod,
};

use crate::emul::Emulator;
use crate::interp::Host;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

/// A modeled method's answer: `None` from a module (an argument it needed
/// wasn't known) is [`Intrinsic::Unevaluable`].
fn answer(outcome: Option<Intrinsic>) -> Intrinsic {
    outcome.unwrap_or(Intrinsic::Unevaluable)
}

/// A `call`/`callvirt` of a catalog method. `code`/`pc` locate the call
/// (`InitializeArray` reads the field in the preceding `ldtoken`).
pub(crate) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    code: &[Instruction],
    pc: usize,
    host: &Host,
) -> Intrinsic {
    use WellKnownMethod as W;
    // An in-module exception's call to its BCL base constructor.
    if let Ok(ctor) = ExceptionConstructor::try_from(method) {
        return answer(
            exceptions::base_ctor(ctor.exception, callee, emu).map(|()| Intrinsic::Applied),
        );
    }
    answer(match method {
        W::RuntimeHelpers(m) => runtime_helpers::call(m, emu, code, pc),
        W::Encoding(_)
        | W::StringBuilder(_)
        | W::AppendInterpolatedStringHandler(_)
        | W::DefaultInterpolatedStringHandler(_) => text::call(method, emu, callee, host.env),
        W::Stream(_) | W::MemoryStream(_) | W::File(_) | W::Assembly(_) => {
            io::call(method, emu, host.io, host.resources)
        }
        W::Math(_)
        | W::Buffer(_)
        | W::Array(_)
        | W::String(_)
        | W::Object(_)
        | W::Int32(_)
        | W::Int64(_)
        | W::UInt32(_)
        | W::Byte(_)
        | W::Char(_)
        | W::Enum(_)
        | W::Convert(_)
        | W::BitConverter(_)
        | W::BitOperations(_) => system::call(method, emu, callee),
        W::IEnumerableT(_)
        | W::IEnumeratorT(_)
        | W::ListEnumerator(_)
        | W::IDisposable(_)
        | W::ListT(_)
        | W::DictionaryT(_)
        | W::HashSetT(_)
        | W::QueueT(_)
        | W::StackT(_) => collections::call(method, emu, callee),
        W::MethodBase(_) | W::FieldInfo(_) => reflection::call(method, emu, code, pc),
        W::Environment(m) => return env::call(m, host.env),
        W::Exception(ExceptionMethod::GetMessage) => {
            exceptions::get_message(emu).map(|()| Intrinsic::Applied)
        }
        W::Interlocked(_) | W::Volatile(_) | W::Monitor(_) | W::Thread(_) => {
            threading::call(method, emu, callee)
        }
        #[cfg(feature = "hashing")]
        W::Sha256(_) | W::Sha1(_) | W::Md5(_) | W::HashAlgorithm(_) => crypto::call(method, emu),
        _ => Some(Intrinsic::Unhandled),
    })
}

/// A `newobj` of a catalog constructor: a modeled object (a stream, a
/// builder, a collection, an exception, …) instead of an `Unknown`.
pub(crate) fn construct(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Intrinsic {
    use WellKnownMethod as W;
    if let Ok(ctor) = ExceptionConstructor::try_from(method) {
        return answer(
            exceptions::construct(ctor.exception, callee, emu).map(|()| Intrinsic::Applied),
        );
    }
    let effect = match method {
        W::MemoryStream(
            MemoryStreamMethod::New
            | MemoryStreamMethod::NewBytes
            | MemoryStreamMethod::NewFromArrayWritable,
        ) => io::newobj_stream(callee, emu),
        #[cfg(feature = "compression")]
        W::DeflateStream(
            hao::prelude::well_known::DeflateStreamMethod::New
            | hao::prelude::well_known::DeflateStreamMethod::NewLeaveOpen,
        ) => io::newobj_decompress_stream(callee, emu, io::Codec::Deflate),
        #[cfg(feature = "compression")]
        W::GZipStream(
            hao::prelude::well_known::GZipStreamMethod::New
            | hao::prelude::well_known::GZipStreamMethod::NewLeaveOpen,
        ) => io::newobj_decompress_stream(callee, emu, io::Codec::Gzip),
        W::StringBuilder(StringBuilderMethod::New | StringBuilderMethod::NewStr) => {
            text::newobj_stringbuilder(callee, emu)
        }
        W::String(StringMethod::NewChars | StringMethod::NewCharsRange) => {
            system::newobj_string(callee, emu)
        }
        _ => return answer(collections::construct(method, emu, callee)),
    };
    answer(effect.map(|()| Intrinsic::Applied))
}

/// The value a managed pointer refers to, or `value` itself if it isn't one. A
/// call on a value type (`List<T>.Enumerator.MoveNext`, `int.ToString`) takes
/// its receiver by pointer, typically `&local`.
pub(super) fn deref(emu: &Emulator, value: Value) -> Value {
    match value {
        Value::LocalRef(n) => emu.local(n),
        Value::ElemRef(a, i) => a.borrow().get(i).cloned().unwrap_or(Value::Unknown),
        Value::FieldRef(o, f) => o.borrow().load(&f),
        other => other,
    }
}

/// Pops a value and follows it if it is a managed pointer (see [`deref`]).
pub(super) fn pop_deref(emu: &mut Emulator) -> Value {
    let value = emu.pop();
    deref(emu, value)
}

/// Stores `value` through a managed pointer (an `out`/`ref` argument). `None`
/// if `pointer` isn't one we can resolve, since dropping the write would leave
/// the caller's variable silently stale.
pub(super) fn write_ref(emu: &mut Emulator, pointer: &Value, value: Value) -> Option<()> {
    match pointer {
        Value::LocalRef(n) => emu.set_local(*n, value),
        Value::ElemRef(a, i) => *a.borrow_mut().get_mut(*i)? = value,
        Value::FieldRef(o, f) => o.borrow_mut().store(f, value),
        _ => return None,
    }
    Some(())
}

/// The `index`th type argument of the generic instantiation a call's declaring
/// type is (`TValue` of `Dictionary<string, int>` is index 1), if the call
/// names one through a `TypeSpec`.
pub(super) fn type_arg(callee: &MemberToken, index: usize) -> Option<TypeSig> {
    use hao::dotnet::entries::MemberRefParent;
    let MemberToken::MemberRef(r) = callee else {
        return None;
    };
    let r = r.get();
    let MemberRefParent::TypeSpec(spec) = &r.parent else {
        return None;
    };
    let arg = match &spec.get().signature {
        TypeSig::GenericInst { args, .. } => args.get(index).cloned(),
        _ => None,
    };
    arg
}

/// The `index`th type argument a generic method call is instantiated with
/// (`T` of `Array.Empty<int>` is index 0), if the call is a `MethodSpec`.
pub(super) fn method_type_arg(callee: &MemberToken, index: usize) -> Option<TypeSig> {
    let MemberToken::MethodSpec(spec) = callee else {
        return None;
    };
    let arg = spec.get().instantiation.get(index).cloned();
    arg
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
            | Value::StaticRef(_)
    )
}

/// The declared parameter count (excluding `this`) of a call's target. Shared by
/// the namespace modules that decode overloads by arity.
pub(super) fn member_param_count(callee: &MemberToken) -> usize {
    callee.param_count().unwrap_or(0)
}

/// Whether the call target's first declared parameter is exactly `ty`. Tells
/// same-arity, same-name overloads apart where the operand value can't — e.g.
/// `StringBuilder.Append(char)` vs `Append(int)` are both one `I32` on the
/// stack, but append a code unit vs a decimal rendering
/// (`first_param_is(callee, &TypeSig::CHAR)`).
pub(super) fn first_param_is(callee: &MemberToken, ty: &TypeSig) -> bool {
    callee
        .method_sig()
        .is_some_and(|s| s.params.first() == Some(ty))
}
