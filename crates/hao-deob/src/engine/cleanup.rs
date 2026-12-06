//! Peephole cleanup that erases the debris the other passes leave behind:
//! stores to locals nothing reads any more (e.g. a ConfuserEx state local after
//! its dispatcher is gone) and pure pushes that are immediately discarded (the
//! `ldc; pop` left by branch resolution and argument discarding).
//!
//! Both are value-level and local to a block, so they never touch control-flow
//! edges — the block model keeps branch targets correct across the edits.

use hao::dotnet::il::{Instruction, OpCode, Operand};

use crate::engine::blocks::Blocks;

/// Runs the cleanup peepholes to a fixpoint. Returns whether anything changed.
pub fn cleanup(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    loop {
        let stores = demote_dead_stores(blocks);
        let pairs = remove_push_pop(blocks);
        if stores || pairs {
            changed = true;
        } else {
            break;
        }
    }
    changed
}

/// Replaces `stloc N` with `pop` whenever local `N` is never loaded anywhere in
/// the method (so the store is dead but the value on the stack must still be
/// discarded). A following [`remove_push_pop`] then drops the producer too.
fn demote_dead_stores(blocks: &mut Blocks) -> bool {
    let live = loaded_locals(blocks);
    let mut changed = false;
    for block in &mut blocks.blocks {
        for insn in &mut block.instructions {
            if let Some(local) = stored_local(insn) {
                if !live.contains(&local) {
                    *insn = Instruction::simple(OpCode::Pop);
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Removes adjacent `<pure push>; pop` pairs within each block.
fn remove_push_pop(blocks: &mut Blocks) -> bool {
    let mut changed = false;
    for block in &mut blocks.blocks {
        let mut i = 0;
        while i + 1 < block.instructions.len() {
            if is_pure_push(block.instructions[i].opcode)
                && block.instructions[i + 1].opcode == OpCode::Pop
            {
                block.instructions.drain(i..i + 2);
                changed = true;
                i = i.saturating_sub(1); // re-check the (now adjacent) predecessor
            } else {
                i += 1;
            }
        }
    }
    changed
}

/// The set of locals loaded (or address-taken) anywhere in the method.
fn loaded_locals(blocks: &Blocks) -> std::collections::HashSet<u16> {
    let mut live = std::collections::HashSet::new();
    for block in &blocks.blocks {
        for insn in &block.instructions {
            if let Some(local) = loaded_local(insn) {
                live.insert(local);
            }
        }
    }
    live
}

/// The local index an instruction loads or takes the address of, if any.
fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Ldloc_0 => Some(0),
        OpCode::Ldloc_1 => Some(1),
        OpCode::Ldloc_2 => Some(2),
        OpCode::Ldloc_3 => Some(3),
        OpCode::Ldloc | OpCode::Ldloc_S | OpCode::Ldloca | OpCode::Ldloca_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// The local index an instruction stores to, if any.
fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Stloc_0 => Some(0),
        OpCode::Stloc_1 => Some(1),
        OpCode::Stloc_2 => Some(2),
        OpCode::Stloc_3 => Some(3),
        OpCode::Stloc | OpCode::Stloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `op` pushes exactly one value with no side effect (so `op; pop` is a
/// no-op).
fn is_pure_push(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldnull
            | Dup
            | Ldc_I4_M1
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_S
            | Ldc_I4
            | Ldc_I8
            | Ldc_R4
            | Ldc_R8
            | Ldstr
            | Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn removes_ldc_pop_pair() {
        let body = Emitter::build(|e| {
            e.ldc_i4(5);
            e.op(OpCode::Pop);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(cleanup(&mut blocks));
        let out = blocks.to_body();
        // Only `ldc.i4.1; ret` remain.
        assert!(!out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(5)) || i.opcode == OpCode::Pop));
    }

    #[test]
    fn erases_store_to_dead_local() {
        // local 0 is stored but never loaded -> both the store and its producer go.
        let body = Emitter::build(|e| {
            let dead = e.declare_local(TypeSig::INT32);
            e.ldc_i4(9);
            e.stloc(dead);
            e.ldc_i4(1);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(cleanup(&mut blocks));
        let out = blocks.to_body();
        assert!(!out
            .instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Stloc_0 | OpCode::Stloc | OpCode::Stloc_S)));
        assert!(!out
            .instructions
            .iter()
            .any(|i| matches!(i.operand, Operand::Int32(9))));
    }

    #[test]
    fn keeps_store_to_live_local() {
        let body = Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            e.ldc_i4(9);
            e.stloc(x);
            e.ldloc(x);
            e.ret();
        });
        let mut blocks = Blocks::from_body(&body);
        assert!(!cleanup(&mut blocks));
    }
}
