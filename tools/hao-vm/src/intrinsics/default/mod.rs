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

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::interp::Host;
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
    /// An in-module exception's call to a BCL exception's base constructor.
    ExceptionBaseCtor(hao::prelude::well_known::SystemType),
    /// `Exception.Message`.
    ExceptionMessage,
    Threading(threading::Op),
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
    if let Some(ty) = exceptions::exception_ctor(insn) {
        return Some(Intrinsic::ExceptionBaseCtor(ty));
    }
    let wk = token.well_known_method()?;
    Some(match wk {
        W::RuntimeHelpers(m) => Intrinsic::RuntimeHelpers(runtime_helpers::recognize(m)?),
        W::Encoding(m) => Intrinsic::Text(text::recognize(m)?),
        W::Stream(m) => Intrinsic::Io(io::recognize(m)?),
        W::MemoryStream(m) => Intrinsic::Io(io::recognize_memorystream(m)?),
        W::Math(m) => Intrinsic::System(system::math(m)?),
        W::Buffer(m) => Intrinsic::System(system::buffer(m)?),
        W::Array(m) => Intrinsic::System(system::array(m)?),
        W::String(m) => Intrinsic::System(system::string(m)?),
        W::Object(m) => Intrinsic::System(system::object(m)?),
        W::Int32(m) => Intrinsic::System(system::int32(m)?),
        W::Int64(m) => Intrinsic::System(system::int64(m)?),
        W::UInt32(m) => Intrinsic::System(system::uint32(m)?),
        W::Byte(m) => Intrinsic::System(system::byte(m)?),
        W::Char(m) => Intrinsic::System(system::char(m)?),
        W::Enum(m) => Intrinsic::System(system::enum_method(m)?),
        W::Convert(m) => Intrinsic::System(system::convert(m)?),
        W::BitConverter(m) => Intrinsic::System(system::bitconverter(m)?),
        W::BitOperations(m) => Intrinsic::System(system::bit_operations(m)?),
        W::File(m) => Intrinsic::Io(io::recognize_file(m)?),
        W::Assembly(m) => Intrinsic::Io(io::recognize_assembly(m)?),
        W::StringBuilder(m) => Intrinsic::Text(text::recognize_sb(m)?),
        // C#'s interpolated-string lowering, both flavours (now in the catalog).
        W::AppendInterpolatedStringHandler(m) => Intrinsic::Text(text::recognize_interp_nested(m)?),
        W::DefaultInterpolatedStringHandler(m) => Intrinsic::Text(text::recognize_interp_flat(m)?),
        W::IEnumerableT(m) => Intrinsic::Collections(collections::recognize_enumerable(m)?),
        W::IEnumeratorT(m) => Intrinsic::Collections(collections::recognize_enumerator(m)?),
        W::ListEnumerator(m) => Intrinsic::Collections(collections::recognize_list_enumerator(m)?),
        W::IDisposable(m) => Intrinsic::Collections(collections::recognize_disposable(m)?),
        W::ListT(m) => Intrinsic::Collections(collections::recognize_list(m)?),
        W::DictionaryT(m) => Intrinsic::Collections(collections::recognize_dictionary(m)?),
        W::HashSetT(m) => Intrinsic::Collections(collections::recognize_hashset(m)?),
        W::QueueT(m) => Intrinsic::Collections(collections::recognize_queue(m)?),
        W::StackT(m) => Intrinsic::Collections(collections::recognize_stack(m)?),
        W::MethodBase(m) => Intrinsic::Reflection(reflection::recognize_methodbase(m)?),
        W::FieldInfo(m) => Intrinsic::Reflection(reflection::recognize_fieldinfo(m)?),
        W::Environment(m) => Intrinsic::Env(env::recognize(m)?),
        W::Exception(hao::prelude::well_known::ExceptionMethod::GetMessage) => {
            Intrinsic::ExceptionMessage
        }
        W::Interlocked(m) => Intrinsic::Threading(threading::interlocked(m)?),
        W::Volatile(m) => Intrinsic::Threading(threading::volatile(m)?),
        W::Monitor(m) => Intrinsic::Threading(threading::monitor(m)?),
        W::Thread(m) => Intrinsic::Threading(threading::thread(m)?),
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
pub(crate) fn apply(
    intrinsic: Intrinsic,
    emu: &mut Emulator,
    insn: &Instruction,
    code: &[Instruction],
    pc: usize,
    host: &Host,
) -> Option<()> {
    match intrinsic {
        Intrinsic::RuntimeHelpers(op) => runtime_helpers::apply(op, emu, code, pc),
        Intrinsic::Text(op) => text::apply(op, emu, insn, host.env),
        Intrinsic::Io(op) => io::apply(op, emu, host.io, host.resources),
        Intrinsic::System(op) => system::apply(op, emu, insn),
        Intrinsic::Collections(op) => collections::apply(op, emu, insn),
        Intrinsic::Reflection(op) => reflection::apply(op, emu, code, pc),
        Intrinsic::Env(op) => env::apply(op, emu, host.env),
        Intrinsic::ExceptionBaseCtor(ty) => exceptions::base_ctor(ty, insn, emu),
        Intrinsic::ExceptionMessage => exceptions::get_message(emu),
        Intrinsic::Threading(op) => threading::apply(op, emu, insn),
        #[cfg(feature = "hashing")]
        Intrinsic::Crypto(op) => crypto::apply(op, emu),
    }
}

/// A BCL constructor the interpreter models: `newobj` of it builds a modeled
/// object (a stream, a builder, a collection, …) instead of an `Unknown`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ctor {
    MemoryStream,
    #[cfg(feature = "compression")]
    Decompress(io::Codec),
    StringBuilder,
    String,
    Collection(collections::Ctor),
    Exception(hao::prelude::well_known::SystemType),
}

/// The modeled constructor a `newobj` calls, if any.
pub(crate) fn recognize_ctor(insn: &Instruction) -> Option<Ctor> {
    if io::is_memorystream_ctor(insn) {
        return Some(Ctor::MemoryStream);
    }
    #[cfg(feature = "compression")]
    if let Some(codec) = io::is_decompress_stream_ctor(insn) {
        return Some(Ctor::Decompress(codec));
    }
    if text::is_stringbuilder_ctor(insn) {
        return Some(Ctor::StringBuilder);
    }
    if system::is_string_ctor(insn) {
        return Some(Ctor::String);
    }
    if let Some(ty) = exceptions::exception_ctor(insn) {
        return Some(Ctor::Exception(ty));
    }
    collections::recognize_ctor(insn).map(Ctor::Collection)
}

/// Performs a recognized constructor: pops its arguments and pushes the new
/// object. `None` abandons the run (an argument it needed wasn't known).
pub(crate) fn construct(ctor: Ctor, insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    match ctor {
        Ctor::MemoryStream => io::newobj_stream(insn, emu),
        #[cfg(feature = "compression")]
        Ctor::Decompress(codec) => io::newobj_decompress_stream(insn, emu, codec),
        Ctor::StringBuilder => text::newobj_stringbuilder(insn, emu),
        Ctor::String => system::newobj_string(insn, emu),
        Ctor::Collection(c) => collections::construct(c, insn, emu),
        Ctor::Exception(ty) => exceptions::construct(ty, insn, emu),
    }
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
pub(super) fn type_arg(insn: &Instruction, index: usize) -> Option<TypeSig> {
    use hao::dotnet::entries::MemberRefParent;
    use hao::dotnet::il::MemberToken;
    let MemberToken::MemberRef(r) = insn.callee()? else {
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
pub(super) fn method_type_arg(insn: &Instruction, index: usize) -> Option<TypeSig> {
    use hao::dotnet::il::MemberToken;
    let MemberToken::MethodSpec(spec) = insn.callee()? else {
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
/// The called method's signature as the call site references it.
pub(super) fn callee_sig(insn: &Instruction) -> Option<hao::dotnet::signature::MethodSig> {
    match &insn.operand {
        Operand::Token(token) => token.method_sig(),
        _ => None,
    }
}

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
