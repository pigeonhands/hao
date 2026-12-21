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

use crate::debug::{DebugAction, DebugHook, Frame};
use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic, IntrinsicCall, Intrinsics};
use crate::pinvoke::{ExternCall, ExternHandler, ExternOutcome};
use crate::purity::{Impurity, Purity};
use crate::statics::TypeInit;
pub use crate::statics::{StaticField, StaticStore};
use crate::value::{Object, ObjectState, Value};
use crate::vm::{OnMissing, OpCodeHandle, Vm};
use crate::{intrinsics, opcodes};
use hao::prelude::well_known::{SystemType, WellKnownMethod};

mod boxing;
mod caches;
mod call;
mod casts;
mod constrained;
mod delegates;
mod dispatch;
mod eh;
mod faults;
mod gate;
mod generics;
mod indirect;
mod options;
pub(crate) mod reentry;
mod route;
mod step;
#[cfg(test)]
mod tests;

pub(crate) use caches::RunCaches;
pub use call::callee_method;
use call::*;
pub(crate) use casts::instance_of;
pub(crate) use delegates::{delegate_of, invocation_list};
pub use delegates::{Delegate, FunctionPointer};
pub use gate::{is_interpretable, is_interpretable_with_statics};
pub(crate) use generics::type_token;
pub use generics::Instantiation;
pub use options::*;
pub use step::builtin_step;

/// Interprets `body` with concrete `args`, returning the value it returns, if
/// the method [is interpretable](is_interpretable), terminates within
/// [`DEFAULT_BUDGET`] steps, and returns a known value.
pub fn eval(body: &MethodBody, args: &[Value]) -> Option<Value> {
    eval_with_budget(body, args, DEFAULT_BUDGET)
}

/// [`eval`] with an explicit step budget.
pub fn eval_with_budget(body: &MethodBody, args: &[Value], budget: usize) -> Option<Value> {
    if !is_interpretable(body) {
        return None;
    }
    let opts = VmOptions {
        limits: VmLimits {
            steps: budget,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    let (mut statics, mut report) = (StaticStore::new(), VmReport::default());
    let mut caches = RunCaches::default();
    let run = &mut RunCtx::new(opts, &mut statics, &mut report, &mut caches);
    run_value(None, body, args, run, 0).filter(Value::is_known)
}

/// Like [`eval`], but under [`Purity::Strict`](crate::Purity::Strict): `None`
/// as well when the body (or a method it calls) reaches an unmodeled call, a
/// call with an effect or that reads the environment, or a P/Invoke call. A
/// value it returns can replace the call it was computed for.
pub fn eval_pure(body: &MethodBody, args: &[Value]) -> Option<Value> {
    if !is_interpretable(body) {
        return None;
    }
    let opts = VmOptions {
        purity: crate::Purity::Strict,
        ..VmOptions::default()
    };
    let (mut statics, mut report) = (StaticStore::new(), VmReport::default());
    let mut caches = RunCaches::default();
    let run = &mut RunCtx::new(opts, &mut statics, &mut report, &mut caches);
    run_value(None, body, args, run, 0).filter(Value::is_known)
}

/// Like [`eval`], but sharing `statics` across calls and permitting `ldsfld`/
/// `stsfld` (which stateless [`eval`] rejects, since inlining a method that
/// writes a global would drop the write). Used by the ConfuserEx constants
/// strategy to run a decoder, then its decrypter, against one static store.
pub fn eval_with_statics(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    eval_with_statics_options(body, args, statics, VmOptions::default())
}

/// [`eval_with_statics`] with explicit [`VmOptions`] — e.g. a
/// [`resource provider`](crate::DefaultIntrinsics::resources) so a decrypter (or the `.cctor`
/// that primes it) can read an embedded manifest resource.
pub fn eval_with_statics_options(
    body: &MethodBody,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    if !is_interpretable_with_statics(body) {
        return None;
    }
    let (mut report, mut caches) = (VmReport::default(), RunCaches::default());
    let run = &mut RunCtx::new(opts, statics, &mut report, &mut caches);
    run_value(None, body, args, run, 0).filter(Value::is_known)
}

/// Interprets an in-module `method` with concrete `args`, returning the value it
/// computes. An instance method takes its receiver (`this`) as argument 0 — build
/// one with [`ObjectBuilder`](crate::value::ObjectBuilder). This is the entry
/// point for running a method of a loaded module straight from its
/// [`Method`] entry; it uses a fresh static store (see [`run_method_with`] to
/// share one, e.g. after running type initializers).
///
/// Returns `None` if the method has no body, isn't interpretable, needs an
/// argument that isn't known, or exceeds the step budget.
pub fn run_method(method: &Entry<Method>, args: &[Value]) -> Option<Value> {
    run_method_with(method, args, &mut StaticStore::new())
}

/// [`run_method`] against a caller-supplied static store, so static state (filled
/// by a `.cctor` or a previous call) persists across invocations.
pub fn run_method_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
) -> Option<Value> {
    run_method_with_options(method, args, statics, VmOptions::default())
}

/// [`run_method_with`] under explicit [`VmOptions`] — e.g. to raise the step
/// budget or set [`io`](crate::DefaultIntrinsics::io) so the method may read files.
pub fn run_method_with_options(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    // Borrow the body straight from the entry: `run` only needs an owned copy when
    // a debugger edits it, which it makes itself (its `Cow`), so the common path
    // avoids deep-cloning the whole body.
    let guard = method.get();
    let body = guard.body.as_ref()?;
    if !is_interpretable_with_statics(body) {
        return None;
    }
    let (mut report, mut caches) = (VmReport::default(), RunCaches::default());
    let run = &mut RunCtx::new(opts, statics, &mut report, &mut caches);
    run_value(Some(method), body, args, run, 0).filter(Value::is_known)
}

/// [`run_method_with_options`] for a generic method, or a method of a
/// generic type, under `instantiation`: `Default<int>` is
/// `run_method_instantiated(&default, &Instantiation::new(vec![], vec![TypeSig::INT32]), …)`.
/// Its `!n` are `instantiation.type_args` and its `!!n`
/// `instantiation.method_args`, and the statics it reaches are those of its
/// type's instantiation.
pub fn run_method_instantiated(
    method: &Entry<Method>,
    instantiation: &Instantiation,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Option<Value> {
    let guard = method.get();
    let body = guard.body.as_ref()?;
    if !is_interpretable_with_statics(body) {
        return None;
    }
    let (mut report, mut caches) = (VmReport::default(), RunCaches::default());
    let run = &mut RunCtx::new(opts, statics, &mut report, &mut caches);
    let generics = instantiation.clone();
    run_instantiated(method, body, args, generics, run, 0).filter(Value::is_known)
}

/// What the interpreter collected about why a run produced no foldable value.
#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct VmReport {
    /// BCL methods called that no intrinsics handler took, each once, in the
    /// order first encountered, and at most [`MAX_UNMODELED_CALLS`] of them.
    /// The first is usually the thing to implement next.
    pub unmodeled_calls: Vec<UnmodeledCall>,
    /// A debugger stopped the run.
    pub stopped: bool,
    /// Total instructions executed so far — cumulative across nested calls, so
    /// this is what the step budget ([`VmLimits::steps`]) is checked against.
    pub steps: usize,
    /// Heap bytes allocated so far, cumulative across nested calls: what the
    /// heap budget ([`VmLimits::heap_bytes`]) is checked against.
    pub heap_bytes: usize,
    /// Set when the run bailed on a resource limit (see [`VmError::LimitExceeded`]).
    pub limit_hit: Option<Limit>,
    /// Set when the run reached an opcode the installed [`Vm`] disables (no
    /// registered handle) — recorded whatever the [`OnMissing`] policy, so even a
    /// silent bail says which opcode stopped it.
    pub missing: Option<OpCode>,
    /// Set when the run reached an opcode the VM doesn't model, which stops
    /// it. Every opcode of ECMA-335 is modeled, so this is only for one a
    /// newer decoder knows. Only a callee's body can hold one: an entry body
    /// with one isn't interpretable.
    pub not_modeled: Option<OpCode>,
    /// Set when an exception left the method no handler caught, described as
    /// `System.FormatException: bad input`.
    pub thrown: Option<String>,
    /// Things the run did that are allowed but likely mistakes, in the order
    /// encountered. They don't stop the run.
    pub warnings: Vec<VmWarning>,
    /// Where the run stopped: the first instruction that couldn't be
    /// interpreted, in the innermost frame (its callers stop because it did).
    pub stop: Option<Box<StopSite>>,
    /// Set when a [`Purity::Strict`](crate::Purity::Strict) run stopped on a
    /// call whose result or effect isn't the run's own.
    pub impurity: Option<Box<Impurity>>,
}

/// The most distinct calls [`VmReport::unmodeled_calls`] records: a run that
/// makes more is reporting the same gap many ways.
pub const MAX_UNMODELED_CALLS: usize = 64;

impl VmReport {
    /// Records a call no handler took, unless it is already recorded or the
    /// list is full.
    pub(crate) fn record_unmodeled(&mut self, callee: UnmodeledCall) {
        if self.unmodeled_calls.len() < MAX_UNMODELED_CALLS
            && !self.unmodeled_calls.contains(&callee)
        {
            self.unmodeled_calls.push(callee);
        }
    }
}

/// The instruction a run stopped on (see [`VmReport::stop`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct StopSite {
    /// The method it is in, as `Namespace.Type::Name`; empty for a body run
    /// without a method.
    pub method: String,
    /// Its index in the method body's instructions.
    pub index: usize,
    /// Its opcode.
    pub opcode: OpCode,
    /// For an instruction that names a member (`call`, `newobj`, `ldfld`,
    /// `ldsfld`, …), that member as `Namespace.Type::Name`: the call that
    /// couldn't be run, or the field that couldn't be read.
    pub callee: Option<String>,
}

impl StopSite {
    fn at(method: Option<&Entry<Method>>, index: usize, insn: &Instruction) -> Self {
        let callee = match &insn.operand {
            Operand::Token(token) => Some(token.display_name()),
            _ => None,
        };
        StopSite {
            method: method.map_or_else(String::new, |m| {
                MemberToken::Method(m.clone()).display_name()
            }),
            index,
            opcode: insn.opcode,
            callee,
        }
    }
}

impl std::fmt::Display for StopSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} [{}] {:?}", self.method, self.index, self.opcode)?;
        match &self.callee {
            Some(callee) => write!(f, " {callee}"),
            None => Ok(()),
        }
    }
}

/// A BCL call the run had no model for (see [`VmReport::unmodeled_calls`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum UnmodeledCall {
    /// A catalog method the intrinsics handler answered
    /// [`Unhandled`](crate::Intrinsic::Unhandled) for.
    WellKnown(WellKnownMethod),
    /// A method outside the catalog, as `Namespace.Type::Name`.
    Other(String),
}

impl std::fmt::Display for UnmodeledCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnmodeledCall::WellKnown(method) => write_method(f, method),
            UnmodeledCall::Other(name) => f.write_str(name),
        }
    }
}

/// Writes a catalog method as `Namespace.Type::Name`.
fn write_method(f: &mut std::fmt::Formatter<'_>, method: &WellKnownMethod) -> std::fmt::Result {
    let (namespace, name) = method.declaring().full_name();
    write!(f, "{namespace}.{name}::{}", method.method_name())
}

/// Something a run did that is allowed but likely a mistake (see
/// [`VmReport::warnings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum VmWarning {
    /// An intrinsics handler left the stack at a depth the call's signature
    /// doesn't account for: it popped more or fewer values than the call's
    /// arguments, or pushed when it answered with a value. The run carried on
    /// with the stack as the handler left it.
    IntrinsicStackDepth {
        /// The called method.
        method: WellKnownMethod,
        /// The depth the answer should have left.
        expected: usize,
        /// The depth it left.
        actual: usize,
    },
    /// An intrinsics handler answered [`Intrinsic::Unhandled`] after calling
    /// back into the run (a delegate, an override), whose effects can't be
    /// undone: the call then ran as unmodeled on top of them.
    UnhandledAfterCallback {
        /// The called method.
        method: WellKnownMethod,
    },
}

impl std::fmt::Display for VmWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmWarning::IntrinsicStackDepth {
                method,
                expected,
                actual,
            } => {
                f.write_str("intrinsic for ")?;
                write_method(f, method)?;
                write!(f, " left the stack at depth {actual}, expected {expected}")
            }
            VmWarning::UnhandledAfterCallback { method } => {
                f.write_str("intrinsic for ")?;
                write_method(f, method)?;
                f.write_str(" declined the call after calling back into the run")
            }
        }
    }
}

/// Why [`run_method_explained`] could not fold a concrete value.
#[derive(Debug, Clone)]
pub enum VmError {
    /// The body uses IL outside the interpretable subset.
    NotInterpretable,
    /// Interpretation bailed or left only an `Unknown` value; `report` lists the
    /// unmodeled calls encountered along the way.
    Unresolved(VmReport),
    /// A debugger ([`Host::debug`]) stopped the run.
    Stopped,
    /// The run exceeded a resource limit (non-terminating loop, runaway
    /// recursion, or an oversized allocation) — bounded work on hostile input.
    LimitExceeded(Limit),
    /// The run reached an opcode the installed [`Vm`] disables, under the
    /// [`OnMissing::Error`] policy. Carries the offending opcode.
    MissingCapability(OpCode),
    /// The run reached an opcode the VM doesn't model (see
    /// [`VmReport::not_modeled`]).
    NotModeled(OpCode),
    /// The method threw an exception it doesn't catch, described as
    /// `System.FormatException: bad input`.
    Threw(String),
    /// A [`Purity::Strict`](crate::Purity::Strict) run reached a call whose
    /// result or effect isn't the run's own (see [`VmReport::impurity`]).
    Impure(Impurity),
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmError::NotInterpretable => f.write_str("method is not interpretable"),
            VmError::Stopped => f.write_str("stopped by the debugger"),
            VmError::LimitExceeded(limit) => match limit {
                Limit::Steps => f.write_str("exceeded the step budget"),
                Limit::CallDepth => f.write_str("exceeded the call-depth limit"),
                Limit::ArrayLen => f.write_str("exceeded the array-length limit"),
                Limit::HeapBytes => f.write_str("exceeded the heap budget"),
            },
            VmError::Threw(exception) => write!(f, "threw {exception}"),
            VmError::Impure(impurity) => write!(f, "not pure: {impurity}"),
            VmError::MissingCapability(op) => {
                write!(f, "opcode `{op}` is not enabled in this VM")
            }
            VmError::NotModeled(op) => write!(f, "opcode `{op}` is not modeled"),
            VmError::Unresolved(r) if r.unmodeled_calls.is_empty() => {
                f.write_str("could not fold a concrete value")
            }
            VmError::Unresolved(r) => {
                write!(
                    f,
                    "unimplemented intrinsic(s): {}",
                    r.unmodeled_calls
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
    }
}

/// Like [`run_method`], but on failure returns *why* — in particular the
/// unmodeled BCL/intrinsic calls it hit — instead of a bare `None`.
pub fn run_method_explained(method: &Entry<Method>, args: &[Value]) -> Result<Value, VmError> {
    run_method_explained_with(method, args, &mut StaticStore::new(), VmOptions::default())
}

/// [`run_method_explained`] with an explicit static store and options.
pub fn run_method_explained_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<Value, VmError> {
    let guard = method.get();
    let body = guard.body.as_ref().ok_or(VmError::NotInterpretable)?;
    if !is_interpretable_with_statics(body) {
        return Err(VmError::NotInterpretable);
    }
    let (mut report, mut caches) = (VmReport::default(), RunCaches::default());
    let value = run_top(
        method,
        body,
        args,
        &mut RunCtx::new(opts, statics, &mut report, &mut caches),
    );
    match value.filter(Value::is_known) {
        Some(v) => Ok(v),
        None if report.stopped => Err(VmError::Stopped),
        None if report.thrown.is_some() => Err(VmError::Threw(report.thrown.unwrap())),
        None if report.limit_hit.is_some() => {
            Err(VmError::LimitExceeded(report.limit_hit.unwrap()))
        }
        None if report.impurity.is_some() => Err(VmError::Impure(*report.impurity.unwrap())),
        None if report.not_modeled.is_some() => {
            Err(VmError::NotModeled(report.not_modeled.unwrap()))
        }
        // A disabled opcode under the `Error` policy surfaces loudly; under
        // `Bail` it is an ordinary "couldn't fold".
        None if report.missing.is_some() && opts.on_missing == OnMissing::Error => {
            Err(VmError::MissingCapability(report.missing.unwrap()))
        }
        None => Err(VmError::Unresolved(report)),
    }
}

/// Like [`run_method_explained_with`], but always returns the [`VmReport`]
/// alongside the folded value (if the run produced a known one), whatever the
/// outcome. For a caller that wants to inspect *why* a run did or did not fold —
/// the unmodeled calls it hit, the limit it tripped, the opcode it was missing —
/// rather than only a success/error. `Err` only when the method cannot be
/// interpreted at all (no body, or a shape the interpreter rejects up front).
pub fn run_method_reported_with(
    method: &Entry<Method>,
    args: &[Value],
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
) -> Result<(Option<Value>, VmReport), VmError> {
    let guard = method.get();
    let body = guard.body.as_ref().ok_or(VmError::NotInterpretable)?;
    if !is_interpretable_with_statics(body) {
        return Err(VmError::NotInterpretable);
    }
    let (mut report, mut caches) = (VmReport::default(), RunCaches::default());
    let run = &mut RunCtx::new(opts, statics, &mut report, &mut caches);
    let value = run_top(method, body, args, run).filter(Value::is_known);
    Ok((value, report))
}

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

/// The run-scoped context a context-needing handler reaches through: the shared
/// static store, the report, the call depth, the options, and the current
/// instruction stream + pc (for branch targets and the call-site lookups that
/// read neighbouring instructions). Built fresh per instruction over reborrows,
/// so it holds no state of its own beyond `pc`.
pub struct Ctx<'c, 'm> {
    pub opts: VmOptions<'m>,
    pub statics: &'c mut StaticStore,
    pub depth: usize,
    pub report: &'c mut VmReport,
    pub code: &'c [Instruction],
    pub pc: usize,
    /// The type arguments the frame runs under.
    pub generics: &'c Instantiation,
    /// The frames an exception thrown by this step's call already left, for
    /// the frame's handlers to finish once one takes it.
    pub(crate) pending: &'c mut Vec<Suspended>,
    /// The run's memoized lookups.
    pub(crate) caches: &'c mut RunCaches,
}

/// What every frame of one run shares: its options, static store, report
/// and memoized lookups.
pub(crate) struct RunCtx<'r, 'm> {
    pub(crate) opts: VmOptions<'m>,
    pub(crate) statics: &'r mut StaticStore,
    pub(crate) report: &'r mut VmReport,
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
}

/// A frame being run: its method and body, machine state, exception-handling
/// state and current instruction.
pub(crate) struct FrameState<'b> {
    method: Option<Entry<Method>>,
    body: std::borrow::Cow<'b, MethodBody>,
    emu: Emulator,
    eh: eh::FrameEh,
    pc: usize,
    depth: usize,
    generics: Instantiation,
}

/// What a frame is started with beyond its arguments: a vararg call's extra
/// arguments, and the type arguments it runs under.
#[derive(Debug, Default)]
pub(crate) struct FrameSetup {
    pub(crate) varargs: Vec<(hao::dotnet::signature::TypeSig, Value)>,
    pub(crate) generics: Instantiation,
}

/// A frame an exception left, thrown at `throw_pc`, before its `finally` and
/// `fault` blocks ran: they run once a handler further out takes the
/// exception (the runtime's second pass), or once nothing does.
pub(crate) struct Suspended {
    method: Option<Entry<Method>>,
    body: SuspendedBody,
    emu: Emulator,
    eh: eh::FrameEh,
    depth: usize,
    generics: Instantiation,
    throw_pc: usize,
}

/// The body a suspended frame resumes in.
enum SuspendedBody {
    /// Its method's own body, borrowed again when the frame resumes.
    OfMethod,
    /// A body of its own: a bare body the run was given, or one a debugger
    /// edited.
    Owned(Box<MethodBody>),
}

/// Runs `pending`'s `finally`/`fault` blocks, innermost frame first. `false`
/// if one couldn't be run, or threw an exception of its own out of its frame
/// (the runtime would start a new search there; this stops the run).
fn finish_all(pending: Vec<Suspended>, run: &mut RunCtx<'_, '_>) -> bool {
    pending.into_iter().all(|frame| finish(frame, run))
}

fn finish(suspended: Suspended, run: &mut RunCtx<'_, '_>) -> bool {
    let Suspended {
        method,
        body,
        emu,
        eh,
        depth,
        generics,
        throw_pc,
    } = suspended;
    let owner = method.clone();
    let guard = owner.as_ref().map(Entry::get);
    let body = match body {
        SuspendedBody::OfMethod => match guard.as_ref().and_then(|m| m.body.as_ref()) {
            Some(body) => std::borrow::Cow::Borrowed(body),
            None => return false,
        },
        SuspendedBody::Owned(body) => std::borrow::Cow::Owned(*body),
    };
    let mut frame = FrameState {
        method,
        body,
        emu,
        eh,
        pc: throw_pc,
        depth,
        generics,
    };
    let resume = frame
        .eh
        .unwind_escaped(&frame.body.exception_handlers, throw_pc, &mut frame.emu);
    match resume {
        eh::Resume::Unwound => true,
        eh::Resume::At(to) => {
            frame.pc = to;
            matches!(drive(frame, run), Exit::Unwound)
        }
        _ => false,
    }
}

/// Runs a frame to its return value; an exception that leaves it is a bail.
/// [`run`] of a generic method, or a method of a generic type, under the
/// type arguments in `generics`.
pub(crate) fn run_instantiated(
    method: &Entry<Method>,
    body: &MethodBody,
    args: &[Value],
    generics: Instantiation,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> Option<Value> {
    let setup = FrameSetup {
        varargs: Vec::new(),
        generics,
    };
    let exit = run_frame_with(Some(method), body, args, setup, run, depth);
    exit_value(exit, run)
}

/// How a type initializer's run ended.
pub(crate) enum InitOutcome {
    /// It returned.
    Completed,
    /// The run couldn't follow it to the end.
    Stopped,
    /// An exception left it.
    Threw,
}

/// Runs a type initializer (`.cctor`) under `generics`.
pub(crate) fn run_initializer(
    cctor: &Entry<Method>,
    body: &MethodBody,
    generics: Instantiation,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> InitOutcome {
    let setup = FrameSetup {
        varargs: Vec::new(),
        generics,
    };
    let exit = run_frame_with(Some(cctor), body, &[], setup, run, depth);
    match exit {
        Exit::Return(_) => InitOutcome::Completed,
        Exit::Throw(_, pending) => {
            if finish_all(pending, run) {
                InitOutcome::Threw
            } else {
                InitOutcome::Stopped
            }
        }
        Exit::Unwound | Exit::Bail => InitOutcome::Stopped,
    }
}

/// Runs `body` (of `method`, if any) to the value it returns.
pub(crate) fn run_value(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> Option<Value> {
    let exit = run_frame(method, body, args, run, depth);
    exit_value(exit, run)
}

/// A run's result from how its frame ended.
fn exit_value(exit: Exit, run: &mut RunCtx<'_, '_>) -> Option<Value> {
    match exit {
        Exit::Return(value) => Some(value),
        // Nothing caught it: the frames it left still run their blocks.
        Exit::Throw(_, pending) => {
            finish_all(pending, run);
            None
        }
        Exit::Unwound | Exit::Bail => None,
    }
}

/// Runs a top-level frame, recording an exception that leaves it in the
/// report.
fn run_top(
    method: &Entry<Method>,
    body: &MethodBody,
    args: &[Value],
    run: &mut RunCtx<'_, '_>,
) -> Option<Value> {
    match run_frame(Some(method), body, args, run, 0) {
        Exit::Return(value) => Some(value),
        // Nothing caught it: the frames it left still run their blocks.
        Exit::Throw(exception, pending) => {
            if finish_all(pending, run) {
                run.report.thrown = Some(crate::intrinsics::exceptions::describe(&exception));
            }
            None
        }
        Exit::Unwound | Exit::Bail => None,
    }
}

pub(crate) fn run_frame(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> Exit {
    run_frame_with(method, body, args, FrameSetup::default(), run, depth)
}

/// [`run_frame`] with what the frame starts with beyond its arguments.
pub(crate) fn run_frame_with(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    setup: FrameSetup,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> Exit {
    // Running a method of a type initializes the type first (its own static
    // constructor excepted).
    if let Some(method) = method {
        let m = method.get();
        if !m.is_cctor() {
            if let Some(ty) = m.declaring_type.upgrade() {
                drop(m);
                let type_args = &setup.generics.type_args;
                if let TypeInit::Threw(exception) =
                    crate::statics::ensure_init(&ty, type_args, run, depth)
                {
                    return Exit::Throw(exception, Vec::new());
                }
            }
        }
    }
    let mut emu = Emulator::with_max_stack(args.len(), body.locals.len(), body.max_stack as usize);
    emu.max_array_len = Some(run.opts.limits.array_len);
    emu.concrete = true;
    for (i, a) in args.iter().enumerate() {
        emu.set_arg(i, a.clone());
    }
    emu.varargs = setup.varargs;
    let frame = FrameState {
        method: method.cloned(),
        body: std::borrow::Cow::Borrowed(body),
        emu,
        eh: eh::FrameEh::default(),
        pc: 0,
        depth,
        generics: setup.generics,
    };
    drive(frame, run)
}

/// Runs `frame` from its current instruction until it returns, an exception
/// leaves it (suspending it), or, for a suspended frame being finished, its
/// `finally`/`fault` blocks are done.
fn drive(mut frame: FrameState<'_>, run: &mut RunCtx<'_, '_>) -> Exit {
    let opts = run.opts;
    let statics = &mut *run.statics;
    let report = &mut *run.report;
    let caches = &mut *run.caches;
    let depth = frame.depth;
    let mut pending = Vec::new();
    while frame.pc < frame.body.instructions.len() {
        let pc = frame.pc;
        // The step budget is cumulative across nested calls (`report.steps` is
        // shared), so a deep call chain can't multiply the allowance.
        report.steps += 1;
        if report.steps > opts.limits.steps {
            report.limit_hit = Some(Limit::Steps);
            return Exit::Bail;
        }
        // With a debugger the frame gets its own copy of the body when the
        // debugger first changes it, so an edit affects this run of this frame
        // only.
        if let Some(hook) = opts.host.debug {
            let mut debug_frame = Frame {
                method: frame.method.as_ref(),
                depth,
                pc,
                emu: &mut frame.emu,
                body: crate::debug::FrameBody::new(&mut frame.body),
                statics,
            };
            match hook.step(&mut debug_frame) {
                DebugAction::Continue => {}
                DebugAction::Jump(to) => {
                    frame.pc = to;
                    continue;
                }
                DebugAction::Stop => {
                    report.stopped = true;
                    return Exit::Bail;
                }
            }
        }
        let code: &[Instruction] = &frame.body.instructions;
        let insn = &code[pc];
        let mut ctx = Ctx {
            opts,
            statics,
            depth,
            report,
            code,
            pc,
            generics: &frame.generics,
            pending: &mut pending,
            caches: &mut *caches,
        };
        let emu = &mut frame.emu;
        emu.heap_left = opts.limits.heap_bytes.saturating_sub(ctx.report.heap_bytes);
        // Dispatch through the VM's per-opcode handle when one is installed;
        // with none, every opcode uses its built-in semantics.
        let step = match opts.vm {
            None => builtin_step(insn, emu, &mut ctx),
            Some(vm) => {
                vm.observe(insn);
                match vm.handle(insn.opcode) {
                    OpCodeHandle::Default => builtin_step(insn, emu, &mut ctx),
                    OpCodeHandle::Handler(f) => f(insn, emu, &mut ctx),
                    // A disabled opcode is unavailable in this VM: record which
                    // one and stop. The on-missing policy decides only how the
                    // explained entry surfaces it.
                    OpCodeHandle::Disabled => {
                        ctx.report.missing = Some(insn.opcode);
                        Step::Bail
                    }
                }
            }
        };
        let step = collect_charges(emu, report, step);
        let handlers = &frame.body.exception_handlers;
        let eh = &mut frame.eh;
        let resume = match step {
            Step::Advance => eh::Resume::At(pc + 1),
            Step::Jump(to) => eh::Resume::At(to),
            Step::Return(v) => return Exit::Return(v),
            Step::Bail => {
                if report.stop.is_none() {
                    report.stop = Some(Box::new(StopSite::at(frame.method.as_ref(), pc, insn)));
                }
                return Exit::Bail;
            }
            Step::Throw(exception) => {
                eh.throw(handlers, pc, exception, std::mem::take(&mut pending), emu)
            }
            Step::Rethrow => eh.rethrow(handlers, pc, emu),
            Step::Leave(target) => eh.leave(handlers, pc, target, emu),
            Step::EndFinally => eh.end_finally(handlers, emu),
            Step::EndFilter(accepted) => eh.end_filter(handlers, accepted, emu),
        };
        // A handler took an exception that left callees: their blocks run
        // first, before any of this frame's.
        let caught = eh.take_finish();
        if !finish_all(caught, &mut RunCtx::new(opts, statics, report, caches)) {
            return Exit::Bail;
        }
        match resume {
            eh::Resume::At(to) => frame.pc = to,
            eh::Resume::Unwound => return Exit::Unwound,
            eh::Resume::Escape {
                exception,
                pc,
                mut pending,
            } => {
                // Kept only with blocks still to run, so a frame with none
                // doesn't copy its body.
                if eh::has_blocks_to_run(&frame.body.exception_handlers, pc) {
                    pending.push(frame.suspend(pc));
                }
                return Exit::Throw(exception, pending);
            }
            eh::Resume::Bail => return Exit::Bail,
        }
    }
    Exit::Bail
}

/// Under [`Purity::Strict`], records that the run reached `impurity` and
/// returns `true`: the caller stops the run. Permissive runs go on.
pub(crate) fn refuse_impure(
    opts: VmOptions<'_>,
    report: &mut VmReport,
    impurity: impl FnOnce() -> Impurity,
) -> bool {
    if opts.purity != Purity::Strict {
        return false;
    }
    report.impurity.get_or_insert_with(|| Box::new(impurity()));
    true
}

/// The callee of a call no handler models, as [`VmReport::unmodeled_calls`]
/// records it.
pub(crate) fn unmodeled_callee(token: &MemberToken) -> UnmodeledCall {
    unmodeled_callee_of(token, token.well_known_method())
}

/// [`unmodeled_callee`] of a token already looked up in the catalog.
pub(crate) fn unmodeled_callee_of(
    token: &MemberToken,
    well_known: Option<WellKnownMethod>,
) -> UnmodeledCall {
    match well_known {
        Some(method) => UnmodeledCall::WellKnown(method),
        None => UnmodeledCall::Other(token.display_name()),
    }
}

/// Adds what `emu` allocated during a step to the run's heap total, and the
/// extra work it did to the step count (the next step's budget check sees
/// it). A step that was refused an allocation stops the run on the heap
/// limit.
pub(crate) fn collect_charges(emu: &mut Emulator, report: &mut VmReport, step: Step) -> Step {
    report.steps = report.steps.saturating_add(std::mem::take(&mut emu.work));
    report.heap_bytes += std::mem::take(&mut emu.heap_spent);
    if std::mem::take(&mut emu.heap_exhausted) {
        report.limit_hit = Some(Limit::HeapBytes);
        return Step::Bail;
    }
    step
}

impl FrameState<'_> {
    /// The frame, thrown out of at `throw_pc`, made to outlive the call that
    /// ran it. A frame running its method's own body borrows it again when it
    /// resumes; any other copies its body.
    fn suspend(self, throw_pc: usize) -> Suspended {
        let of_method = match (&self.method, &self.body) {
            (Some(method), std::borrow::Cow::Borrowed(body)) => method
                .get()
                .body
                .as_ref()
                .is_some_and(|own| std::ptr::eq(own, *body)),
            _ => false,
        };
        let body = if of_method {
            SuspendedBody::OfMethod
        } else {
            SuspendedBody::Owned(Box::new(self.body.into_owned()))
        };
        Suspended {
            method: self.method,
            body,
            emu: self.emu,
            eh: self.eh,
            depth: self.depth,
            generics: self.generics,
            throw_pc,
        }
    }
}
