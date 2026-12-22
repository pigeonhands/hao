//! Static fields: `ldsfld`, `ldsflda` and `stsfld`, a read or write
//! through a static field's address, and which statics a pure run may read.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};

use super::call::static_field_operand;
use super::{init_owner, Ctx, StaticField, StaticStore, Step, VmOptions, VmReport};
use crate::emul::Emulator;
use crate::intrinsics::{self, Intrinsic};
use crate::opcodes;
use crate::purity::{Impurity, Purity};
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
    if !may_read_static(&field, opts, run.report) {
        return None;
    }
    let value = run.statics.get_field(&field).value_copy();
    emu.push(value);
    Some(Step::Advance)
}

/// `ldsflda`: a pointer to the field.
pub(super) fn address(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let depth = ctx.depth;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let opts = run.opts;
    let field = static_field_operand(insn, generics, run.caches, run.opts.host.external)?;
    match init_owner(&field, run, depth) {
        TypeInit::Ready => {}
        TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
        TypeInit::Stopped => return None,
    }
    if !may_read_static(&field, opts, run.report) {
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

/// Whether the run may read static `field`: any run but a
/// [`Purity::ArgumentsOnly`] one, which reads a field nothing writes once
/// its type is initialized (`initonly`, `const`, or one the caller vouches
/// for) and the statics of a type it is initializing. A refusal is recorded.
fn may_read_static(field: &StaticField, opts: VmOptions<'_>, report: &mut VmReport) -> bool {
    match opts.purity {
        Purity::Permissive | Purity::Strict => return true,
        Purity::ArgumentsOnly => {}
    }
    let fixed = {
        use hao::prelude::FieldFlags;
        let flags = field.field.get().flags;
        flags.intersects(FieldFlags::InitOnly | FieldFlags::Literal)
    };
    if fixed
        || opts.invariant_statics.is_some_and(|vouch| vouch(field))
        || crate::provenance::initializing_owner_of(&field.field)
    {
        return true;
    }
    report.impurity.get_or_insert_with(|| {
        let name = MemberToken::Field(field.field.clone()).display_name();
        Box::new(Impurity::StaticRead(name))
    });
    false
}

/// `ldind`/`stind` through a static field's address ([`Value::StaticRef`]),
/// done against the static store. `false` when the instruction isn't one.
pub(super) fn pointer_access(
    traits: opcodes::StepTraits,
    op: OpCode,
    emu: &mut Emulator,
    statics: &mut StaticStore,
) -> bool {
    let reads = traits.reads_through_pointer();
    let writes = traits.writes_through_pointer();
    if reads {
        if let Some(Value::StaticRef(field)) = emu.stack.last().cloned() {
            emu.pop();
            emu.push(crate::storage::loaded_by(op, statics.get_field(&field)));
            return true;
        }
    } else if writes {
        if let Some(Value::StaticRef(field)) = emu.stack.iter().rev().nth(1).cloned() {
            let value = emu.pop();
            emu.pop();
            statics.set_field(&field, value);
            return true;
        }
    }
    false
}
