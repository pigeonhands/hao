//! A bounded concrete interpreter for side-effect-free methods.
//!
//! Where [`emul`](crate::emul) abstractly interprets one straight-line
//! run (and bails at the first branch), this executes a whole method with
//! *concrete* arguments, following branches and loops with a program counter
//! until it hits `ret` — bounded by a step budget so it always terminates.
//!
//! It only runs methods that pass [`is_interpretable`]: value computation,
//! local/argument traffic and control flow, plus the field and array access and
//! the interpreter-modeled calls it supports (and, via
//! [`is_interpretable_with_statics`], static fields) — but no exception handling.
//! That makes it safe to replace a call to such a method with the value it returns,
//! and it is exactly what the numeric constant decoders obfuscators emit (pure
//! integer math, often with a loop) reduce to.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, Method};
use hao::dotnet::il::{Instruction, MemberToken, MethodBody, OpCode, Operand};

use crate::debug::DebugHook;
use crate::emul::Emulator;
use crate::external::ExternalModules;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic, IntrinsicCall, Intrinsics};
use crate::pinvoke::{ExternCall, ExternHandler, ExternOutcome};
use crate::purity::{Impurity, Purity};
use crate::statics::TypeInit;
pub use crate::statics::{StaticField, StaticStore};
use crate::value::{Object, ObjectState, Value};
use crate::vm::{OnMissing, OpCodeHandle, Vm};
use crate::{intrinsics, opcodes};
use hao::prelude::well_known::{SystemType, WellKnownMethod};

mod base_constructor;
mod boxing;
mod caches;
mod call;
mod casts;
mod constrained;
mod delegates;
mod dispatch;
mod eh;
mod faults;
mod frame;
mod gate;
mod generics;
mod indirect;
mod options;
pub(crate) mod reentry;
mod report;
mod route;
mod run;
mod static_fields;
mod step;
#[cfg(test)]
mod tests;

pub use caches::RunCache;
pub(crate) use caches::RunCaches;
pub use call::callee_method;
use call::*;
pub(crate) use casts::instance_of;
pub(crate) use delegates::{delegate_of, invocation_list};
pub use delegates::{Delegate, FunctionPointer};
pub(crate) use faults::dereferences;
pub(crate) use frame::*;
pub(crate) use gate::interpretable;
pub use gate::{is_interpretable, is_interpretable_with_statics};
pub(crate) use generics::type_token;
pub use generics::Instantiation;
pub use options::*;
pub use report::*;
pub use run::*;
pub use step::builtin_step;

/// Maximum nested in-module call depth before giving up (guards recursion).
pub(crate) const MAX_CALL_DEPTH: usize = 64;

/// Initializes the type that declares `field` (see
/// [`ensure_init`](crate::statics::ensure_init)): [`TypeInit::Threw`] when its
/// initializer threw, so the access throws `TypeInitializationException`.
fn init_owner(field: &StaticField, run: &mut RunCtx<'_, '_>, depth: usize) -> TypeInit {
    match field.field.get().declaring_type.upgrade() {
        Some(ty) => crate::statics::ensure_init(&ty, &field.type_args, run, depth),
        None => TypeInit::Ready,
    }
}

/// The outcome of executing one instruction: what the driver loop should do with
/// the program counter next. This is the unit the single opcode-semantics core
/// ([`builtin_step`]) speaks, so the concrete pc-loop (here) and later an
/// abstract driver share one set of handlers.
pub enum Step {
    /// Fall through to the next instruction (`pc + 1`).
    Advance,
    /// Jump to an absolute instruction index.
    Jump(usize),
    /// The method returned this value (`ret`).
    Return(Value),
    /// Couldn't evaluate — abandon the whole run (the `None`-is-a-bail contract).
    Bail,
    /// Throw this exception (`throw`, or a runtime fault such as a failed
    /// cast): the frame's handlers, then its callers', take it.
    Throw(Value),
    /// `rethrow`: throw the exception the enclosing catch handler caught.
    Rethrow,
    /// `leave`: exit protected regions to this instruction, running their
    /// `finally` blocks on the way.
    Leave(usize),
    /// `endfinally`: the `finally` or `fault` block is done.
    EndFinally,
    /// `endfilter`: whether the filter's handler takes the exception.
    EndFilter(bool),
}

/// How a frame ended.
pub(crate) enum Exit {
    /// It returned this value.
    Return(Value),
    /// An exception left it, and the frames in `pending` (innermost first,
    /// this one last), whose `finally`/`fault` blocks haven't run yet.
    Throw(Value, Vec<Suspended>),
    /// A suspended frame's `finally`/`fault` blocks are done.
    Unwound,
    /// It couldn't be evaluated.
    Bail,
}

/// What a step works in beyond the machine state: the [run](RunCtx) the
/// frame belongs to, and where in the frame the instruction is (its call
/// depth, the instruction stream and index, for branch targets and the
/// call-site lookups that read neighbouring instructions). Built per
/// instruction over reborrows, so it holds no state of its own beyond `pc`.
pub struct Ctx<'c, 'm> {
    /// What the frame shares with every other frame of the run.
    pub run: RunCtx<'c, 'm>,
    /// How many calls deep the frame is; the run's entry frame is at 0.
    pub depth: usize,
    /// The frame's instructions.
    pub code: &'c [Instruction],
    /// The index in `code` of the instruction being run.
    pub pc: usize,
    /// The type arguments the frame runs under.
    pub generics: &'c Instantiation,
    /// The frames an exception thrown by this step's call already left, for
    /// the frame's handlers to finish once one takes it.
    pub(crate) pending: &'c mut Vec<Suspended>,
}

/// What every frame of one run shares: its options, static store, report
/// and memoized lookups.
pub struct RunCtx<'r, 'm> {
    /// The limits, host and policies the run is under.
    pub opts: VmOptions<'m>,
    /// The static fields the run reads and writes.
    pub statics: &'r mut StaticStore,
    /// What the run has run into so far.
    pub report: &'r mut VmReport,
    pub(crate) caches: &'r mut RunCaches,
}

impl<'r, 'm> RunCtx<'r, 'm> {
    pub(crate) fn new(
        opts: VmOptions<'m>,
        statics: &'r mut StaticStore,
        report: &'r mut VmReport,
        caches: &'r mut RunCaches,
    ) -> Self {
        Self {
            opts,
            statics,
            report,
            caches,
        }
    }

    /// This context borrowed again, for a callee to hold while this one
    /// waits.
    pub(crate) fn reborrow(&mut self) -> RunCtx<'_, 'm> {
        RunCtx {
            opts: self.opts,
            statics: self.statics,
            report: self.report,
            caches: self.caches,
        }
    }
}

/// Unless the run is [`Purity::Permissive`], records that it reached
/// `impurity` and returns `true`: the caller stops the run.
pub(crate) fn refuse_impure(
    opts: VmOptions<'_>,
    report: &mut VmReport,
    impurity: impl FnOnce() -> Impurity,
) -> bool {
    match opts.purity {
        Purity::Permissive => return false,
        Purity::Strict | Purity::ArgumentsOnly => {}
    }
    report.impurity.get_or_insert_with(|| Box::new(impurity()));
    true
}
