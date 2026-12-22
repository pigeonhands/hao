//! Where a call goes: the `call`, `callvirt` and `calli` routing shared by
//! the step and by intrinsics that call back into the interpreter.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::{SystemType, WellKnown, WellKnownMethod};

use super::{
    base_constructor, construct, delegates, dispatch, invoke, reentry, refuse_impure, static_reads,
    unmodeled_callee, CallEval, CallSite, Ctx, RunCtx, StaticField, Step, Suspended, VmReport,
    VmWarning,
};
use crate::emul::Emulator;
use crate::intrinsics::Invoked;
use crate::intrinsics::{self, Intrinsic, IntrinsicCall};
use crate::purity::has_effect_or_reads_environment;
use crate::purity::Impurity;
use crate::value::Value;
use reentry::Reentry;

/// A `call`, `callvirt` or `calli`: through a delegate or function pointer
/// to the method it holds, then to the receiver's override, an intrinsic, an
/// in-module method's IL, or the unmodeled-call path, in that order.
pub(super) fn dispatch_call(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let pc = ctx.pc;
    let code = ctx.code;
    let pending = &mut *ctx.pending;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let opts = run.opts;
    if let Some((delegate, argc)) = delegates::multicast_invoke(insn, emu) {
        let args = emu.pop_many(argc);
        emu.pop();
        let returns = matches!(&insn.operand, Operand::Token(t) if t.with_method_sig(|s| !s.ret.is_void()) == Some(true));
        let mut reentry = Reentry {
            run: run.reborrow(),
            depth,
            generics,
        };
        return match reentry.invoke_delegate(&delegate, &args) {
            Invoked::Value(value) if returns => {
                emu.push(value);
                Some(Step::Advance)
            }
            Invoked::Value(_) | Invoked::Void if !returns => Some(Step::Advance),
            Invoked::Threw(thrown) => {
                *pending = thrown.pending;
                Some(Step::Throw(thrown.exception))
            }
            Invoked::Value(_) | Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => None,
        };
    }
    // A call through a delegate or function pointer runs as a call of
    // the method it holds.
    let redirected = delegates::redirect(insn, emu);
    if insn.opcode == OpCode::Calli && redirected.is_none() {
        return None;
    }
    let insn = redirected.as_ref().unwrap_or(insn);
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    if let Some(method) = dispatch::override_for(insn, emu, run.caches) {
        let site = CallSite::of(token, &method, emu, generics);
        let result = invoke(&method, site, emu, run, depth);
        return called(result, emu, pending);
    }
    if let Some(method) = run.caches.well_known_method(token) {
        if has_effect_or_reads_environment(method)
            && refuse_impure(opts, run.report, || Impurity::EffectOrEnvironment(method))
        {
            return None;
        }
        // A constructor building its modeled BCL base (`: Dictionary<K, V>`).
        if let Some((object, at)) = base_constructor::receiver(insn, emu, method) {
            let newobj = base_constructor::as_newobj(insn, emu, at);
            let call = IntrinsicCall::new(emu, token, code, pc);
            let reentry = Reentry {
                run: run.reborrow(),
                depth,
                generics,
            };
            let asked = ask_intrinsic(Ask::Construct, method, &newobj, call, reentry, true);
            let constructed = asked.finish(emu, pending, run.report);
            if let Some(step) = base_constructor::keep(object, at, constructed, emu) {
                return step;
            }
        }
        let cells = static_cells(emu, insn, run)?;
        let call = IntrinsicCall::new(emu, token, code, pc);
        let reentry = Reentry {
            run: run.reborrow(),
            depth,
            generics,
        };
        let returns = token.with_method_sig(|s| !s.ret.is_void()) == Some(true);
        let asked = ask_intrinsic(Ask::Call, method, insn, call, reentry, returns);
        for (field, cell) in cells {
            let value = cell.borrow().first().cloned()?;
            run.statics.set_field(&field, value);
        }
        if let Some(step) = asked.finish(emu, pending, run.report) {
            return step;
        }
    }
    match run.caches.callee(token, run.opts.host.external) {
        // A method with IL to run, of the module or one the external hook
        // found: interpret its body recursively, sharing the static store
        // (so a cctor can run a decoder).
        Some(method) => {
            let site = CallSite::of(token, &method, emu, generics);
            let result = invoke(&method, site, emu, run, depth);
            return called(result, emu, pending);
        }
        // A BCL method with no IL to interpret: consume its
        // arguments per the signature and yield Unknown.
        None => {
            if refuse_impure(opts, run.report, || {
                Impurity::Unmodeled(unmodeled_callee(token))
            }) {
                return None;
            }
            intrinsics::unmodeled_call(insn, emu, false, run.report, run.caches)?
        }
    }
    Some(Step::Advance)
}

/// `newobj`: a delegate, a BCL type the intrinsics build, or an in-module
/// type, whose instance is allocated and its constructor run over it. A BCL
/// type nothing models yields an `Unknown` instance (its constructor's
/// arguments consumed per the signature).
pub(super) fn dispatch_new(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let pc = ctx.pc;
    let code = ctx.code;
    let pending = &mut *ctx.pending;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let opts = run.opts;
    if delegates::construct(insn, emu).is_some() {
        return Some(Step::Advance);
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    // A BCL type the interpreter models (a stream, a builder, a
    // collection, …) is built directly.
    if let Some(method) = run.caches.well_known_method(token) {
        if crate::purity::has_effect_or_reads_environment(method)
            && refuse_impure(opts, run.report, || {
                crate::Impurity::EffectOrEnvironment(method)
            })
        {
            return None;
        }
        let call = IntrinsicCall::new(emu, token, code, pc);
        let reentry = reentry::Reentry {
            run: run.reborrow(),
            depth,
            generics,
        };
        let ask = Ask::Construct;
        let asked = ask_intrinsic(ask, method, insn, call, reentry, true);
        if let Some(step) = asked.finish(emu, pending, run.report) {
            return step;
        }
    }
    if run.caches.callee(token, run.opts.host.external).is_some() {
        match construct(insn, emu, generics, run, depth) {
            CallEval::Threw(exception, left) => {
                *pending = left;
                return Some(Step::Throw(exception));
            }
            CallEval::Unevaluable => return None,
            CallEval::Value(_) | CallEval::Void => {}
        }
    } else {
        if refuse_impure(opts, run.report, || {
            crate::Impurity::Unmodeled(unmodeled_callee(token))
        }) {
            return None;
        }
        intrinsics::unmodeled_call(insn, emu, true, run.report, run.caches)?;
    }
    Some(Step::Advance)
}

/// `jmp method`: leave this method for `method`, which gets this
/// frame's arguments, and return what it returns.
pub(super) fn dispatch_jump(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let pending = &mut *ctx.pending;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    if !emu.stack.is_empty() {
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let method = run.caches.callee(token, run.opts.host.external)?;
    for arg in emu.args().to_vec() {
        emu.push(arg);
    }
    let mut site = CallSite::of(token, &method, emu, generics);
    // A vararg method passes its extra arguments on as well.
    let (vararg_types, vararg_values): (Vec<_>, Vec<_>) = emu.varargs().iter().cloned().unzip();
    for value in vararg_values {
        emu.push(value);
    }
    site.vararg_types = vararg_types;
    match invoke(&method, site, emu, run, depth) {
        CallEval::Value(value) => Some(Step::Return(value)),
        CallEval::Void => Some(Step::Return(Value::Unknown)),
        CallEval::Unevaluable => None,
        CallEval::Threw(exception, left) => {
            *pending = left;
            Some(Step::Throw(exception))
        }
    }
}

/// Which [`Intrinsics`] method a call asks.
pub(super) enum Ask {
    /// [`Intrinsics::call`].
    Call,
    /// [`Intrinsics::construct`], for a `newobj`.
    Construct,
}

/// An intrinsics handler's answer, before the step applies it.
pub(super) struct Asked {
    answer: Intrinsic,
    method: WellKnownMethod,
    /// The stack depth beneath the call's arguments.
    base: usize,
    /// Whether the call leaves a value.
    returns: bool,
    called_back: bool,
}

/// Asks the run's intrinsics handler about `insn`, a call of the catalog
/// `method`, able to call back into the run through `reentry`.
pub(super) fn ask_intrinsic<'c>(
    ask: Ask,
    method: WellKnownMethod,
    insn: &Instruction,
    call: IntrinsicCall<'c>,
    reentry: Reentry<'c>,
    returns: bool,
) -> Asked {
    let intrinsics = reentry.run.opts.host.intrinsics;
    let base = call.emu.mark_args(insn.arg_count().unwrap_or(0));
    // A struct passed by value is the callee's own copy: a handler that keeps
    // it (a collection's `Add`) mustn't share the caller's storage. The
    // receiver of an instance method is passed by reference.
    let receiver =
        matches!(ask, Ask::Call) && call.token.with_method_sig(|s| s.has_this()) == Some(true);
    let first_copied = base + usize::from(receiver);
    // A member of a modeled BCL base works on the instance's BCL part.
    // `System.Object`'s members are about the instance itself.
    if receiver && method.declaring() != WellKnown::System(SystemType::Object) {
        let bcl_part = match call.emu.stack.get(base) {
            Some(Value::Object(object)) => object.borrow().native_base.clone(),
            _ => None,
        };
        if let Some(bcl_part) = bcl_part {
            call.emu.stack[base] = Value::Native(bcl_part);
        }
    }
    for arg in call.emu.stack.iter_mut().skip(first_copied) {
        if matches!(arg, Value::Object(_)) {
            *arg = std::mem::replace(arg, Value::Unknown).value_copy();
        }
    }
    // A string operation reads its strings: work in proportion to them.
    let text_read: usize = call.emu.stack[base..]
        .iter()
        .map(|arg| arg.as_str().map_or(0, crate::VmString::len))
        .sum();
    call.emu.charge_elements(text_read);
    let mut call = call.with_reentry(reentry);
    let answer = match ask {
        Ask::Call => intrinsics.call(method, &mut call),
        Ask::Construct => intrinsics.construct(method, &mut call),
    };
    Asked {
        answer,
        method,
        base,
        returns,
        called_back: call.called_back,
    }
}

impl Asked {
    /// Applies the answer to the stack: the step it ends in, or `None` when
    /// the handler didn't handle the call (its stack effect undone) and the
    /// call goes on to the next way of running it.
    pub(super) fn finish(
        self,
        emu: &mut Emulator,
        pending: &mut Vec<Suspended>,
        report: &mut VmReport,
    ) -> Option<Option<Step>> {
        check_depth(
            emu,
            self.base,
            &self.answer,
            self.returns,
            self.method,
            report,
        );
        match self.answer {
            Intrinsic::Value(value) => {
                charge_result(emu, &value);
                emu.push(value);
                Some(Some(Step::Advance))
            }
            Intrinsic::Applied => {
                if self.returns && emu.stack.len() > self.base {
                    let result = emu.peek();
                    charge_result(emu, &result);
                }
                Some(Some(Step::Advance))
            }
            Intrinsic::Unevaluable => Some(None),
            Intrinsic::Threw(thrown) => {
                *pending = thrown.pending;
                Some(Some(Step::Throw(thrown.exception)))
            }
            // Undo whatever the handler popped or pushed.
            Intrinsic::Unhandled => {
                if self.called_back {
                    report.warnings.push(VmWarning::UnhandledAfterCallback {
                        method: self.method,
                    });
                }
                emu.restore_args(self.base);
                None
            }
        }
    }
}

/// Charges the heap and step budgets for a string or array an intrinsic
/// made; a heap refusal stops the run once the call is done.
fn charge_result(emu: &mut Emulator, result: &Value) {
    let (bytes, elements) = match result {
        Value::Str(s) => (s.len(), s.len()),
        Value::Array(a) => {
            let len = a.borrow().items.len();
            (len * crate::emul::ELEMENT_BYTES, len)
        }
        _ => return,
    };
    // Building the result took work in proportion to it.
    emu.charge_elements(elements);
    let _ = emu.allocate(bytes);
}

/// The step after an in-module call: its result pushed, or its exception
/// thrown, with the frames it left in `pending`.
pub(super) fn called(
    result: CallEval,
    emu: &mut Emulator,
    pending: &mut Vec<Suspended>,
) -> Option<Step> {
    match result {
        CallEval::Value(v) => emu.push(v),
        CallEval::Void => {}
        CallEval::Unevaluable => return None,
        CallEval::Threw(exception, left) => {
            *pending = left;
            return Some(Step::Throw(exception));
        }
    }
    Some(Step::Advance)
}

/// Swaps each static field's address among a call's arguments for a pointer to
/// a one-element cell holding the field's value, and returns the cells. A
/// byref doesn't outlive the call it is passed to, so storing each cell back
/// into its field afterwards gives the call exactly the field's semantics.
pub(super) fn static_cells(
    emu: &mut Emulator,
    insn: &Instruction,
    run: &mut RunCtx<'_, '_>,
) -> Option<Vec<(StaticField, crate::value::Array)>> {
    let count = insn.arg_count().unwrap_or(0).min(emu.stack.len());
    let start = emu.stack.len() - count;
    let mut cells = Vec::new();
    for slot in &mut emu.stack[start..] {
        if let Value::StaticRef(field) = slot {
            let field = (**field).clone();
            let held = static_reads::read(&field, run)?;
            let Value::Array(cell) = Value::array(None, vec![held]) else {
                unreachable!("Value::array builds an array");
            };
            *slot = Value::ElemRef(cell.clone(), 0);
            cells.push((field, cell));
        }
    }
    Some(cells)
}

/// Records a [`VmWarning::IntrinsicStackDepth`] when an intrinsics handler's
/// answer left the stack at a depth the call's signature doesn't account for.
/// `base` is the depth beneath the call's arguments; `returns` is whether the
/// call leaves a value (a `newobj` always does). The run continues either way.
pub(super) fn check_depth(
    emu: &Emulator,
    base: usize,
    answer: &Intrinsic,
    returns: bool,
    method: WellKnownMethod,
    report: &mut VmReport,
) {
    let actual = emu.stack.len();
    let expected = match answer {
        // The VM pushes the value itself.
        Intrinsic::Value(_) => base,
        Intrinsic::Applied => base + usize::from(returns),
        // Anything at or above `base` is undone; below it, the caller's values
        // were taken and can't be put back.
        Intrinsic::Unhandled if actual >= base => return,
        Intrinsic::Unhandled => base,
        Intrinsic::Unevaluable | Intrinsic::Threw(_) => return,
    };
    if actual != expected {
        report.warnings.push(VmWarning::IntrinsicStackDepth {
            method,
            expected,
            actual,
        });
    }
}
