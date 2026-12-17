//! Exception handling within one frame: the handler a throw reaches, the
//! `finally` and `fault` blocks run on the way out of protected regions, and
//! `leave`, `endfinally`, `endfilter` and `rethrow`.
//!
//! A throw is matched in two passes, as the runtime does: the first finds the
//! catching handler (running `filter` blocks to decide), the second runs the
//! `finally`/`fault` blocks of the regions it exits, innermost first, and then
//! enters the catch. An exception no handler of the frame catches leaves it
//! *before* its blocks run: the frame is suspended, and its callers' handlers
//! (filters included) are searched first. Once one catches, the suspended
//! frames' blocks run, innermost frame first, then the catching frame's own.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{ExceptionHandler, HandlerKind};
use hao::prelude::well_known::SystemType;

use super::{casts, Suspended};
use crate::emul::Emulator;
use crate::intrinsics::exceptions;
use crate::opcodes;
use crate::value::Value;

use hao::dotnet::il::{Instruction, OpCode};

/// Where the frame goes after an exception-flow step.
pub(super) enum Resume {
    /// Continue at this instruction.
    At(usize),
    /// No handler of the frame takes `exception`, thrown at `pc`: it leaves
    /// the frame before the frame's `finally`/`fault` blocks run. `pending`
    /// holds the frames it already left, innermost first.
    Escape {
        exception: Value,
        pc: usize,
        pending: Vec<Suspended>,
    },
    /// A suspended frame's `finally`/`fault` blocks are done.
    Unwound,
    /// The outcome can't be decided (a `catch` type the value may or may not
    /// match, a malformed handler sequence): abandon the run.
    Bail,
}

/// What follows the `finally` blocks of an exit.
enum After {
    /// A `leave` to this instruction.
    Jump(usize),
    /// Enter the catch handler at this index with the exception.
    Catch(usize, Value),
    /// The frame's blocks for an escaped exception are done.
    Unwound,
}

/// An exit in progress: the `finally`/`fault` blocks still to run, in order,
/// then where it ends.
struct Exit {
    finallys: Vec<usize>,
    after: After,
}

/// A handler block the frame is executing.
enum Active {
    /// A `catch` (or filtered) handler, with the exception it caught, for
    /// `rethrow`.
    Caught { handler: usize, exception: Value },
    /// A `finally` or `fault` block, with the rest of the exit it is part of.
    Finally { handler: usize, rest: Exit },
    /// A `filter` block deciding whether its handler takes the exception
    /// thrown at `throw_pc`, which already left the `pending` frames.
    Filter {
        handler: usize,
        exception: Value,
        throw_pc: usize,
        pending: Vec<Suspended>,
    },
}

/// One frame's exception-handling state: the handler blocks it is inside,
/// innermost last.
#[derive(Default)]
pub(super) struct FrameEh {
    active: Vec<Active>,
    /// Suspended frames whose exception is now caught (or swallowed by a
    /// filter): their blocks run before this frame goes on.
    finish: Vec<Suspended>,
}

fn in_try(handler: &ExceptionHandler, pc: usize) -> bool {
    (handler.try_start.0..handler.try_end.0).contains(&pc)
}

/// Whether an exception escaping the frame from `pc` has `finally` or
/// `fault` blocks to run on its way out.
pub(super) fn has_blocks_to_run(handlers: &[ExceptionHandler], pc: usize) -> bool {
    handlers
        .iter()
        .any(|h| matches!(h.kind, HandlerKind::Finally | HandlerKind::Fault) && in_try(h, pc))
}

impl Active {
    /// The instructions of the block, to tell whether a jump stays inside it.
    fn contains(&self, handlers: &[ExceptionHandler], pc: usize) -> bool {
        let (index, filter) = match self {
            Active::Caught { handler, .. } | Active::Finally { handler, .. } => (*handler, false),
            Active::Filter { handler, .. } => (*handler, true),
        };
        let h = &handlers[index];
        match (filter, &h.kind) {
            (true, HandlerKind::Filter(start)) => (start.0..h.handler_start.0).contains(&pc),
            _ => (h.handler_start.0..h.handler_end.0).contains(&pc),
        }
    }
}

/// Whether a `catch (target)` takes `exception`. Everything thrown is, or is
/// wrapped as, a `System.Exception`, so `catch (Exception)` and
/// `catch (object)` take any exception, even one whose value isn't known.
fn catches(exception: &Value, target: &TypeDefOrRef) -> Option<bool> {
    if target.is_system_type(SystemType::Object) || target.is_system_type(SystemType::Exception) {
        return Some(true);
    }
    match exception {
        Value::Unknown => None,
        value => casts::instance_of(value, target),
    }
}

impl FrameEh {
    /// `exception` thrown at `pc`, after leaving the `pending` frames.
    pub(super) fn throw(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        exception: Value,
        pending: Vec<Suspended>,
        emu: &mut Emulator,
    ) -> Resume {
        // An exception escaping a filter is swallowed: the filter declines.
        if let Some(top @ Active::Filter { .. }) = self.active.last() {
            if top.contains(handlers, pc) {
                self.finish.extend(pending);
                return self.end_filter(handlers, false, emu);
            }
        }
        self.search(handlers, pc, exception, 0, pending, emu)
    }

    /// The suspended frames to finish before this frame goes on.
    pub(super) fn take_finish(&mut self) -> Vec<Suspended> {
        std::mem::take(&mut self.finish)
    }

    /// The second pass for an exception that escaped this frame at `pc`: its
    /// `finally`/`fault` blocks, innermost first.
    pub(super) fn unwind_escaped(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        emu: &mut Emulator,
    ) -> Resume {
        self.unwind(handlers, pc, After::Unwound, emu)
    }

    /// `rethrow` in a catch handler: the exception it caught, thrown again.
    pub(super) fn rethrow(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        emu: &mut Emulator,
    ) -> Resume {
        let caught = self.active.iter().rev().find_map(|a| match a {
            Active::Caught { exception, .. } if a.contains(handlers, pc) => Some(exception.clone()),
            _ => None,
        });
        match caught {
            Some(exception) => self.throw(handlers, pc, exception, Vec::new(), emu),
            None => Resume::Bail,
        }
    }

    /// `leave target` at `pc`: runs the `finally` blocks of the regions it
    /// exits, then continues at `target` with an empty stack.
    pub(super) fn leave(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        target: usize,
        emu: &mut Emulator,
    ) -> Resume {
        let finallys = handlers
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                matches!(h.kind, HandlerKind::Finally) && in_try(h, pc) && !in_try(h, target)
            })
            .map(|(i, _)| i)
            .collect();
        self.proceed(
            handlers,
            Exit {
                finallys,
                after: After::Jump(target),
            },
            emu,
        )
    }

    /// `endfinally`: the exit the block was part of goes on.
    pub(super) fn end_finally(
        &mut self,
        handlers: &[ExceptionHandler],
        emu: &mut Emulator,
    ) -> Resume {
        match self.active.pop() {
            Some(Active::Finally { rest, .. }) => self.proceed(handlers, rest, emu),
            _ => Resume::Bail,
        }
    }

    /// `endfilter`: the filter's decision. Accepted, its handler catches the
    /// exception; declined, the search goes on past it.
    pub(super) fn end_filter(
        &mut self,
        handlers: &[ExceptionHandler],
        accepted: bool,
        emu: &mut Emulator,
    ) -> Resume {
        let Some(Active::Filter {
            handler,
            exception,
            throw_pc,
            pending,
        }) = self.active.pop()
        else {
            return Resume::Bail;
        };
        if accepted {
            self.finish.extend(pending);
            self.unwind(handlers, throw_pc, After::Catch(handler, exception), emu)
        } else {
            self.search(handlers, throw_pc, exception, handler + 1, pending, emu)
        }
    }

    /// The first pass: the handlers from index `from` (innermost first) whose
    /// region holds `pc`, until one takes the exception. Taken, the `pending`
    /// frames it left are finished first; not taken, it escapes the frame.
    fn search(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        exception: Value,
        from: usize,
        pending: Vec<Suspended>,
        emu: &mut Emulator,
    ) -> Resume {
        for (index, handler) in handlers.iter().enumerate().skip(from) {
            if !in_try(handler, pc) {
                continue;
            }
            match &handler.kind {
                HandlerKind::Catch(target) => match catches(&exception, target) {
                    Some(true) => {
                        self.finish.extend(pending);
                        return self.unwind(handlers, pc, After::Catch(index, exception), emu);
                    }
                    Some(false) => {}
                    None => return Resume::Bail,
                },
                HandlerKind::Filter(start) => {
                    emu.clear_stack();
                    emu.push(exception.clone());
                    self.active.push(Active::Filter {
                        handler: index,
                        exception,
                        throw_pc: pc,
                        pending,
                    });
                    return Resume::At(start.0);
                }
                HandlerKind::Finally | HandlerKind::Fault => {}
            }
        }
        Resume::Escape {
            exception,
            pc,
            pending,
        }
    }

    /// The second pass: the `finally` and `fault` blocks of the regions the
    /// exception exits, innermost first. With a catch, those are the regions
    /// nested inside its own; without one, every region holding `pc`.
    fn unwind(
        &mut self,
        handlers: &[ExceptionHandler],
        pc: usize,
        after: After,
        emu: &mut Emulator,
    ) -> Resume {
        let bound = match after {
            After::Catch(index, _) => index,
            _ => handlers.len(),
        };
        let finallys = handlers[..bound]
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                matches!(h.kind, HandlerKind::Finally | HandlerKind::Fault) && in_try(h, pc)
            })
            .map(|(i, _)| i)
            .collect();
        self.proceed(handlers, Exit { finallys, after }, emu)
    }

    /// Runs the next block of an exit, or ends it.
    fn proceed(
        &mut self,
        handlers: &[ExceptionHandler],
        mut exit: Exit,
        emu: &mut Emulator,
    ) -> Resume {
        emu.clear_stack();
        if !exit.finallys.is_empty() {
            let handler = exit.finallys.remove(0);
            let start = handlers[handler].handler_start.0;
            self.active.push(Active::Finally {
                handler,
                rest: exit,
            });
            return Resume::At(start);
        }
        match exit.after {
            After::Jump(target) => {
                self.leave_blocks(handlers, target);
                Resume::At(target)
            }
            After::Catch(handler, exception) => {
                let start = handlers[handler].handler_start.0;
                self.leave_blocks(handlers, start);
                emu.push(exception.clone());
                self.active.push(Active::Caught { handler, exception });
                Resume::At(start)
            }
            After::Unwound => {
                self.active.clear();
                Resume::Unwound
            }
        }
    }

    /// Drops the blocks a jump to `target` leaves: a `leave` out of a catch, or
    /// a throw out of a handler block to an outer catch.
    fn leave_blocks(&mut self, handlers: &[ExceptionHandler], target: usize) {
        while self
            .active
            .last()
            .is_some_and(|top| !top.contains(handlers, target))
        {
            self.active.pop();
        }
    }
}

/// The exception an integer operation throws on its operands, if it does:
/// division by zero, `MIN / -1`, or an overflowing checked operation. The
/// emulator declines those (an `Unknown` result), so run it on a copy of the
/// operands and read a decline of known integers as the throw.
pub(super) fn arithmetic_fault(insn: &Instruction, emu: &Emulator) -> Option<Value> {
    if !opcodes::can_fault(insn.opcode) {
        return None;
    }
    let arity = if opcodes::is_checked_conversion(insn.opcode) {
        1
    } else {
        2
    };
    let operands = emu.stack.get(emu.stack.len().checked_sub(arity)?..)?;
    let integer = |v: &Value| matches!(v, Value::I32(_) | Value::I64(_));
    let known = |v: &Value| integer(v) || matches!(v, Value::F64(..));
    // A floating-point division never throws, and only a known operand decides.
    if !operands.iter().all(known) || (arity == 2 && !operands.iter().all(integer)) {
        return None;
    }
    let mut trial = Emulator::with_max_stack(0, 0, arity);
    for operand in operands {
        trial.push(operand.clone());
    }
    trial.emulate(insn);
    if trial.peek().is_known() {
        return None;
    }
    use OpCode as O;
    let division = matches!(insn.opcode, O::Div | O::Div_Un | O::Rem | O::Rem_Un);
    let by_zero = matches!(operands.last(), Some(Value::I32(0) | Value::I64(0)));
    Some(exceptions::runtime(if division && by_zero {
        SystemType::DivideByZeroException
    } else {
        SystemType::OverflowException
    }))
}
