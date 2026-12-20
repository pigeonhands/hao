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
}

/// The call a [`Purity::Strict`] run stopped on (see
/// [`VmReport::impurity`](crate::VmReport::impurity)).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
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
        }
    }
}

/// Whether a catalog method has an effect outside the run, or a result that
/// depends on the machine or the moment rather than on its arguments: the
/// calls a [`Purity::Strict`] run refuses even though they are modeled.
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
