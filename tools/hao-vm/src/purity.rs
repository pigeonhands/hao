//! Strict pure evaluation: a run that refuses anything whose result isn't a
//! function of the method's arguments and the module alone.
//!
//! By default the VM is permissive, as folding wants: a BCL call it has no
//! model for is skipped (its result `Unknown`), `Console.WriteLine` is
//! accepted and dropped, and environment readers (`Environment.ProcessorCount`,
//! `DateTime.Now`, `Environment.NewLine`) answer the [`Host`](crate::Host)'s
//! fixed defaults. That is wrong for a caller that replaces a call by the
//! value the run computed, such as an inliner or a string decrypter: the
//! replacement would drop the call's effects or freeze one machine's
//! environment into the output. Under [`Purity::Strict`] the run stops on
//! the first such call instead, and says which (see [`Impurity`]).
//!
//! A strict run can still write a static field or an array it was handed,
//! and read a static another method changes. [`Purity::ArgumentsOnly`] stops
//! on those as well: its value is a function of the arguments alone, and the
//! run leaves nothing behind.
//!
//! ```
//! use hao::dotnet::il::{Emitter, Instruction};
//! use hao::prelude::well_known::{EnvironmentMethod, WellKnownMethod};
//! use hao::prelude::*;
//! use hao_vm::{eval, eval_pure, Value};
//!
//! let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let cpus = module
//!     .import_well_known_method(WellKnownMethod::Environment(
//!         EnvironmentMethod::GetProcessorCount,
//!     ))
//!     .unwrap();
//! // return Environment.ProcessorCount;
//! let body = Emitter::build(|e| {
//!     e.emit(Instruction::call(cpus));
//!     e.ret();
//! });
//! // Permissive: the host's default answer is folded in.
//! assert_eq!(eval(&body, &[]), Some(Value::I32(1)));
//! // Strict: it depends on the machine, so nothing is folded.
//! assert_eq!(eval_pure(&body, &[]), None);
//! ```

use hao::prelude::well_known::{
    AssemblyMethod, DateTimeMethod, GuidMethod, StringBuilderMethod, ThreadMethod, WellKnownMethod,
};

use crate::interp::UnmodeledCall;

/// How much of the outside world a run may touch (see the
/// [module docs](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
#[non_exhaustive]
pub enum Purity {
    /// Unmodeled calls are skipped, effects are accepted and environment
    /// readers answer the host's defaults: the most values fold.
    #[default]
    Permissive,
    /// The run stops on an unmodeled call, a call with an effect outside the
    /// run or one that reads the environment (see
    /// [`has_effect_or_reads_environment`]), and a P/Invoke call: a value it
    /// computes depends only on its arguments and the module.
    Strict,
    /// What [`Strict`](Purity::Strict) refuses, and the state a run could
    /// change or depend on: the value is a function of the arguments alone,
    /// and the run leaves nothing behind. It gives no value (and says why in
    /// [`VmReport::impurity`](crate::VmReport::impurity)) once the entry
    /// method or anything it reaches:
    ///
    /// - writes a static field ([`Impurity::StaticWrite`]);
    /// - writes an array, object or modeled BCL object that the run didn't
    ///   allocate, whether it came in as an argument or through a static
    ///   ([`Impurity::HeapWrite`]);
    /// - reads a static field whose value isn't known to be the same at
    ///   every call ([`Impurity::StaticRead`]), by name (`ldsfld`,
    ///   `ldsflda`) or through an address of it the run was handed.
    ///
    /// Which statics read the same at every call is the caller's to say,
    /// through
    /// [`VmOptions::invariant_statics`](crate::VmOptions::invariant_statics):
    /// when it is set, the run reads the statics it answers `true` for and
    /// no other. With none set the run reads only what it can tell for
    /// itself: an `initonly` field of a type that is immutable data (a
    /// number, `bool`, `char`, string, enum, or a struct made of those)
    /// whose type's initializer wasn't abandoned part-way. `initonly` fixes
    /// the slot only, so an `initonly` array or object, whose contents other
    /// code may write, is not read on the run's own word. A `const`
    /// (`literal`) field is always read.
    ///
    /// A type initializer the run triggers
    /// ([`VmOptions::init_types`](crate::VmOptions::init_types)) sets up its
    /// own type: it may read and write the statics of the types being
    /// initialized and whatever it allocates. Once it has finished, what it
    /// allocated belongs to those statics and is no longer the run's to
    /// write.
    ///
    /// ```
    /// use hao::dotnet::il::{Emitter, OpCode};
    /// use hao_vm::{Impurity, Purity, Run, Value, VmError, VmOptions};
    ///
    /// // static int First(int[] a) { a[0] = a[0] + 1; return a[0]; }
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ldc_i4(0);
    ///     e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4);
    ///     e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stelem_I4);
    ///     e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
    /// });
    /// let args = [Value::array(None, vec![Value::I32(1)])];
    /// let options = VmOptions { purity: Purity::ArgumentsOnly, ..VmOptions::default() };
    /// let run = Run::body(&body).args(&args).options(options);
    /// assert!(matches!(run.explained(), Err(VmError::Impure(Impurity::HeapWrite))));
    /// // Any other run changes the caller's array.
    /// assert_eq!(Run::body(&body).args(&args).value(), Some(Value::I32(2)));
    /// ```
    ArgumentsOnly,
}

/// What a run was refused (see
/// [`VmReport::impurity`](crate::VmReport::impurity)): the call a
/// [`Purity::Strict`] run stopped on, the write or read a
/// [`Purity::ArgumentsOnly`] run stopped on, or the static write of a run
/// with no [static store](crate::Run::statics) to keep it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
#[non_exhaustive]
pub enum Impurity {
    /// A BCL method no intrinsics handler models: what it would do isn't
    /// known.
    Unmodeled(UnmodeledCall),
    /// A modeled method with an effect outside the run (console output,
    /// sleeping, exiting) or that reads the environment (the clock, the
    /// machine, the platform's newline).
    EffectOrEnvironment(WellKnownMethod),
    /// A P/Invoke (`extern`) method, as `Namespace.Type::Name`.
    Extern(String),
    /// A write to a static field, as `Namespace.Type::Name`, outside the
    /// initializer of the type that declares it.
    StaticWrite(String),
    /// A read of a static field, as `Namespace.Type::Name`, whose value (or
    /// the contents of the array or object it holds) isn't known to be the
    /// same at every call.
    StaticRead(String),
    /// A write to an array, object or modeled BCL object the run didn't
    /// allocate.
    HeapWrite,
}

impl std::fmt::Display for Impurity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Impurity::Unmodeled(call) => write!(f, "unmodeled call to {call}"),
            Impurity::EffectOrEnvironment(method) => write!(
                f,
                "{} has an effect or reads the environment",
                UnmodeledCall::WellKnown(*method)
            ),
            Impurity::Extern(name) => write!(f, "P/Invoke call to {name}"),
            Impurity::StaticWrite(field) => write!(f, "write to static field {field}"),
            Impurity::StaticRead(field) => write!(f, "read of mutable static field {field}"),
            Impurity::HeapWrite => f.write_str("write to storage the run did not allocate"),
        }
    }
}

/// Whether a catalog method has an effect outside the run, or a result that
/// depends on the machine or the moment rather than on its arguments: the
/// calls a [`Purity::Strict`] or [`Purity::ArgumentsOnly`] run refuses even
/// though they are modeled.
///
/// Console and file IO, the environment, the debugger, the garbage
/// collector, unmanaged memory, the platform, the current app domain,
/// tasks, sleeping and yielding the thread, loading an assembly or asking
/// where it lives, the current time and conversions to or from local time,
/// new GUIDs, and `StringBuilder.AppendLine` (which writes the platform's
/// newline). Every other catalog method computes its result from its
/// arguments; a stream, builder or collection it changes is the run's own.
/// Reading the module's own manifest resources is module data, not
/// environment.
pub fn has_effect_or_reads_environment(method: WellKnownMethod) -> bool {
    use WellKnownMethod as W;
    match method {
        W::Console(_)
        | W::Environment(_)
        | W::File(_)
        | W::Debugger(_)
        | W::Gc(_)
        | W::Marshal(_)
        | W::RuntimeInformation(_)
        | W::AppDomain(_)
        | W::Task(_)
        | W::TaskT(_) => true,
        W::Thread(method) => match method {
            ThreadMethod::Sleep | ThreadMethod::SpinWait | ThreadMethod::Yield => true,
            ThreadMethod::MemoryBarrier => false,
        },
        W::Assembly(method) => matches!(
            method,
            AssemblyMethod::GetLocation | AssemblyMethod::LoadFrom
        ),
        W::DateTime(method) => matches!(
            method,
            DateTimeMethod::get_Now
                | DateTimeMethod::get_UtcNow
                | DateTimeMethod::get_Today
                | DateTimeMethod::ToLocalTime
                | DateTimeMethod::ToUniversalTime
        ),
        W::Guid(method) => method == GuidMethod::NewGuid,
        W::StringBuilder(method) => matches!(
            method,
            StringBuilderMethod::AppendLine
                | StringBuilderMethod::AppendLineStr
                | StringBuilderMethod::AppendLineInterpolated
        ),
        // Value computations, and objects of the run's own.
        _ => false,
    }
}
