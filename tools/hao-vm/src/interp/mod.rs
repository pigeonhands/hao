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
use crate::external::ExternalModules;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic, IntrinsicCall, Intrinsics};
use crate::pinvoke::{ExternCall, ExternHandler, ExternOutcome};
use crate::purity::{Impurity, Purity};
use crate::statics::TypeInit;
pub use crate::statics::{StaticField, StaticStore};
use crate::value::{zero_default, Object, ObjectState, Value};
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
mod gate;
mod generics;
mod indirect;
mod options;
pub(crate) mod reentry;
mod route;
mod run;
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
pub(crate) use gate::interpretable;
pub use gate::{is_interpretable, is_interpretable_with_statics};
pub(crate) use generics::type_token;
pub use generics::Instantiation;
pub use options::*;
pub use run::*;
pub use step::builtin_step;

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
    /// The exception [`thrown`](Self::thrown) describes, as a `catch` in the
    /// run would have received it: a modeled BCL exception, or an instance of
    /// an in-module exception class.
    #[cfg_attr(feature = "reflect", facet(opaque))]
    pub exception: Option<Value>,
    /// Things the run did that are allowed but likely mistakes, in the order
    /// encountered. They don't stop the run.
    pub warnings: Vec<VmWarning>,
    /// Where the run stopped: the first instruction that couldn't be
    /// interpreted, in the innermost frame (its callers stop because it did).
    pub stop: Option<Box<StopSite>>,
    /// Set when the run was refused something its [`Purity`] rules out, or
    /// wrote a static with no [static store](Run::statics) to keep it.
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
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
pub enum VmError {
    /// The body uses IL outside the interpretable subset.
    NotInterpretable,
    /// Interpretation bailed or left only an `Unknown` value; `report` lists the
    /// unmodeled calls encountered along the way.
    Unresolved(Box<VmReport>),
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
    /// The method threw an exception it doesn't catch.
    Threw {
        /// The exception as `System.FormatException: bad input`.
        description: String,
        /// The exception itself (see [`VmReport::exception`]).
        exception: Value,
    },
    /// The run was refused something its [`Purity`] rules out, or wrote a
    /// static with no store to keep it (see [`VmReport::impurity`]).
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
            VmError::Threw { description, .. } => write!(f, "threw {description}"),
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

impl std::error::Error for VmError {}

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
        eh::Resume::Escape { .. } | eh::Resume::Bail => false,
    }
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
    let exit = run_frame_with(Some(cctor), body, Vec::new(), setup, run, depth);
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

/// Runs a top-level frame under `generics`, recording an exception that
/// leaves it in the report.
fn run_top(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    generics: Instantiation,
    run: &mut RunCtx<'_, '_>,
) -> Option<Value> {
    let setup = FrameSetup {
        varargs: Vec::new(),
        generics,
    };
    match run_frame_with(method, body, args.to_vec(), setup, run, 0) {
        Exit::Return(value) => Some(value),
        // Nothing caught it: the frames it left still run their blocks.
        Exit::Throw(exception, pending) => {
            if finish_all(pending, run) {
                run.report.thrown = Some(crate::intrinsics::exceptions::describe(&exception));
                run.report.exception = Some(exception);
            }
            None
        }
        Exit::Unwound | Exit::Bail => None,
    }
}

/// Runs `body` (of `method`, if any) in a new frame on `args`, started with
/// `setup` beyond them.
pub(crate) fn run_frame_with(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: Vec<Value>,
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
                match crate::statics::ensure_init(&ty, type_args, run, depth) {
                    TypeInit::Ready => {}
                    TypeInit::Threw(exception) => return Exit::Throw(exception, Vec::new()),
                    TypeInit::Stopped => return Exit::Bail,
                }
            }
        }
    }
    let mut emu = Emulator::with_frame(args, body.locals.len(), body.max_stack as usize);
    emu.max_array_len = Some(run.opts.limits.array_len);
    emu.concrete = true;
    emu.varargs = setup.varargs;
    if let Some(method) = method {
        emu.by_value_args = by_value_args(&method.get());
    }
    // `.locals init`: each local starts as its type's zero.
    if body.init_locals {
        for (index, ty) in body.locals.iter().enumerate() {
            let zero = if ty.is_open() {
                let generics = &setup.generics;
                zero_default(&ty.instantiate(&generics.type_args, &generics.method_args))
            } else {
                zero_default(ty)
            };
            emu.set_local(index, zero);
        }
    }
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

/// The arguments of `method` passed by value, as a bit per argument (see
/// [`Emulator::by_value_args`]): every parameter that isn't a `ref`, and
/// `this` unless the method belongs to a value type, which gets a pointer.
fn by_value_args(method: &Method) -> u64 {
    use hao::dotnet::signature::TypeSig;
    let has_this = method.signature.has_this();
    let mut bits = 0u64;
    if has_this {
        let of_value_type = method
            .declaring_type
            .upgrade()
            .is_some_and(|ty| ty.get().is_value_type());
        if !of_value_type {
            bits |= 1;
        }
    }
    let first = usize::from(has_this);
    for (index, param) in method.signature.params.iter().enumerate().take(64 - first) {
        if !matches!(param, TypeSig::ByRef(_)) {
            bits |= 1 << (index + first);
        }
    }
    bits
}

/// Runs `frame` from its current instruction until it returns, an exception
/// leaves it (suspending it), or, for a suspended frame being finished, its
/// `finally`/`fault` blocks are done.
fn drive(mut frame: FrameState<'_>, run: &mut RunCtx<'_, '_>) -> Exit {
    let opts = run.opts;
    let depth = frame.depth;
    let mut pending = Vec::new();
    while frame.pc < frame.body.instructions.len() {
        let pc = frame.pc;
        // The step budget is cumulative across nested calls (`run.report.steps` is
        // shared), so a deep call chain can't multiply the allowance.
        run.report.steps += 1;
        if run.report.steps > opts.limits.steps {
            run.report.limit_hit = Some(Limit::Steps);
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
                statics: run.statics,
            };
            match hook.step(&mut debug_frame) {
                DebugAction::Continue => {}
                DebugAction::Jump(to) => {
                    frame.pc = to;
                    continue;
                }
                DebugAction::Stop => {
                    run.report.stopped = true;
                    return Exit::Bail;
                }
            }
        }
        let code: &[Instruction] = &frame.body.instructions;
        // A debugger may have cut the body short of this instruction.
        let Some(insn) = code.get(pc) else {
            return Exit::Bail;
        };
        let mut ctx = Ctx {
            run: run.reborrow(),
            depth,
            code,
            pc,
            generics: &frame.generics,
            pending: &mut pending,
        };
        let emu = &mut frame.emu;
        emu.budget.heap_left = opts
            .limits
            .heap_bytes
            .saturating_sub(ctx.run.report.heap_bytes);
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
                        ctx.run.report.missing = Some(insn.opcode);
                        Step::Bail
                    }
                }
            }
        };
        let step = collect_charges(emu, run.report, step);
        let handlers = &frame.body.exception_handlers;
        let eh = &mut frame.eh;
        let resume = match step {
            Step::Advance => eh::Resume::At(pc + 1),
            Step::Jump(to) => eh::Resume::At(to),
            Step::Return(v) => return Exit::Return(v),
            Step::Bail => {
                if run.report.stop.is_none() {
                    run.report.stop = Some(Box::new(StopSite::at(frame.method.as_ref(), pc, insn)));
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
        if eh.has_frames_to_finish() {
            let caught = eh.take_finish();
            if !finish_all(caught, run) {
                return Exit::Bail;
            }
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
#[inline]
pub(crate) fn collect_charges(emu: &mut Emulator, report: &mut VmReport, step: Step) -> Step {
    let budget = &mut emu.budget;
    if budget.work != 0 {
        report.steps = report
            .steps
            .saturating_add(std::mem::take(&mut budget.work));
    }
    if budget.heap_spent != 0 {
        report.heap_bytes += std::mem::take(&mut budget.heap_spent);
    }
    if crate::provenance::is_guarded() {
        if let Some(refused) = crate::provenance::refused() {
            report.impurity.get_or_insert_with(|| Box::new(refused));
            return Step::Bail;
        }
    }
    if emu.budget.heap_exhausted {
        emu.budget.heap_exhausted = false;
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
