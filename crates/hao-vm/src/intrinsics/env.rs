//! `System.Environment` intrinsics, backed by a host-supplied [`EnvProvider`].
//!
//! These are the environment-dependent values the interpreter cannot know on
//! its own (how many CPUs the target would see, …). With no provider they
//! degrade to `Unknown` like any unmodeled BCL call; with one, a deobfuscator
//! folds an environment-keyed predicate to a concrete, controlled value.

use hao::prelude::well_known::EnvironmentMethod;

use crate::emul::Emulator;
use crate::interp::EnvProvider;
use crate::value::Value;

/// A `System.Environment` member the interpreter models.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    ProcessorCount,
}

pub(crate) fn recognize(m: EnvironmentMethod) -> Option<Op> {
    match m {
        EnvironmentMethod::GetProcessorCount => Some(Op::ProcessorCount),
        _ => None,
    }
}

/// `ProcessorCount` is a no-argument static getter: push the configured value,
/// or `Unknown` when no [`EnvProvider`] is set (so it degrades gracefully).
pub(crate) fn apply(op: Op, emu: &mut Emulator, env: Option<&dyn EnvProvider>) -> Option<()> {
    match op {
        Op::ProcessorCount => {
            emu.push(env.map_or(Value::Unknown, |e| Value::I32(e.processor_count())));
        }
    }
    Some(())
}
