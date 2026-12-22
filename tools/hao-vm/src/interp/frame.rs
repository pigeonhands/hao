//! Running a frame: the driver loop that steps a method's instructions,
//! the frames an exception leaves suspended, and how they are finished.

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Instruction, MethodBody};

use super::{
    builtin_step, eh, Ctx, Exit, Instantiation, Limit, RunCtx, Step, StopSite, TypeUses, VmReport,
};
use crate::debug::{DebugAction, Frame};
use crate::emul::Emulator;
use crate::statics::TypeInit;
use crate::value::{zero_default, Value};
use crate::vm::OpCodeHandle;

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
    /// Whether the frame is a constructor's that `newobj` runs over a new
    /// instance.
    pub(crate) creates_instance: bool,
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
pub(super) fn finish_all(pending: Vec<Suspended>, run: &mut RunCtx<'_, '_>) -> bool {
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
        creates_instance: false,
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
pub(super) fn run_top(
    method: Option<&Entry<Method>>,
    body: &MethodBody,
    args: &[Value],
    generics: Instantiation,
    run: &mut RunCtx<'_, '_>,
) -> Option<Value> {
    let setup = FrameSetup {
        varargs: Vec::new(),
        generics,
        creates_instance: false,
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
                let uses = if setup.creates_instance {
                    TypeUses::INSTANCE_CREATED
                } else {
                    TypeUses::METHOD_ENTERED
                };
                match crate::statics::ensure_init(&ty, type_args, uses, run, depth) {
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
