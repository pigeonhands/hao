//! Where a call goes: the `call`, `callvirt` and `calli` routing shared by
//! the step and by intrinsics that call back into the interpreter.

use super::*;

/// A `call`, `callvirt` or `calli`: through a delegate or function pointer
/// to the method it holds, then to the receiver's override, an intrinsic, an
/// in-module method's IL, or the unmodeled-call path, in that order.
pub(super) fn dispatch_call(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let opts = ctx.opts;
    let depth = ctx.depth;
    let pc = ctx.pc;
    let code = ctx.code;
    let statics = &mut *ctx.statics;
    let report = &mut *ctx.report;
    let pending = &mut *ctx.pending;
    let generics = ctx.generics;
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
    if let Some(method) = dispatch::override_for(insn, emu) {
        let site = CallSite::of(token, &method, emu, generics);
        let result = invoke(&method, site, emu, opts, statics, depth, report);
        return called(result, emu, pending);
    }
    if let Some(method) = token.well_known_method() {
        let cells = static_cells(emu, insn, statics);
        let base = emu.mark_args(insn.arg_count().unwrap_or(0));
        let mut call = IntrinsicCall::new(emu, token, code, pc);
        let answer = opts.host.intrinsics.call(method, &mut call);
        for (field, cell) in cells {
            let value = cell.borrow().first().cloned()?;
            statics.set_field(&field, value);
        }
        let returns = token.method_sig().is_some_and(|s| !s.ret.is_void());
        check_depth(emu, base, &answer, returns, method, report);
        match answer {
            Intrinsic::Value(value) => {
                emu.push(value);
                return Some(Step::Advance);
            }
            Intrinsic::Applied => return Some(Step::Advance),
            Intrinsic::Unevaluable => return None,
            // Undo whatever the handler popped or pushed.
            Intrinsic::Unhandled => emu.restore_args(base),
        }
    }
    match callee_method(token) {
        // An in-module method: interpret its body recursively,
        // sharing the static store (so a cctor can run a decoder).
        Some(method) => {
            let site = CallSite::of(token, &method, emu, generics);
            let result = invoke(&method, site, emu, opts, statics, depth, report);
            return called(result, emu, pending);
        }
        // A BCL method with no IL to interpret: consume its
        // arguments per the signature and yield Unknown.
        None => intrinsics::unmodeled_call(insn, emu, false, report)?,
    }
    Some(Step::Advance)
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
    statics: &StaticStore,
) -> Vec<(StaticField, crate::value::Array)> {
    let count = insn.arg_count().unwrap_or(0).min(emu.stack.len());
    let start = emu.stack.len() - count;
    let mut cells = Vec::new();
    for slot in &mut emu.stack[start..] {
        if let Value::StaticRef(field) = slot {
            let field = field.clone();
            let Value::Array(cell) = Value::array(None, vec![statics.get_field(&field)]) else {
                unreachable!("Value::array builds an array");
            };
            *slot = Value::ElemRef(cell.clone(), 0);
            cells.push((field, cell));
        }
    }
    cells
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
        Intrinsic::Unevaluable => return,
    };
    if actual != expected {
        report.warnings.push(VmWarning::IntrinsicStackDepth {
            method,
            expected,
            actual,
        });
    }
}
