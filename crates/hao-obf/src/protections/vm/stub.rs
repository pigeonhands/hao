//! Replace a virtualized method's body with a stub that calls `HaoVm.Run`.
//!
//! The stub boxes the method's arguments into an `object[]`, calls
//! `Run(methodId, args)`, and unboxes the result. v1 assumes `int` parameters
//! and an `int` return — the [`Vm`](super::Vm) protection's gate guarantees it.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

use crate::Result;

/// Replaces `method`'s body with the VM call stub for `method_id`.
pub fn install(
    module: &mut Module,
    method: &Entry<Method>,
    run: &Entry<Method>,
    method_id: i32,
) -> Result<()> {
    let object = module.corlib_type(SystemType::Object)?;
    let int = module.corlib_type(SystemType::Int32)?;
    let sig = method.get().signature.clone();
    let nparams = sig.params.len();
    // Arg 0 is `this` for an instance method, so real params start one later.
    let base: u16 = if sig.has_this() { 1 } else { 0 };

    let body = Emitter::build(|e| {
        e.ldc_i4(method_id);
        e.ldc_i4(nparams as i32);
        e.newarr(object.clone());
        for i in 0..nparams {
            e.dup().ldc_i4(i as i32).ldarg(base + i as u16);
            e.emit(Instruction::new(
                OpCode::Box,
                Operand::Token(int.clone().into()),
            ));
            e.op(OpCode::Stelem_Ref);
        }
        e.call(run.clone());
        e.emit(Instruction::new(
            OpCode::Unbox_Any,
            Operand::Token(int.clone().into()),
        ));
        e.ret();
    });
    method.get_mut().body = Some(body);
    Ok(())
}
