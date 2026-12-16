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
//! # #[cfg(any(target_arch = "x86", target_arch = "x86_64"))] {
//! use hao_vm::{ExternCall, ExternHandler, ExternOutcome};
//!
//! struct Native;
//! impl ExternHandler for Native {
//!     fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
//!         // SAFETY: we intend to really run this import's native library.
//!         match unsafe { call.call_native() } {
//!             Ok(value) => ExternOutcome::Value(value),
//!             Err(_) => ExternOutcome::Bail,
//!         }
//!     }
//! }
//! # }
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
use native::{CallConv, Signature, Type as NativeType, Value as NativeValue};

use crate::pinvoke::ExternCall;
use crate::value::{FloatWidth, Value};

/// Why a value or type couldn't be marshalled between the VM and the `native` crate.
#[derive(Debug, Clone)]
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
        other => return Err(MarshalError::UnsupportedType(format!("{other:?}"))),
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

/// Marshals one VM [`Value`] to a [`native::Value`](NativeValue) of the target type.
fn marshal_arg(target: &NativeType, v: &Value) -> Result<NativeValue, MarshalError> {
    let bad = || MarshalError::UnsupportedValue {
        expected: target.clone(),
    };
    Ok(match target {
        NativeType::I8 => NativeValue::I8(as_int(v).ok_or_else(bad)? as i8),
        NativeType::U8 => NativeValue::U8(as_int(v).ok_or_else(bad)? as u8),
        NativeType::I16 => NativeValue::I16(as_int(v).ok_or_else(bad)? as i16),
        NativeType::U16 => NativeValue::U16(as_int(v).ok_or_else(bad)? as u16),
        NativeType::I32 => NativeValue::I32(as_int(v).ok_or_else(bad)? as i32),
        NativeType::U32 => NativeValue::U32(as_int(v).ok_or_else(bad)? as u32),
        NativeType::I64 => NativeValue::I64(as_int(v).ok_or_else(bad)?),
        NativeType::U64 => NativeValue::U64(as_int(v).ok_or_else(bad)? as u64),
        NativeType::F32 => match v {
            Value::F64(f, _) => NativeValue::F32(*f as f32),
            _ => return Err(bad()),
        },
        NativeType::F64 => match v {
            Value::F64(f, _) => NativeValue::F64(*f),
            _ => return Err(bad()),
        },
        // A pointer-typed argument: null, or an integer handle / IntPtr. A string or
        // array would need owned backing storage the marshaller does not allocate.
        NativeType::Pointer => {
            let addr = as_int(v).ok_or_else(bad)?;
            NativeValue::Ptr(addr as usize as *mut std::ffi::c_void)
        }
        NativeType::Void | NativeType::Struct(_) => return Err(bad()),
    })
}

/// Converts a native return [`Value`](NativeValue) back into a VM [`Value`]. Integers
/// come back as `I32`/`I64`, floats as `F64` tagged with their width, and a pointer
/// as its address (`I64`) — a returned `char*`/handle is the pointer value, not a
/// dereferenced managed object. `void` is [`Value::Null`]; a by-value struct return
/// has no VM representation and errors.
pub fn value_from_native(v: &NativeValue) -> Result<Value, MarshalError> {
    Ok(match v {
        NativeValue::Void => Value::Null,
        NativeValue::I8(x) => Value::I32(*x as i32),
        NativeValue::U8(x) => Value::I32(*x as i32),
        NativeValue::I16(x) => Value::I32(*x as i32),
        NativeValue::U16(x) => Value::I32(*x as i32),
        NativeValue::I32(x) => Value::I32(*x),
        NativeValue::U32(x) => Value::I32(*x as i32),
        NativeValue::I64(x) => Value::I64(*x),
        NativeValue::U64(x) => Value::I64(*x as i64),
        NativeValue::F32(x) => Value::F64(*x as f64, FloatWidth::R4),
        NativeValue::F64(x) => Value::F64(*x, FloatWidth::R8),
        NativeValue::Ptr(p) => Value::I64(*p as usize as i64),
        NativeValue::Struct(_) => {
            return Err(MarshalError::UnsupportedType(
                "by-value struct return".into(),
            ));
        }
    })
}

/// Marshalling a resolved P/Invoke call site into the [`native`] crate. The
/// returned pieces do no I/O and perform no call — see the [module docs](self).
impl ExternCall<'_> {
    /// The [`native::Signature`](Signature) for this call's .NET
    /// [`MethodSig`], using the platform's default calling convention. For a
    /// non-default convention (e.g. 32-bit `stdcall`), rebuild it with
    /// [`SignatureBuilder::conv`](native::SignatureBuilder::conv).
    pub fn native_signature(&self) -> Result<Signature, MarshalError> {
        let sig: &MethodSig = self.signature;
        let mut builder = Signature::builder().conv(CallConv::default());
        for param in &sig.params {
            builder = builder.arg(native_type_of(param)?);
        }
        builder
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
    /// return the bound [`native::Function`](native::Function) — **ready to call,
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
