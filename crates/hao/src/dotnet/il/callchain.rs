//! The [`callchain!`](crate::callchain) macro's support types: declarative
//! method bodies for `[UnmanagedCallersOnly]` entry points that run a chain of
//! native calls in one cooperative-GC scope.
//!
//! # The pattern
//!
//! Calling managed methods one `calli` at a time from native code leaves the
//! thread in preemptive GC mode between calls, so the GC can compact the heap
//! and relocate any managed object whose raw pointer is held across the
//! sequence.  The fix is to run the whole sequence inside a single
//! `[UnmanagedCallersOnly]` method whose internal `calli`s all carry
//! `modopt(CallConvSuppressGCTransition)`: the thread stays in cooperative
//! mode from entry to exit and the GC cannot move anything mid-chain.
//!
//! Chain assemblies are built at runtime, after the CLR is attached, so the
//! method pointers to call are already known when the IL is emitted.
//! [`callchain!`](crate::callchain) therefore **bakes them into the IL as
//! constants** (`ldc.i8` + `conv.i`, the [`Emitter::call_native`] technique)
//! instead of threading them through an argument buffer; per-call scalars are
//! ordinary method parameters.  The macro generates the whole method shape:
//! the baked-pointer and parameter prologue, the calli chain with null-check
//! error exits, declarative result marshalling through a `#[repr(C)]` struct,
//! and the try/catch skeleton returning `0` on success, a declared error code
//! on a failed check, and `-1` on a managed exception.
//!
//! Chain values are uniformly `i64` (the UnmanagedCallersOnly scalar
//! constraint); anything irregular goes in a `raw |e| { .. }` block, which
//! receives the real [`Emitter`] with every chain local (`u16`) and error
//! label ([`EmitLabel`](crate::dotnet::il::EmitLabel)) in scope.
//!
//! The `callchain!` macro itself is a procedural macro in the `hao-macros`
//! crate, re-exported as [`crate::callchain`].
//!
//! [`Emitter`]: crate::dotnet::il::Emitter
//! [`Emitter::call_native`]: crate::dotnet::il::Emitter::call_native

use crate::dotnet::entries::well_known::{SystemRuntimeCompilerServicesType, SystemType};
use crate::dotnet::entries::TypeDefOrRef;
use crate::Module;

/// The per-module type imports a [`callchain!`](crate::callchain) body needs:
/// the catch type and the two calling-convention modifier types for the
/// `SuppressGCTransition` calli signatures.
///
/// The underlying well-known types are always the same, but `TypeDefOrRef`
/// handles are imports of a specific module, so they are resolved against the
/// module being built — either with [`ChainImports::resolve`] or by filling
/// the fields from handles already imported elsewhere.
pub struct ChainImports {
    /// `System.Exception`, the type the chain's error handler catches.
    pub exception: TypeDefOrRef,
    /// `System.Runtime.CompilerServices.CallConvCdecl`, a `calli` return-type modifier.
    pub callconv_cdecl: TypeDefOrRef,
    /// `System.Runtime.CompilerServices.CallConvSuppressGCTransition`, a `calli`
    /// return-type modifier.
    pub callconv_suppress_gc: TypeDefOrRef,
}

impl ChainImports {
    /// Imports `System.Exception`, `CallConvCdecl` and
    /// `CallConvSuppressGCTransition` from corlib into `module`.
    pub fn resolve(module: &mut Module) -> crate::error::Result<Self> {
        Ok(Self {
            exception: module.corlib_type(SystemType::Exception)?,
            callconv_cdecl: module.corlib_type(SystemRuntimeCompilerServicesType::CallConvCdecl)?,
            callconv_suppress_gc: module
                .corlib_type(SystemRuntimeCompilerServicesType::CallConvSuppressGCTransition)?,
        })
    }
}
