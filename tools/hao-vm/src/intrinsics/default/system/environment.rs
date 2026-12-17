//! `System.Environment` intrinsics, read from the handler's
//! [`EnvProvider`](crate::EnvProvider): the environment-dependent values (how
//! many CPUs the target sees, …) are fixed defaults unless the embedder
//! supplies its own.

use hao::prelude::well_known::EnvironmentMethod;

use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::Value;

/// `ProcessorCount` and `NewLine` are no-argument static getters.
pub(in crate::intrinsics::default) fn call(
    m: EnvironmentMethod,
    intrinsics: &DefaultIntrinsics,
) -> Intrinsic {
    match m {
        EnvironmentMethod::GetProcessorCount => {
            Intrinsic::Value(Value::I32(intrinsics.env.processor_count()))
        }
        EnvironmentMethod::GetNewLine => Intrinsic::Value(Value::Str(intrinsics.env.new_line())),
        _ => Intrinsic::Unhandled,
    }
}
