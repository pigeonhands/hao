//! Marshalling an [`ExternCall`] into the [`native`] crate (the `native` feature).
//!
//! This bridges a resolved P/Invoke call site to the runtime-signature FFI of the
//! [`native`] crate so an [`ExternHandler`](crate::ExternHandler) can call the real
//! native function — **without depending on `native` directly**: the crate is
//! re-exported as [`hao_vm::native`](crate::native), and the helpers here hide it.
//!
//! The one-call path is [`ExternCall::call_native`]: it marshals the arguments,
//! loads the library, binds the function, calls it, and marshals the return — so a
//! handler is a one-liner and never names the `native` crate:
//!
//! ```
//! #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
//! mod real_libraries {
//!     use hao_vm::{ExternCall, ExternHandler, ExternOutcome};
//!
//!     struct Native;
//!     impl ExternHandler for Native {
//!         fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
//!             // SAFETY: we intend to really run this import's native library.
//!             match unsafe { call.call_native() } {
//!                 Ok(value) => ExternOutcome::Value(value),
//!                 Err(_) => ExternOutcome::Bail,
//!             }
//!         }
//!     }
//! }
//! ```
//!
//! The pieces are available separately when you need them: the pure marshalling —
//! [`ExternCall::native_signature`] (the .NET [`MethodSig`] as a
//! [`native::Signature`]), [`ExternCall::native_args`] (argument [`Value`]s as
//! [`native::Value`]s), and [`value_from_native`] (a native return back to a VM
//! [`Value`]) — builds on any target; [`ExternCall::native_function`] (marshal +
//! load + bind, without calling) and [`call_native`](ExternCall::call_native) need
//! `x86`/`x86_64`, where the `native` crate can generate call stubs.

use hao::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};
use native::{CallConv, DataModel, Signature, Type as NativeType, Value as NativeValue};

use crate::pinvoke::ExternCall;
use crate::value::{FloatWidth, Value};

/// Why a value or type couldn't be marshalled between the VM and the `native` crate.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MarshalError {
    /// A .NET type with no scalar/pointer native marshalling (a by-value struct or
    /// enum, a generic instantiation, a generic parameter, `TypedReference`).
    UnsupportedType(String),
    /// A VM [`Value`] that can't become the native type its parameter declares —
    /// an `Unknown`, or a `string`/array/object that would need owned backing
    /// storage this marshaller does not allocate.
    UnsupportedValue {
        /// The native type the parameter asked for.
        expected: NativeType,
    },
    /// The argument count didn't match the signature's parameter count.
    ArgCount {
        /// Parameters the signature declares.
        expected: usize,
        /// Arguments supplied.
        got: usize,
    },
    /// The `native` crate reported an error — building the signature, loading the
    /// library, resolving the symbol, or the call itself.
    Native(String),
}

impl std::fmt::Display for MarshalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MarshalError::UnsupportedType(t) => write!(f, "cannot marshal the type `{t}`"),
            MarshalError::UnsupportedValue { expected } => {
                write!(f, "cannot marshal this value to a native {expected:?}")
            }
            MarshalError::ArgCount { expected, got } => {
                write!(f, "expected {expected} argument(s), got {got}")
            }
            MarshalError::Native(e) => write!(f, "native error: {e}"),
        }
    }
}

impl std::error::Error for MarshalError {}

/// The `native` crate's [`Type`](NativeType) for a .NET signature type. Scalars map
/// to their C equivalents (`bool`→`u8`, `char`→`u16`, `nint`→`intptr_t`); strings,
/// objects, arrays, pointers and byrefs all marshal as a pointer. A by-value struct,
/// enum, generic instantiation or generic parameter has no marshalling here and errors.
pub fn native_type_of(ty: &TypeSig) -> Result<NativeType, MarshalError> {
    use PrimitiveType as P;
    Ok(match ty {
        TypeSig::Primitive(p) => match p {
            P::Void => NativeType::Void,
            P::Boolean => NativeType::U8,
            P::Char => NativeType::U16,
            P::I1 => NativeType::I8,
            P::U1 => NativeType::U8,
            P::I2 => NativeType::I16,
            P::U2 => NativeType::U16,
            P::I4 => NativeType::I32,
            P::U4 => NativeType::U32,
            P::I8 => NativeType::I64,
            P::U8 => NativeType::U64,
            P::R4 => NativeType::F32,
            P::R8 => NativeType::F64,
            P::I => NativeType::isize(),
            P::U => NativeType::usize(),
            P::String | P::Object => NativeType::Pointer,
            P::TypedByRef => {
                return Err(MarshalError::UnsupportedType("TypedReference".into()));
            }
        },
        // Any reference or pointer-shaped type crosses the boundary as a pointer.
        TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::Class(_)
        | TypeSig::FnPtr(_) => NativeType::Pointer,
        // `modreq`/`modopt` and `pinned` wrap the real type; look through them.
        TypeSig::Pinned(inner) => native_type_of(inner)?,
        TypeSig::Modified { ty, .. } => native_type_of(ty)?,
        TypeSig::ValueType(_)
        | TypeSig::GenericInst { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_) => return Err(MarshalError::UnsupportedType(format!("{ty:?}"))),
    })
}

/// Reads a VM [`Value`] as an integer, for an integer/pointer target.
fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::I32(i) => Some(*i as i64),
        Value::I64(i) => Some(*i),
        Value::Null => Some(0),
        _ => None,
    }
}

/// Marshals one VM [`Value`] to a [`native::Value`](NativeValue) of the target
/// type: an integer wrapped to the parameter's width, a float narrowed to it.
fn marshal_arg(target: &NativeType, v: &Value) -> Result<NativeValue, MarshalError> {
    let bad = || MarshalError::UnsupportedValue {
        expected: target.clone(),
    };
    let marshalled = match (target, v) {
        (NativeType::F32 | NativeType::F64, Value::F64(float, _)) => {
            NativeValue::from_float(target, *float)
        }
        (NativeType::F32 | NativeType::F64, _) => None,
        // An integer of any width, or a pointer-typed argument: null, or an integer
        // handle / IntPtr. A string or array would need owned backing storage the
        // marshaller does not allocate. `void` and structs have no value here.
        _ => as_int(v).and_then(|integer| NativeValue::from_int(target, integer.into())),
    };
    marshalled.ok_or_else(bad)
}

/// Converts a native return [`Value`](NativeValue) back into a VM [`Value`].
///
/// An integer up to 32 bits comes back as `I32`, sign-extended when its type
/// is signed and zero-extended when it isn't, and a 64-bit one as `I64`. An
/// unsigned value above the signed maximum of its slot keeps its bits (a
/// `uint` of `0xFFFF_FFFF` is `I32(-1)`), as the VM holds every `uint` and
/// `ulong`. A float comes back as `F64` tagged with its width, and a pointer
/// as its address (`I64`): a returned `char*` or handle is the pointer value,
/// not a managed object read through it. `void` is [`Value::Null`]. A
/// by-value struct has no VM form and is an error, as is any value that is
/// neither kind of number.
pub fn value_from_native(v: &NativeValue) -> Result<Value, MarshalError> {
    let unsupported = |what: &str| MarshalError::UnsupportedType(what.into());
    let ty = v.ty();
    if let Some(float) = v.as_f64() {
        let width = if ty == NativeType::F32 {
            FloatWidth::R4
        } else {
            FloatWidth::R8
        };
        return Ok(Value::F64(float, width));
    }
    if let Some(integer) = v.as_i64() {
        // An integer up to 32 bits is the VM's `I32`, by its bits; a wider
        // one, or an address, its `I64`.
        let fits_i32 = ty != NativeType::Pointer && ty.layout(DataModel::host()).size <= 4;
        return Ok(if fits_i32 {
            Value::I32(integer as i32)
        } else {
            Value::I64(integer)
        });
    }
    match v {
        NativeValue::Void => Ok(Value::Null),
        NativeValue::Struct(_) => Err(unsupported("by-value struct return")),
        // `native::Value` is non-exhaustive: a kind that is neither number
        // has no VM form.
        _ => Err(unsupported("a native value kind the VM does not model")),
    }
}

/// Marshalling a resolved P/Invoke call site into the [`native`] crate. The
/// returned pieces do no I/O and perform no call — see the [module docs](self).
impl ExternCall<'_> {
    /// The [`native::Signature`] for this call's .NET
    /// [`MethodSig`], using the platform's default calling convention. For a
    /// non-default convention (e.g. 32-bit `stdcall`), rebuild it with
    /// [`SignatureBuilder::conv`](native::SignatureBuilder::conv).
    pub fn native_signature(&self) -> Result<Signature, MarshalError> {
        let sig: &MethodSig = self.signature;
        let params = sig
            .params
            .iter()
            .map(native_type_of)
            .collect::<Result<Vec<_>, _>>()?;
        Signature::builder()
            .conv(CallConv::default())
            .args(params)
            .ret(native_type_of(&sig.ret)?)
            .build()
            .map_err(|e| MarshalError::Native(e.to_string()))
    }

    /// This call's arguments as [`native::Value`](NativeValue)s, each converted to
    /// the native type its parameter declares. Errors if an argument can't be
    /// marshalled (an `Unknown`, or a string/array needing owned storage) or if the
    /// argument count doesn't match the signature.
    pub fn native_args(&self) -> Result<Vec<NativeValue>, MarshalError> {
        let params = &self.signature.params;
        if self.args.len() != params.len() {
            return Err(MarshalError::ArgCount {
                expected: params.len(),
                got: self.args.len(),
            });
        }
        params
            .iter()
            .zip(self.args)
            .map(|(param, value)| marshal_arg(&native_type_of(param)?, value))
            .collect()
    }
}

/// A `native` error as a [`MarshalError`].
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn native_err(e: native::Error) -> MarshalError {
    MarshalError::Native(e.to_string())
}

/// Loading and calling the native function — the convenience that spares an
/// [`ExternHandler`](crate::ExternHandler) from naming the [`native`] crate at all.
/// Only on `x86`/`x86_64`, where the crate can generate call stubs.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl ExternCall<'_> {
    /// Load this call's [`library`](Self::library), bind its
    /// [`entry_point`](Self::entry_point) with the marshalled signature, and
    /// return the bound [`native::Function`] — **ready to call,
    /// but not called**. Use this to inspect or cache the function; use
    /// [`call_native`](Self::call_native) to call it directly.
    pub fn native_function(&self) -> Result<native::Function, MarshalError> {
        let signature = self.native_signature()?;
        let library = native::Library::loaded(self.library).map_err(native_err)?;
        library
            .function(self.entry_point)
            .and_then(|builder| builder.signature(signature).build())
            .map_err(native_err)
    }

    /// Marshal, load the library, bind the function, **call it**, and marshal the
    /// return back to a VM [`Value`] — the whole P/Invoke in one call, so a
    /// handler is `Ok(v) => ExternOutcome::Value(v)`.
    ///
    /// # Safety
    /// This calls arbitrary native code. The caller must trust the resolved
    /// library and that the method's declared signature matches the real
    /// function, and accept whatever the native code does (it is outside the VM's
    /// sandbox). Only enable it for calls you mean to really execute.
    pub unsafe fn call_native(&self) -> Result<Value, MarshalError> {
        let function = self.native_function()?;
        let args = self.native_args()?;
        // SAFETY: the caller's contract (see this method's Safety section).
        let ret = unsafe { function.call_values(&args) }.map_err(native_err)?;
        value_from_native(&ret)
    }
}
