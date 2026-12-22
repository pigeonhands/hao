//! `hao-vm` runs .NET method bodies without a runtime, built on [`hao`].
//!
//! A [`Run`] interprets a method's IL on values you give it and hands back
//! the value it returns, or says why it has none. Nothing of the target
//! executes: there is no CLR, no JIT, no real heap and no thread, and by
//! default no file, clock or native library is touched either. It is made
//! for folding constants, resolving branch conditions and running the
//! self-contained decoders obfuscators emit, on input that isn't trusted.
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{Run, Value, VmError};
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
//! let args = [Value::I32(7)];
//! assert_eq!(Run::body(&body).args(&args).value(), Some(Value::I32(21)));
//!
//! // A value the run needs but doesn't know is never guessed.
//! let unknown = [Value::Unknown];
//! assert_eq!(Run::body(&body).args(&unknown).value(), None);
//! assert!(matches!(
//!     Run::body(&body).args(&unknown).explained(),
//!     Err(VmError::Unresolved(_))
//! ));
//! ```
//!
//! # Running
//!
//! [`Run::method`] targets a method of a loaded or built [`hao::Module`],
//! [`Run::body`] a bare body, [`Run::body_of`] a body run as a given
//! method's. Before it starts, a run takes its
//! [arguments](Run::args), a [`StaticStore`](Run::statics) that keeps static
//! fields from one run to the next, [`VmOptions`](Run::options), the
//! [type arguments](Run::instantiation) of a generic method, and a
//! [`RunCache`](Run::caches) shared with other runs of the module. It ends
//! one of four ways:
//!
//! - [`Run::value`]: the value, or `None`;
//! - [`Run::explained`]: the value, or the [`VmError`] that says why not (a
//!   limit, an exception with its object, an impurity, an opcode the [`Vm`]
//!   doesn't allow);
//! - [`Run::reported`]: the value with the whole [`VmReport`]: where the run
//!   stopped, the calls nothing modeled, the steps and heap it used;
//! - [`Run::explained_with_report`]: the value or its [`VmError`], and the
//!   report either way.
//!
//! [`eval`] and [`run_method`] are shorthands for a run with only arguments.
//!
//! The interpreter follows branches, loops and calls into the module's own
//! methods, including virtual, interface, generic and delegate calls. It
//! models objects, structs, arrays, pointers, static fields, boxing and
//! exception handling (`try`/`catch`/`filter`/`finally`, with the runtime's
//! two passes), and every ECMA-335 opcode. A BCL method has no IL here, so
//! the run's [`Intrinsics`] answer for it: strings, numbers, collections,
//! LINQ, streams, `Type` objects, tasks and more are modeled, and a call
//! nothing models yields [`Value::Unknown`] and is listed in the report.
//!
//! It is not a CLR. There is no garbage collector, finalizer or second
//! thread; reflection goes as far as `Type` objects and their members'
//! names; the environment a run sees is fixed unless a host supplies one.
//!
//! # Bounds
//!
//! [`VmLimits`] cap a run's steps (across nested calls), call depth, array
//! length and heap bytes, so a loop that never ends or an allocation sized
//! by hostile IL stops the run with [`VmError::LimitExceeded`]. A
//! [`Purity`] policy stops a run whose value would depend on more than its
//! inputs, and a [`Vm`] restricts or overrides individual opcodes.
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
//! use hao_vm::{Run, Value, Vm, VmError, VmOptions};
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
//! let options = VmOptions { vm: Some(&vm), ..VmOptions::default() };
//! let args = [Value::I32(21)];
//! // The run can't take the `mul`, and says so.
//! let out = Run::body(&body).args(&args).options(options).explained();
//! assert!(matches!(out, Err(VmError::MissingCapability(OpCode::Mul))));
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
//! use hao_vm::{Run, Value, Vm, VmOptions};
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
//! let options = VmOptions { vm: Some(&vm), ..VmOptions::default() };
//! let args = [Value::I32(41)];
//! let out = Run::body(&body).args(&args).options(options).value();
//! assert_eq!(out, Some(Value::I32(42)));   // semantics unchanged
//! assert_eq!(seen.get(), 4);               // ldarg.0, ldc.i4.1, add, ret
//! ```
//!
//! The [`OnMissing`] policy (a [`VmOptions`] field) chooses whether a disabled
//! opcode surfaces loudly as [`VmError::MissingCapability`] or bails quietly, and
//! the [`pinvoke`] module adds an [`ExternHandler`] hook for native
//! (`[DllImport]`) calls. See the [`vm`] module for the full registration model.
//!
//! # Debugging
//!
//! A [`DebugHook`] set on [`Host::debug`] is called before every instruction
//! of every frame with a [`Frame`]: the method, call depth, instruction
//! index, machine state and static store. It may change any of them
//! (editing the body gives the frame its own copy), and answers with a
//! [`DebugAction`]: go on, jump, or stop the run.
//!
//! ```
//! use hao::dotnet::il::{Emitter, OpCode};
//! use hao_vm::{DebugAction, DebugHook, Frame, Host, Run, Value, VmError, VmOptions};
//!
//! /// Stops the run when it reaches a multiplication.
//! struct StopAtMul;
//! impl DebugHook for StopAtMul {
//!     fn step(&self, frame: &mut Frame<'_>) -> DebugAction {
//!         match frame.body.instructions[frame.pc].opcode {
//!             OpCode::Mul => DebugAction::Stop,
//!             _ => DebugAction::Continue,
//!         }
//!     }
//! }
//!
//! let body = Emitter::build(|e| {
//!     e.ldarg(0).ldc_i4(2).op(OpCode::Mul).ret();
//! });
//! let host = Host { debug: Some(&StopAtMul), ..Host::default() };
//! let options = VmOptions { host, ..VmOptions::default() };
//! let args = [Value::I32(4)];
//! let out = Run::body(&body).args(&args).options(options).explained();
//! assert!(matches!(out, Err(VmError::Stopped)));
//! ```
//!
//! # Type initializers
//!
//! By default a static field holds what the caller put in the
//! [`StaticStore`], and one nobody wrote reads as `Unknown`. With
//! [`VmOptions::init_types`] a type is initialized as .NET initializes it:
//! its static constructor runs the first time a run reads or writes one of
//! its statics or runs one of its methods, once per store, and a
//! constructor that throws makes each later use throw
//! `TypeInitializationException`.
//!
//! # Rust values as arguments
//!
//! [`IntoVmValue`] turns a Rust scalar or string into a [`Value`], and
//! [`IntoVmObject`] turns a struct deriving `hao::dotnet::bind::DotnetObject`
//! into an object of the .NET type it mirrors, resolved in a module (see
//! [`convert`]). [`ObjectBuilder`] builds an object field by field.
//!
//! # Features
//!
//! - `std-fs` (default): [`StdFileIo`], a [`FileIo`] over `std::fs` a host
//!   can hand the run so `File.ReadAllBytes` reads real files.
//! - `compression` (default): `DeflateStream`/`GZipStream` decompression.
//! - `hashing` (default): `SHA256`/`SHA1`/`MD5` over known bytes.
//! - `native`: `pinvoke_native`, which marshals an [`ExternCall`] into the
//!   `native` crate so an [`ExternHandler`] can call the real library.
//! - `reflect`: derives `facet::Facet` on the report, error and option types
//!   ([`VmReport`], [`VmWarning`], [`Limit`], [`OnMissing`], [`Purity`], …),
//!   so a host with a reflection-based runtime can expose them.
//!
//! Beyond `hao` the crate depends on `rust_decimal` (for `System.Decimal`),
//! and on `flate2`, the RustCrypto hashes, `native` and `facet` only under
//! their features. Every default dependency is pure Rust, so the crate
//! builds for `wasm32` (drop `std-fs` there).
//!
//! # Layout
//!
//! - [`interp`] — the interpreter: [`Run`], its options, limits and report.
//! - [`emul`] — the [`Emulator`]: the machine state of one frame, and an
//!   abstract single-instruction emulator usable on its own to fold a
//!   straight-line run of instructions.
//! - [`value`] — the [`Value`] model both share.
//! - [`vm`] — the [`Vm`] of per-opcode handles: restrict, override, trace.
//! - [`purity`] — [`Purity::Strict`] runs, which stop on unmodeled calls,
//!   effects and environment reads, so their result can replace the call,
//!   and [`Purity::ArgumentsOnly`] runs, which also stop on static writes,
//!   writes to storage they were handed and reads of mutable statics.
//! - [`debug`] — the [`DebugHook`] a debugger is built on.
//! - [`pinvoke`] — the [`ExternHandler`] hook for resolving `call`s to native
//!   (`[DllImport]`) methods with canned values or a real native library.
//! - [`external`] — the [`ExternalModules`] hook that finds members of other
//!   assemblies, so a call into a loaded dependency runs that method's IL.
//! - [`convert`] — Rust values as VM arguments.
//! - `intrinsics` — the BCL members modeled directly, one submodule per .NET
//!   namespace, behind the [`Intrinsics`] trait a host can wrap or replace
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
    builtin_step, eval, eval_pure, is_interpretable, is_interpretable_with_statics, run_method,
    run_method_explained, run_method_instantiated, Ctx, DefaultEnv, EnvProvider, FileIo, Host,
    Initialization, Instantiation, Limit, ResourceProvider, Run, RunCache, RunCtx, StaticField,
    StaticStore, StaticsUsed, Step, StopSite, TypeUsed, TypeUses, UnmodeledCall, VmError, VmLimits,
    VmOptions, VmReport, VmWarning, MAX_UNMODELED_CALLS,
};
#[allow(deprecated)]
pub use interp::{
    eval_with_budget, eval_with_statics, eval_with_statics_options, run_method_explained_with,
    run_method_reported_with, run_method_with, run_method_with_options,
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

/// The README, so its examples are compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
