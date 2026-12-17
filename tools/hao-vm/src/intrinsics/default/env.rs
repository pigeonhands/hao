//! `System.Environment` intrinsics, read from the run's [`EnvProvider`]: the
//! environment-dependent values (how many CPUs the target sees, …) come from
//! the host, which reports fixed defaults unless the embedder supplies its own.

use hao::prelude::well_known::EnvironmentMethod;

use crate::emul::Emulator;
use crate::interp::EnvProvider;
use crate::value::Value;

/// A `System.Environment` member the interpreter models.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    ProcessorCount,
    NewLine,
}

pub(crate) fn recognize(m: EnvironmentMethod) -> Option<Op> {
    match m {
        EnvironmentMethod::GetProcessorCount => Some(Op::ProcessorCount),
        EnvironmentMethod::GetNewLine => Some(Op::NewLine),
        _ => None,
    }
}

/// `ProcessorCount` and `NewLine` are no-argument static getters.
pub(crate) fn apply(op: Op, emu: &mut Emulator, env: &dyn EnvProvider) -> Option<()> {
    match op {
        Op::ProcessorCount => emu.push(Value::I32(env.processor_count())),
        Op::NewLine => emu.push(Value::Str(env.new_line())),
    }
    Some(())
}
