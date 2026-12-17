//! `System.Environment` intrinsics, read from the run's [`EnvProvider`]: the
//! environment-dependent values (how many CPUs the target sees, …) come from
//! the host, which reports fixed defaults unless the embedder supplies its own.

use hao::prelude::well_known::EnvironmentMethod;

use crate::interp::EnvProvider;
use crate::intrinsics::Intrinsic;
use crate::value::Value;

/// `ProcessorCount` and `NewLine` are no-argument static getters.
pub(super) fn call(m: EnvironmentMethod, env: &dyn EnvProvider) -> Intrinsic {
    match m {
        EnvironmentMethod::GetProcessorCount => Intrinsic::Value(Value::I32(env.processor_count())),
        EnvironmentMethod::GetNewLine => Intrinsic::Value(Value::Str(env.new_line())),
        _ => Intrinsic::Unhandled,
    }
}
