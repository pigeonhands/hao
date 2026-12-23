//! `constrained. T` and the `callvirt` it prefixes, run as one step. The
//! receiver on the stack is a pointer to a `T`, and the runtime makes the
//! call valid whatever `T` turns out to be (ECMA-335 III.2.1):
//!
//! - `T` is a reference type: the pointer is dereferenced and the call made
//!   on the object, as a plain `callvirt`.
//! - `T` is a value type that implements the method: the method is called
//!   with the pointer as `this`, so it runs on the value in place.
//! - Otherwise (`T` inherits it, such as `ToString` from `System.Object`):
//!   the value is boxed as `T` and the call made on the box.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::TypeName;

use super::{boxing, callee_method, dispatch, indirect, step, Ctx, RunCtx, Step};
use crate::emul::Emulator;
use crate::value::Value;
use crate::vm::OpCodeHandle;

/// Whether `ty` is a value type; `None` when that isn't known here (a
/// generic parameter the frame has no argument for, or a type of an assembly
/// that isn't loaded and isn't in the catalog).
pub(super) fn is_value_type(ty: &TypeDefOrRef) -> Option<bool> {
    match ty {
        TypeDefOrRef::TypeDef(def) => Some(def.get().is_value_type()),
        TypeDefOrRef::TypeSpec(spec) => match &spec.get().signature {
            TypeSig::GenericInst { generic, .. } => match &**generic {
                TypeSig::ValueType(_) => Some(true),
                TypeSig::Class(_) => Some(false),
                // Only a class or a value type is generic.
                _ => None,
            },
            TypeSig::SzArray(_) | TypeSig::Array { .. } => Some(false),
            // A generic parameter not resolved by the frame's instantiation.
            TypeSig::Var(_) | TypeSig::MVar(_) => None,
            // A type spec of a type that has a token of its own, or of a
            // pointer or modified type: not looked into.
            TypeSig::Primitive(_)
            | TypeSig::ValueType(_)
            | TypeSig::Class(_)
            | TypeSig::Ptr(_)
            | TypeSig::ByRef(_)
            | TypeSig::FnPtr(_)
            | TypeSig::Pinned(_)
            | TypeSig::Modified { .. } => None,
        },
        TypeDefOrRef::TypeRef(_) => match ty.resolve() {
            Some(def) => Some(def.get().is_value_type()),
            None => ty.well_known().map(|known| known.is_value_type()),
        },
    }
}

/// The call a `constrained. T` prefix leads into, with its receiver rewritten
/// for `T`: `None` when `next` isn't a `callvirt`, or the rewrite needs
/// something not known here.
fn rewrite(
    prefix: &Instruction,
    next: &Instruction,
    emu: &mut Emulator,
    run: &mut RunCtx<'_, '_>,
) -> Option<Instruction> {
    let Operand::Token(constraint) = &prefix.operand else {
        return None;
    };
    let ty = constraint.as_type()?;
    let Operand::Token(token) = &next.operand else {
        return None;
    };
    if next.opcode != OpCode::Callvirt {
        return None;
    }
    let params = token.with_method_sig(|sig| sig.params.len())?;
    let receiver = emu.stack.len().checked_sub(params + 1)?;
    let pointer = emu.stack[receiver].clone();
    let value = indirect::load(&pointer, emu, run)?;
    if !is_value_type(&ty)? {
        emu.stack[receiver] = value;
        return Some(next.clone());
    }
    // The value type's own implementation runs on the pointer.
    if matches!(value, Value::Object(_)) {
        if let Some(method) = dispatch::resolve(token, &value) {
            return Some(Instruction::new(
                OpCode::Call,
                Operand::Token(MemberToken::Method(method)),
            ));
        }
        if callee_method(token).is_some() {
            return Some(Instruction::new(OpCode::Call, next.operand.clone()));
        }
    }
    // Inherited: the call is made on a box of the value.
    let boxed = boxing::boxed_type(&ty)?;
    emu.stack[receiver] = Value::boxed(boxed, value.value_copy());
    Some(next.clone())
}

/// `constrained. T` followed by its `callvirt`: the call made as `T` asks,
/// then the step after it. Debug hooks and observers see only the prefix;
/// the call runs through the installed [`Vm`]'s handle for it, so a VM that
/// disables or overrides the call opcode does so here too.
pub(super) fn step(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Option<Step> {
    let pc = ctx.pc;
    let next = ctx.code.get(pc + 1)?;
    if let Some(vm) = ctx.run.opts.vm {
        if matches!(vm.handle(next.opcode), OpCodeHandle::Disabled) {
            ctx.run.report.missing = Some(next.opcode);
            return None;
        }
    }
    let call = rewrite(insn, next, emu, &mut ctx.run)?;
    ctx.pc = pc + 1;
    let step = match ctx.run.opts.vm.map(|vm| vm.handle(call.opcode)) {
        None | Some(OpCodeHandle::Default) => step::builtin_step_inner(&call, emu, ctx),
        Some(OpCodeHandle::Handler(handler)) => Some(handler(&call, emu, ctx)),
        Some(OpCodeHandle::Disabled) => {
            ctx.run.report.missing = Some(call.opcode);
            None
        }
    };
    ctx.pc = pc;
    Some(match step? {
        Step::Advance => Step::Jump(pc + 2),
        other => other,
    })
}
