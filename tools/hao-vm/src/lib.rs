//! `hao-vm` — a sandboxed static .NET IL evaluator built on [`hao`].
//!
//! It interprets method bodies without any runtime: it never calls the target,
//! touches the real heap, or starts threads. Two layers share one [`Value`]
//! model:
//!
//! - [`emul`] — an abstract emulator over a model stack: it folds constant
//!   arithmetic, bitwise/shift/conversion ops, arrays and managed pointers, and
//!   yields [`Unknown`](value::Value::Unknown) for anything it can't resolve
//!   (loads, calls). It never follows control flow — one straight-line pass.
//! - [`interp`] — a bounded concrete interpreter that *does* follow branches and
//!   loops (under a step budget) and can execute in-module static/generic calls,
//!   static fields, `RuntimeHelpers.InitializeArray` (FieldRVA), a modeled
//!   `MemoryStream`, and the pure `Encoding`/`Buffer` helpers. It is enough to
//!   run the self-contained decoders obfuscators emit.
//!
//! This is a *static analysis* evaluator — a tool for const-folding, decryption
//! and IL analysis — not a conformant CLR: it has no GC, threading, reflection
//! or exception semantics, and models only the BCL surface analysis needs. It
//! depends on nothing but `hao`, so it builds for `wasm32`.
//!
//! # Example
//!
//! Interpret a method body with concrete arguments. [`eval`] follows the control
//! flow and returns the value the method computes, or `None` if an argument it
//! needs isn't known (so you only ever get a *correct* constant, never a guess):
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{eval, Value};
//!
//! // int Triple(int x) => x * 6 / 2;
//! let body = Emitter::build(|e| {
//!     e.ldarg(0);
//!     e.ldc_i4(6);
//!     e.op(OpCode::Mul);
//!     e.ldc_i4(2);
//!     e.op(OpCode::Div);
//!     e.ret();
//! });
//!
//! assert_eq!(eval(&body, &[Value::I32(7)]), Some(Value::I32(21)));
//! // An unknown argument can't be folded, so evaluation declines.
//! assert_eq!(eval(&body, &[Value::Unknown]), None);
//! ```
//!
//! For the abstract [`Emulator`], object support and decoder-style decryption,
//! see the module docs and the crate's `examples/`.
//!
//! # Capabilities
//!
//! A [`Vm`] decides, per opcode, how a run handles it, so you can **restrict**
//! which opcodes untrusted IL may use, **override** an opcode, or **trace** every
//! one. Install it through [`VmOptions::vm`] (the default, `None`, is the plain
//! interpreter — every opcode enabled).
//!
//! Sandbox untrusted IL by enabling only the opcodes it may use
//! ([`Vm::empty`], [`Vm::sandbox`]) or disabling the ones it must not; reaching a
//! disabled opcode stops the run and is recorded in [`VmReport::missing`]. Here a
//! VM that forbids multiplication declines a body that multiplies:
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{eval_with_statics_options, StaticStore, Value, Vm, VmOptions};
//!
//! // int Double(int x) => x * 2;
//! let body = Emitter::build(|e| {
//!     e.ldarg(0);
//!     e.ldc_i4(2);
//!     e.op(OpCode::Mul);
//!     e.ret();
//! });
//!
//! let vm = Vm::full().disable(OpCode::Mul);
//! let opts = VmOptions { vm: Some(&vm), ..VmOptions::default() };
//! // The run can't take the `mul`, so it folds nothing.
//! let out = eval_with_statics_options(&body, &[Value::I32(21)], &mut StaticStore::new(), opts);
//! assert_eq!(out, None);
//!
//! // `Vm::sandbox()` is the ready-made allow-list: computation only, with no
//! // opcode that invokes, allocates or touches a static.
//! assert_eq!(Vm::sandbox().can_run(&body), Ok(()));
//! assert!(Vm::sandbox().disabled().any(|opcode| opcode == OpCode::Call));
//! ```
//!
//! Trace or decorate without changing semantics: [`Vm::inspect`] observes every
//! instruction before it runs (for `Vm::override_op` + [`builtin_step`] wrapping
//! one opcode, see [`vm`]):
//!
//! ```
//! use std::cell::Cell;
//! use std::rc::Rc;
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{eval_with_statics_options, StaticStore, Value, Vm, VmOptions};
//!
//! // int Inc(int x) => x + 1;
//! let body = Emitter::build(|e| {
//!     e.ldarg(0);
//!     e.ldc_i4(1);
//!     e.op(OpCode::Add);
//!     e.ret();
//! });
//!
//! let seen = Rc::new(Cell::new(0u32));
//! let tally = seen.clone();
//! let vm = Vm::full().inspect(move |_insn| tally.set(tally.get() + 1));
//! let opts = VmOptions { vm: Some(&vm), ..VmOptions::default() };
//! let out = eval_with_statics_options(&body, &[Value::I32(41)], &mut StaticStore::new(), opts);
//! assert_eq!(out, Some(Value::I32(42)));   // semantics unchanged
//! assert_eq!(seen.get(), 4);               // ldarg.0, ldc.i4.1, add, ret
//! ```
//!
//! The [`OnMissing`] policy (a [`VmOptions`] field) chooses whether a disabled
//! opcode surfaces loudly as [`VmError::MissingCapability`] or bails quietly, and
//! the [`pinvoke`] module adds an [`ExternHandler`] hook for native
//! (`[DllImport]`) calls. See the [`vm`] module for the full registration model.
//!
//! # Layout
//!
//! - [`value`] — the [`Value`] model shared by both layers.
//! - [`emul`] — the abstract emulator (one straight-line instruction at a time).
//! - [`interp`] — the concrete, control-flow-following interpreter.
//! - [`debug`] — a [`DebugHook`] that sees each instruction of a run and can
//!   change the frame, jump or stop: what a debugger is built on.
//! - [`pinvoke`] — the [`ExternHandler`] hook for resolving `call`s to native
//!   (`[DllImport]`) methods with canned values or a real native library.
//! - [`external`] — the [`ExternalModules`] hook that finds members of other
//!   assemblies, so a call into a loaded dependency runs that method's IL.
//! - [`purity`] — [`Purity::Strict`] runs, which stop on unmodeled calls,
//!   effects and environment reads, so their result can replace the call,
//!   and [`Purity::ArgumentsOnly`] runs, which also stop on static writes,
//!   writes to storage they were handed and reads of mutable statics.
//! - `pinvoke_native` — marshals an `ExternCall` into the `native` crate so a
//!   handler can call the real library (the `native` feature).
//! - `intrinsics` — the BCL methods the interpreter models directly, one
//!   submodule per .NET namespace; the extension point for new library support
//!   (crate-internal). Unmodeled calls fall back to a signature-driven stub.
//! - `opcodes` — opcode classification driving interpretability (crate-internal).

pub mod convert;
pub mod debug;
pub mod emul;
pub mod external;
pub mod interp;
pub mod pinvoke;
#[cfg(feature = "native")]
pub mod pinvoke_native;
pub mod purity;
pub mod value;
pub mod vm;

mod bcl_value;
mod enums;
mod hierarchy;
mod intrinsics;
mod opcodes;
mod provenance;
mod raw;
mod runtime_type;
mod statics;
mod storage;
mod vm_string;

/// The [`native`](https://crates.io/crates/native) crate, re-exported so an
/// embedder using the `native` feature can reach its `Library`/`Function`/`Value`
/// without depending on it directly (the `native` feature).
#[cfg(feature = "native")]
pub use ::native;
pub use bcl_value::BclValue;
pub use convert::{into_vm, IntoVmObject, IntoVmValue};
pub use debug::{DebugAction, DebugHook, Frame, FrameBody};
pub use emul::{Emulator, Fault};
pub use external::{ExternalModules, LoadedDependencies};
#[cfg(feature = "std-fs")]
pub use interp::StdFileIo;
pub use interp::{
    builtin_step, eval, eval_pure, eval_with_budget, eval_with_statics, eval_with_statics_options,
    is_interpretable, is_interpretable_with_statics, run_method, run_method_explained,
    run_method_explained_with, run_method_instantiated, run_method_reported_with, run_method_with,
    run_method_with_options, Ctx, DefaultEnv, EnvProvider, FileIo, Host, Instantiation, Limit,
    ResourceProvider, Run, RunCache, RunCtx, StaticField, StaticStore, Step, StopSite,
    UnmodeledCall, VmError, VmLimits, VmOptions, VmReport, VmWarning, MAX_UNMODELED_CALLS,
};
pub use intrinsics::{
    DefaultIntrinsics, Dictionary, HashSet, Intrinsic, IntrinsicCall, Intrinsics, Invoked, List,
    Queue, Stack, Thrown,
};
pub use pinvoke::{ExternCall, ExternHandler, ExternOutcome};
#[cfg(feature = "native")]
pub use pinvoke_native::{native_type_of, value_from_native, MarshalError};
pub use purity::{has_effect_or_reads_environment, Impurity, Purity};
pub use runtime_type::{BaseType, RuntimeType};
pub use value::{
    Array, ArrayEnumerator, ByteStream, Native, NativeObject, ObjectBuilder, ObjectState,
    ObjectVirtual, StreamWriteError, TextEncoding, Value, VirtualDispatch,
};
pub use vm::{Inspector, OnMissing, OpCodeHandle, OpHandler, Vm};
pub use vm_string::VmString;
