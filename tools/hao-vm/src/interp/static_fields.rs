//! Static fields: `ldsfld`, `ldsflda` and `stsfld`, a read or write
//! through a static field's address.

use hao::dotnet::il::{Instruction, OpCode, Operand};

use super::call::static_field_operand;
use super::{init_owner, static_reads, Ctx, RunCtx, Step};
use crate::emul::Emulator;
use crate::intrinsics::{self, Intrinsic};
use crate::opcodes;
use crate::statics::TypeInit;
use crate::value::Value;

/// `ldsfld`: the field's value, once its type is initialized. A static of
/// another assembly is the intrinsics handler's to answer.
pub(super) fn load(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let opts = run.opts;
    let Some(field) = static_field_operand(insn, generics, run.caches, run.opts.host.external)
    else {
        // A static of another assembly: the intrinsics answer for a
        // catalog field; any other reads as unknown.
        let Operand::Token(token) = &insn.operand else {
            return None;
        };
        if !intrinsics::is_external_field(token) {
            return None;
        }
        let value = match token.well_known_field() {
            Some(field) => match opts.host.intrinsics.static_field(field) {
                Intrinsic::Value(value) => value,
                // A field read makes no callback to throw from.
                Intrinsic::Unevaluable | Intrinsic::Threw(_) => return None,
                Intrinsic::Applied | Intrinsic::Unhandled => Value::Unknown,
            },
            None => Value::Unknown,
        };
        emu.push(value);
        return Some(Step::Advance);
    };
    match init_owner(&field, run, depth) {
        TypeInit::Ready => {}
        TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
        TypeInit::Stopped => return None,
    }
    let value = static_reads::read(&field, run)?.value_copy();
    emu.push(value);
    Some(Step::Advance)
}

/// `ldsflda`: a pointer to the field.
pub(super) fn address(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let field = static_field_operand(insn, generics, run.caches, run.opts.host.external)?;
    match init_owner(&field, run, depth) {
        TypeInit::Ready => {}
        TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
        TypeInit::Stopped => return None,
    }
    // The address is good for reading the field, so taking it is held to
    // what a read is.
    if !static_reads::may_read(&field, run) {
        return None;
    }
    emu.push(Value::StaticRef(Box::new(field)));
    Some(Step::Advance)
}

/// `stsfld`: the value stored to the field, once its type is initialized.
pub(super) fn store(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let value = emu.pop().value_copy();
    let field = static_field_operand(insn, generics, run.caches, run.opts.host.external)?;
    match init_owner(&field, run, depth) {
        TypeInit::Ready => {}
        TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
        TypeInit::Stopped => return None,
    }
    run.statics.set_field(&field, value);
    Some(Step::Advance)
}

/// `ldind`/`stind` through a static field's address ([`Value::StaticRef`]),
/// done against the static store as `ldsfld`/`stsfld` of the field would
/// be. `Some(false)` when the instruction isn't one, `None` when the run
/// may not read the field.
pub(super) fn pointer_access(
    traits: opcodes::StepTraits,
    op: OpCode,
    emu: &mut Emulator,
    run: &mut RunCtx<'_, '_>,
) -> Option<bool> {
    let reads = traits.reads_through_pointer();
    let writes = traits.writes_through_pointer();
    if reads {
        if let Some(Value::StaticRef(field)) = emu.stack.last().cloned() {
            let value = static_reads::read(&field, run)?;
            emu.pop();
            emu.push(crate::storage::loaded_by(op, value));
            return Some(true);
        }
    } else if writes {
        if let Some(Value::StaticRef(field)) = emu.stack.iter().rev().nth(1).cloned() {
            let value = emu.pop();
            emu.pop();
            run.statics.set_field(&field, value);
            return Some(true);
        }
    }
    Some(false)
}
