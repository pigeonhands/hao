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
//! # Layout
//!
//! - [`value`] — the [`Value`] model shared by both layers.
//! - [`emul`] — the abstract emulator (one straight-line instruction at a time).
//! - [`interp`] — the concrete, control-flow-following interpreter.
//! - [`debug`] — a [`DebugHook`] that sees each instruction of a run and can
//!   change the frame, jump or stop: what a debugger is built on.
//! - [`pinvoke`] — the [`ExternHandler`] hook for resolving `call`s to native
//!   (`[DllImport]`) methods with canned values or a real native library.
//! - `intrinsics` — the BCL methods the interpreter models directly, one
//!   submodule per .NET namespace; the extension point for new library support
//!   (crate-internal). Unmodeled calls fall back to a signature-driven stub.
//! - `opcodes` — opcode classification driving interpretability (crate-internal).

pub mod convert;
pub mod debug;
pub mod emul;
pub mod interp;
pub mod pinvoke;
pub mod value;
pub mod vm;

mod intrinsics;
mod opcodes;
mod statics;

pub use convert::{into_vm, IntoVmObject, IntoVmValue};
pub use debug::{DebugAction, DebugHook, Frame};
pub use emul::Emulator;
#[cfg(feature = "std-fs")]
pub use interp::StdFileIo;
pub use interp::{
    builtin_step, eval, eval_with_budget, eval_with_statics, is_interpretable,
    is_interpretable_with_statics, run_method, run_method_explained, run_method_explained_with,
    run_method_with, run_method_with_options, Ctx, EnvProvider, FileIo, Host, Limit,
    ResourceProvider, StaticStore, Step, VmError, VmLimits, VmOptions, VmReport,
};
pub use pinvoke::{ExternCall, ExternHandler, ExternOutcome};
pub use value::{
    Array, ArrayEnumerator, ByteStream, Native, NativeObject, ObjectBuilder, ObjectState,
    ObjectVirtual, TextEncoding, Value, VirtualDispatch,
};
pub use vm::{Inspector, OnMissing, OpCodeHandle, OpHandler, Vm};
