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
mod compiler_services;
#[cfg(feature = "hashing")]
mod crypto;
pub(crate) mod exceptions;
mod fields;
mod io;
mod reflection;
mod render;
mod system;
mod text;
mod threading;

pub use collections::{Dictionary, HashSet, List, Queue, Stack};

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{
    ExceptionConstructor, ExceptionMethod, MemoryStreamMethod, StringBuilderMethod, StringMethod,
    WellKnownField, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::interp::{DefaultEnv, EnvProvider, FileIo, ResourceProvider};
use crate::intrinsics::{Intrinsic, IntrinsicCall, Intrinsics};
use crate::value::Value;

pub(super) use crate::intrinsics::handler::{method_type_arg, type_arg};

/// The built-in intrinsics: the BCL methods the interpreter models, with the
/// hosts that decide their environment-dependent values and their effects.
/// Each host is replaceable, so an embedder changes the environment, say, by
/// setting [`env`](Self::env) and keeping everything else.
#[derive(Clone, Copy)]
pub struct DefaultIntrinsics<'a> {
    /// The environment the run sees. The default, [`DefaultEnv`], reports fixed
    /// values (one processor); supply another to control them.
    pub env: &'a dyn EnvProvider,
    /// The file-read host, or `None` (the default) to keep the run fully
    /// sandboxed. When `None`, `File.ReadAllBytes`/`ReadAllText` degrade to
    /// `Unknown` instead of touching any filesystem. Set it only to interpret
    /// code whose result genuinely depends on reading a file, and only with a
    /// handler you trust (see [`StdFileIo`](crate::StdFileIo) for the native
    /// filesystem).
    pub io: Option<&'a dyn FileIo>,
    /// The embedded-resource host, or `None` (the default). When `None`,
    /// `Assembly.GetManifestResourceStream` degrades to `Unknown`; set it to
    /// interpret a decrypter that reads a key/blob from a manifest resource (a
    /// deobfuscator backs it with the module's own resources).
    pub resources: Option<&'a dyn ResourceProvider>,
}

impl DefaultIntrinsics<'static> {
    /// The default environment and no file or resource host: a fully
    /// sandboxed run.
    pub const SANDBOXED: Self = Self {
        env: &DefaultEnv,
        io: None,
        resources: None,
    };
}

impl<'a> DefaultIntrinsics<'a> {
    /// These intrinsics with the environment `env`.
    pub const fn with_env(self, env: &'a dyn EnvProvider) -> Self {
        Self { env, ..self }
    }

    /// These intrinsics with the file-read host `io`.
    pub const fn with_io(self, io: &'a dyn FileIo) -> Self {
        Self {
            io: Some(io),
            ..self
        }
    }

    /// These intrinsics with the embedded-resource host `resources`.
    pub const fn with_resources(self, resources: &'a dyn ResourceProvider) -> Self {
        Self {
            resources: Some(resources),
            ..self
        }
    }
}

impl Default for DefaultIntrinsics<'_> {
    fn default() -> Self {
        DefaultIntrinsics::SANDBOXED
    }
}

impl std::fmt::Debug for DefaultIntrinsics<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefaultIntrinsics")
            .field("io", &self.io.is_some())
            .field("resources", &self.resources.is_some())
            .finish_non_exhaustive()
    }
}

/// A modeled method's answer: `None` from a module (an argument it needed
/// wasn't known) is [`Intrinsic::Unevaluable`].
fn answer(outcome: Option<Intrinsic>) -> Intrinsic {
    outcome.unwrap_or(Intrinsic::Unevaluable)
}

impl Intrinsics for DefaultIntrinsics<'_> {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        use WellKnownMethod as W;
        let IntrinsicCall {
            emu,
            token: callee,
            code,
            pc,
        } = call;
        let (emu, callee, code, pc) = (&mut **emu, *callee, *code, *pc);
        // An in-module exception's call to its BCL base constructor.
        if let Ok(ctor) = ExceptionConstructor::try_from(method) {
            return answer(
                exceptions::base_ctor(ctor.exception, callee, emu).map(|()| Intrinsic::Applied),
            );
        }
        answer(match method {
            W::RuntimeHelpers(m) => compiler_services::call(m, emu, code, pc),
            W::Encoding(_)
            | W::StringBuilder(_)
            | W::AppendInterpolatedStringHandler(_)
            | W::DefaultInterpolatedStringHandler(_) => text::call(method, emu, callee, self),
            W::Stream(_) | W::MemoryStream(_) | W::File(_) | W::Assembly(_) => {
                io::call(method, emu, self)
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
            W::Environment(m) => return system::environment::call(m, self),
            W::Exception(ExceptionMethod::GetMessage) => {
                exceptions::get_message(emu).map(|()| Intrinsic::Applied)
            }
            W::Interlocked(_) | W::Volatile(_) | W::Monitor(_) | W::Thread(_) => {
                threading::call(method, emu, callee)
            }
            #[cfg(feature = "hashing")]
            W::Sha256(_) | W::Sha1(_) | W::Md5(_) | W::HashAlgorithm(_) => {
                crypto::call(method, emu)
            }
            _ => Some(Intrinsic::Unhandled),
        })
    }

    /// A modeled object (a stream, a builder, a collection, an exception, …)
    /// instead of an `Unknown`.
    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        use WellKnownMethod as W;
        let (emu, callee) = (&mut *call.emu, call.token);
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

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        fields::static_field(field)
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
